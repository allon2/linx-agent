//! 日志:按「天\小时」两级切分文件,默认保留 10 天,超期自动删除。
//!
//! - 布局:日志目录下每天一个子目录,内含每小时一个文件:
//!   `gateway-YYYY-MM-DD/gateway-YYYY-MM-DD-HH.log`(默认目录 `~/.linx-agent/logs/`)。
//!   **文件名按本机时区**(2026-12-23 起:此前按 UTC,本机 UTC+8 下用户看
//!   "06" 文件以为是凌晨 6 点的,实际是本机 14 点——按文件名找日志必然误
//!   会);天目录名、小时文件名、stats.json 的小时键一致用本机时间。历史
//!   UTC 文件名的天目录不迁移,照常按日期读。按小时切分让「每小时用量」
//!   这类统计只碰当小时文件,也避免单日大文件。
//! - 每条日志一行 JSON(时间、级别、内容),便于解析。
//! - 启动时清理一次过期文件;之后小时轮转(写入时发现小时变化)再清理。
//! - **小时文件即时压缩**(2026-12-23 gzip → 2026-12-23 晚改 xz):今天目录
//!   里停写 ≥ 1 小时的小时文件(文件小时 ≤ 当前小时 − 2)逐个压成同名
//!   `.log.xz` 并删明文——常态只有当前小时与上一小时保持明文。压缩算法选
//!   **xz(LZMA2)而非 gzip**:日志大行(开 log_bodies 时单行 2MB+)是同一
//!   会话的上下文快照,92% 内容跨行重复——gzip 32KB 窗口够不着跨行重复
//!   (实测 2.9×),xz 8MB 字典一次吞下(实测 23×,xz -3;511MB → ~22MB)。
//!   纯 Rust 实现(lzma-rs),6 平台打版无 C 依赖。压缩在维护线程做,4s/50MB
//!   不挡请求;解压 1.1s/50MB 与 gzip 相当。
//!   **隔天归档已取消**(2026-12-23 晚):小时文件已各自压缩,再拼大档是重复
//!   劳动(全量解压+重压一遍)。天目录里的 `.log.xz` 长期保留,读路径直接
//!   逐文件读。**历史兼容**:旧版按天单文件 `.log/.gz`、当天即时压缩的
//!   `.log.gz`、隔天归档档 `gateway-<date>.log.gz`(多成员)照常可读。
//! - **旧版兼容**:2026-12-17 之前是按天单文件(`gateway-YYYY-MM-DD.log`),
//!   保留期内的旧明文文件照常参与压缩(压成同名 .xz)与读取,过期照常删除。
//! - 跨平台:目录处理只用 std,时区偏移走 chrono(已在依赖树)。

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

// gzip 解码仍要:历史 .log.gz(2026-12-23 前的即时压缩档/隔天归档档/旧版
// 单文件档)只读兼容;新档一律 xz。
use flate2::read::MultiGzDecoder;

/// 默认保留天数。
#[allow(dead_code)]
pub const DEFAULT_RETENTION_DAYS: u32 = 10;

/// 日志维护(归档+清理)在跑标志:同一时刻只允许一个维护线程。
/// 归档/清理是幂等的(有同名 .gz 跳过、过期才删),并发跑不出错但浪费 IO,
/// 轮转瞬间连发时去重即可——没赶上的那轮,下轮转会再触发。
static MAINT_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 把一轮归档+清理丢到后台线程(去重:已有维护在跑则丢弃本轮)。
fn spawn_maintenance_thread(maint: Logger) {
    use std::sync::atomic::Ordering;
    // compare_exchange 抢占:抢不到 = 已有维护线程在跑,直接返回。
    if MAINT_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let run = move || {
        maint.compress_cold_and_legacy();
        maint.cleanup_expired();
        MAINT_RUNNING.store(false, Ordering::Release);
    };
    if std::thread::Builder::new()
        .name("log-maint".into())
        .spawn(run)
        .is_err()
    {
        // 线程建不起来(极端):复位标志,别让维护永久卡死。
        MAINT_RUNNING.store(false, Ordering::Release);
    }
}

/// 日志写入器:线程安全,按天\小时切换文件。
pub struct Logger {
    dir: PathBuf,
    retention_days: u32,
    /// 当前打开的文件与对应小时(UNIX 小时数 = 天数*24+小时)。
    inner: Mutex<Inner>,
    /// 是否同时输出到 stdout(GUI 模式下不打,避免刷屏;CLI 模式下打印)。
    echo_stdout: bool,
}

struct Inner {
    hour: u64,
    file: Option<File>,
}

impl Logger {
    /// 创建日志器。目录不存在会自动创建;创建失败则退化为只写 stdout。
    ///
    /// `sync_maintenance = true` 时同步跑归档+清理(单元测试用,断言
    /// 依赖维护完成);生产传 `false`:**归档/清理放后台线程**(启动不卡)——
    /// `archive_old_days` + `cleanup_expired` 要扫全目录,隔天启动还会把
    /// 前一天的全部小时文件 gzip 一遍(几百 MB 日志可达数秒),同步跑会
    /// 拖慢 GUI 启动(窗口已显示但消息泵没开,表现为"未响应")。丢后台后
    /// 即使归档没完,今天的写入也不受影响(归档只动"今天之外"的目录/文件,
    /// 见 archive_old_days 的跳过规则)。
    pub fn new(dir: PathBuf, retention_days: u32, echo_stdout: bool, sync_maintenance: bool) -> Logger {
        let _ = std::fs::create_dir_all(&dir);
        let logger = Logger {
            dir: dir.clone(),
            retention_days: retention_days.max(1),
            inner: Mutex::new(Inner {
                hour: 0,
                file: None,
            }),
            echo_stdout,
        };
        let maint = Logger {
            dir,
            retention_days: retention_days.max(1),
            inner: Mutex::new(Inner {
                hour: 0,
                file: None,
            }),
            echo_stdout: false,
        };
        if sync_maintenance {
            maint.compress_cold_and_legacy();
            maint.cleanup_expired();
        } else {
            spawn_maintenance_thread(maint);
        }
        logger
    }

    /// 在后台线程跑一轮压缩+清理(小时轮转时调用)。
    ///
    /// 轮转本身已在写路径持锁后完成,压缩动的是"停写 ≥ 1 小时"的文件,与
    /// 当小时写入无冲突;丢后台避免把写请求卡在压缩上(一次压缩几百 MB
    /// 能卡数秒,期间所有转发请求的日志写入都要排队)。
    /// 同一时刻只允许一个维护线程在跑:轮转可能连续触发(跨小时边界多
    /// 请求并发),用原子标志去重——已在跑就跳过,下一轮转再试。
    fn spawn_maintenance(&self) {
        let maint = Logger {
            dir: self.dir.clone(),
            retention_days: self.retention_days,
            inner: Mutex::new(Inner {
                hour: 0,
                file: None,
            }),
            echo_stdout: false,
        };
        spawn_maintenance_thread(maint);
    }

    /// 写一条日志(任意 JSON 值;字符串会包成 `{"message": ...}`)。
    pub fn log(&self, level: &str, message: Value) {
        // 布局小时 = 本机天*24 + 本机小时(文件名按本机时间,见模块注释)。
        let (today, hh) = local_layout(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        let layout_hour = today * 24 + hh as u64;
        let line = json!({
            "time": iso_now(),
            "level": level,
            "msg": message,
        });
        let text = line.to_string();

        // 检查是否需要换小时(或首次写)/清理。
        let need_roll = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.hour != layout_hour || inner.file.is_none()
        };
        if need_roll {
            let rolled = {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.hour != layout_hour || inner.file.is_none() {
                    // 天或小时变了:关旧文件,开新文件。
                    inner.file = None;
                    let path = self.layout_hour_file_path(layout_hour);
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    match OpenOptions::new().create(true).append(true).open(&path) {
                        Ok(f) => {
                            inner.hour = layout_hour;
                            inner.file = Some(f);
                            true
                        }
                        Err(e) => {
                            if self.echo_stdout {
                                eprintln!("[日志] 打开日志文件失败: {e}");
                            }
                            false
                        }
                    }
                } else {
                    true
                }
            };
            if rolled {
                self.spawn_maintenance();
            }
        }

        if let Ok(mut inner) = self.inner.lock() {
            if let Some(f) = inner.file.as_mut() {
                let _ = writeln!(f, "{text}");
            }
        }
        if self.echo_stdout {
            println!("[{level}] {text}");
        }
    }

    pub fn info(&self, message: Value) {
        self.log("info", message);
    }

    #[allow(dead_code)]
    pub fn error(&self, message: Value) {
        self.log("error", message);
    }

    /// 当前**布局小时**(本机天*24 + 本机小时)。
    fn current_layout_hour(&self) -> u64 {
        let (day, hh) = local_layout(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        day * 24 + hh as u64
    }

    /// 日志根目录(统计文件与天目录都在它下面)。
    pub fn dir_path(&self) -> &Path {
        &self.dir
    }

    /// 第 `layout_hour` 个**本机布局小时**对应的小时文件完整路径:
    /// `<dir>/<date>/gateway-<date>-<HH>.log`(date/HH 均按本机日历)。
    fn layout_hour_file_path(&self, layout_hour: u64) -> PathBuf {
        let (day, hh) = split_hour(layout_hour);
        let date = days_to_date(day);
        self.dir
            .join(&date)
            .join(format!("gateway-{date}-{hh:02}.log"))
    }

    /// 把今天之外的天目录归档成单文件 `.gz`(隔天自动归档)。
    ///
    /// 在小时轮转(开新小时文件)与启动时调用。今天的天目录只压**停写 ≥ 1
    /// 小时**的小时文件(见 compress_cold_hour_files:写进程要到第一次写新
    /// 小时才换文件,上一小时的文件在整点后仍可能落行);已存在同名 `.gz`
    /// 时跳过(上次归档过,原目录是失败残留也不重复压,留给清理过期时删除,
    /// 避免反复重压一个大目录)。
    ///
    /// 多小时文件 → 多成员 gzip:各小时文件内容依次作为独立 gzip 成员拼接,
    /// 读档用 MultiGzDecoder 依次解出,与逐文件拼接文本等价。
    /// 维护一轮:冷小时文件即时压缩 + 旧版按天单文件压缩。
    ///
    /// 隔天归档已取消(2026-12-23 晚):小时文件停写后各自即时压缩成
    /// `.log.xz` 留在天目录里,不再拼大档——压缩已把盘占用降下来,拼档只会
    /// 重复劳动(全量解压+重压一遍,大目录要几十秒)。天目录因此**长期保留**
    /// (直到过期清理),读路径按"目录里明文+压档混合"设计。
    fn compress_cold_and_legacy(&self) {
        let now_layout = self.current_layout_hour();
        self.compress_cold_hour_files(now_layout);
        // **昨天目录也要扫**(2026-12-24 用户报告:昨天 22/23 点的明文文件
        // 次日 16:00 还没压):compress_cold_hour_files 只看"今天"目录,
        // 进程若跨天未重启,轮转把今天推走后,昨天的明文小时文件**永远
        // 不会再被任何一轮扫到**(新一天的 today 不再包含它)。昨天整天的
        // 文件停写 ≥ 1 小时天然成立,全部可压。
        let (yesterday, _) = split_hour(now_layout.saturating_sub(24));
        self.compress_day_dir_files(yesterday, now_layout);
        // 旧版按天单文件(2026-12-17 之前的布局):今天之外的明文 .log 压 .xz。
        let today = days_to_date(now_layout / 24);
        compress_legacy_day_files(&self.dir, &today);
    }

    /// 把某天目录里**停写 ≥ 1 小时**的明文小时文件逐个压成同名 `.log.xz`
    /// 并删明文(2026-12-23:当天内的日志也即时压缩,不再等到隔天归档;
    /// 当晚压缩算法 gzip → xz,见模块注释的算法选型说明)。
    ///
    /// 冷判定 = 文件小时 ≤ `now_hour - 2`:写进程要到**第一次写新小时**才
    /// 轮转文件,上一小时的文件在整点后仍可能落最后几行(本进程或同目录的
    /// CLI 实例都一样);≤ now−2 的文件任何写进程都不可能再写,压缩 + 删除
    /// 明文不丢行。当前小时与上一小时永远保持明文。
    ///
    /// 已有同名 `.xz` 时跳过(压过;明文是残留,留给过期清理)。旧布局的
    /// `.log.gz` 同名残留同理(旧版压过,内容等价,不重压)。
    /// 空文件直接删,不值得留档。单文件单档 xz。
    fn compress_cold_hour_files(&self, now_layout_hour: u64) {
        let (today, _) = split_hour(now_layout_hour);
        self.compress_day_dir_files(today, now_layout_hour);
    }

    /// 压缩**指定天目录**里停写 ≥ 2 小时的明文小时文件(compress_cold_hour_files
    /// 与昨天目录扫描的公共体,2026-12-24 拆出)。`day` = 文件所在的本机布局天。
    ///
    /// 已有同名 `.xz` 时跳过(压过;明文是残留,留给过期清理)。旧布局的
    /// `.log.gz` 同名残留同理(旧版压过,内容等价,不重压)。
    /// 空文件直接删,不值得留档。单文件单档 xz。
    fn compress_day_dir_files(&self, day: u64, now_layout_hour: u64) {
        let date = days_to_date(day);
        let day_dir = self.dir.join(&date);
        let Ok(rd) = std::fs::read_dir(&day_dir) else {
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // 只认明文小时文件 `gateway-<date>-<HH>.log`。
            if !name.starts_with("gateway-") || !name.ends_with(".log") {
                continue;
            }
            // 文件名里的小时段(最后一段 "-HH")→ 布局小时数,判冷。
            let Some(file_hour) = name
                .strip_suffix(".log")
                .and_then(|s| s.rsplit('-').next())
                .and_then(|hh| hh.parse::<u64>().ok())
                .map(|hh| day * 24 + hh)
            else {
                continue;
            };
            if file_hour + 2 > now_layout_hour {
                continue; // 当前小时 / 上一小时:可能仍在写,不动。
            }
            let xz = path.with_extension("log.xz");
            if xz.exists() {
                continue; // 压过:明文是残留,不重复压。
            }
            // 旧格式 .log.gz 已存在(升级前压过)同样跳过:内容已在 .gz 里,
            // 再压 .xz 会留两份重复档。
            if path.with_extension("log.gz").exists() {
                continue;
            }
            // 空文件直接删,不值得留档。
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if meta.len() == 0 {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            if compress_file_xz(&path, &xz) {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    /// 删除超过保留期的日志(天目录、归档档、旧版单文件一并算)。
    fn cleanup_expired(&self) {
        // 保留期按天算:cutoff 之前的**本机布局天**内文件都删(与文件布局
        // 同一时区,当天目录名直接比日期)。
        let (today_layout, _) = local_layout(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        let cutoff = today_layout.saturating_sub(self.retention_days as u64);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let date = name
                .strip_prefix("gateway-")
                .and_then(|s| s.strip_suffix(".log"))
                .or_else(|| {
                    name.strip_prefix("gateway-")
                        .and_then(|s| s.strip_suffix(".log.xz"))
                })
                .or_else(|| {
                    name.strip_prefix("gateway-")
                        .and_then(|s| s.strip_suffix(".log.gz"))
                })
                // 逐小时请求量统计(归档时从天目录挪出)与日志同寿命。
                .or_else(|| {
                    name.strip_prefix("stats-")
                        .and_then(|s| s.strip_suffix(".json"))
                });
            if let Some(date) = date {
                // 旧版单文件 / 归档档:按日期数字比较。
                if let Some(day) = date_to_days(date) {
                    if day < cutoff {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
                continue;
            }
            // 天目录(纯日期名 YYYY-MM-DD/,小时文件在里面)。
            if let Some(day) = date_to_days(name) {
                if day < cutoff && entry.path().is_dir() {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
    }
}

/// UNIX 小时数 → (UNIX 天数, 0-23 小时)。
fn split_hour(hour: u64) -> (u64, u32) {
    ((hour / 24) as u64, (hour % 24) as u32)
}

/// **布局时刻**(UNIX 秒)→ (本机天数, 本机小时 0-23)。
///
/// 文件布局(天目录/小时文件名/stats 小时键)按本机时区切分:真实 UNIX 秒
/// 加上本机偏移后按 UTC 切,得到的"天数/小时数"即本机日历上的天与小时。
/// 偏移取本机当前时区(chrono Local;夏令时时区内偏移会变——写文件用的
/// `now` 与读文件用的天数各自取当下偏移,边界小时可能归错目录,与旧行为
/// 一样可接受,中国等无夏令时时区完全无此问题)。
fn local_layout(secs: u64) -> (u64, u32) {
    let offset = chrono::Local::now().offset().local_minus_utc() as i64;
    let shifted = (secs as i64 + offset).max(0) as u64;
    ((shifted / 86400) as u64, ((shifted % 86400) / 3600) as u32)
}

/// 本机时区偏移(秒;本地钟面 − UTC 钟面,如中国 = 28800)。
///
/// 供读侧把布局小时键反解回 unix 秒(写侧的 `local_layout` 已内置偏移,
/// 读侧需要显式值)。
pub fn local_utc_offset_secs() -> i64 {
    chrono::Local::now().offset().local_minus_utc() as i64
}

/// `local_layout` 的公开包装:server/main 算"今天/昨天(本机天)"用。
pub fn local_layout_public(secs: u64) -> (u64, u32) {
    local_layout(secs)
}

/// **布局小时**(本机天数*24 + 本机小时)→ 该小时的起始 UNIX 秒(近似:
/// 用当下偏移反算;DST 切换日的边界小时有 ±1h 误差,可接受)。
#[allow(dead_code)]
fn layout_hour_start(layout_hour: u64) -> u64 {
    let offset = chrono::Local::now().offset().local_minus_utc() as i64;
    let shifted = layout_hour * 3600;
    (shifted as i64 - offset).max(0) as u64
}

/// 读某一天的全部日志文本(按行拼接)。
///
/// 优先级:天目录里的明文小时文件与压缩小时档(当天/未归档;`.log.xz` 新档
/// 与历史 `.log.gz` 都认)→ 历史归档档 `gateway-<date>.log.gz`(多成员,
/// 2026-12-23 前的隔天归档产物)→ 旧版单文件 `gateway-<date>.log` / `.gz` /
/// `.xz`。目录不存在或全缺返回空串。`dir` 为日志根目录。
pub fn read_day_text(dir: &Path, day: u64) -> String {
    let date = days_to_date(day);
    // 1) 天目录里的明文小时文件 + 压缩小时档(按文件名 = 小时排序拼接;
    //    冷压缩留下的 .log.xz / .log.gz,混合无妨)。
    let mut out = String::new();
    let day_dir = dir.join(&date);
    if let Ok(rd) = std::fs::read_dir(&day_dir) {
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| {
                        n.starts_with("gateway-")
                            && (n.ends_with(".log") || n.ends_with(".log.gz") || n.ends_with(".log.xz"))
                    })
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        for f in files {
            if let Ok(t) = read_log_file_text(&f) {
                out.push_str(&t);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    // 2) 历史归档档(多成员 gz;2026-12-23 前的隔天归档产物,只读不新写)。
    let gz = dir.join(format!("gateway-{date}.log.gz"));
    if let Ok(f) = File::open(&gz) {
        let mut s = String::new();
        if std::io::Read::read_to_string(&mut MultiGzDecoder::new(f), &mut s).is_ok() {
            return s;
        }
    }
    // 3) 旧版按天单文件(明文 / gz / xz)。
    for name in [
        format!("gateway-{date}.log"),
        format!("gateway-{date}.log.xz"),
        format!("gateway-{date}.log.gz"),
    ] {
        let p = dir.join(&name);
        if p.is_file() {
            if let Ok(t) = read_log_file_text(&p) {
                return t;
            }
        }
    }
    String::new()
}

/// 读单个日志文件为文本:按扩展名分流解压(明文 / gzip 单或多成员 / xz)。
///
/// 解压失败返回空 Err(调用方跳过该文件继续读下一个,与旧行为一致)。
fn read_log_file_text(path: &Path) -> std::io::Result<String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.ends_with(".log.xz") {
        let mut plain = Vec::new();
        let f = File::open(path)?;
        xz::copy_decode(BufReader::new(f), &mut plain)?;
        return Ok(String::from_utf8_lossy(&plain).into_owned());
    }
    let f = File::open(path)?;
    let mut s = String::new();
    if name.ends_with(".log.gz") {
        std::io::Read::read_to_string(&mut MultiGzDecoder::new(BufReader::new(f)), &mut s)?;
    } else {
        std::io::Read::read_to_string(&mut BufReader::new(f), &mut s)?;
    }
    Ok(s)
}

/// 列出某天**按小时从新到旧**排序的数据文件路径(供尾部流式读取)。
/// 天目录里的明文小时文件与压缩小时档(`.log.xz` 新档 / `.log.gz` 旧档,
/// 新→旧)在前;目录不存在/无文件时,历史归档档 `gateway-<date>.log.gz`
/// (2026-12-23 前的隔天归档产物,只读不新写)作为最后一个"文件"(从尾
/// 解压 = 最新的行);旧版单文件同理。找得到的天返回非空 Vec。
fn day_files_newest_first(dir: &Path, day: u64) -> Vec<PathBuf> {
    let date = days_to_date(day);
    let mut files: Vec<PathBuf> = Vec::new();
    let day_dir = dir.join(&date);
    if let Ok(rd) = std::fs::read_dir(&day_dir) {
        for p in rd.flatten().map(|e| e.path()) {
            let ok = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| {
                    n.starts_with("gateway-")
                        && (n.ends_with(".log") || n.ends_with(".log.gz") || n.ends_with(".log.xz"))
                })
                .unwrap_or(false);
            if ok {
                files.push(p);
            }
        }
        // 文件名含小时(HH),字符串排序 = 时间序;反转 = 从新到旧。
        files.sort();
        files.reverse();
    }
    if files.is_empty() {
        // 历史归档档/旧版单文件当作一个整体源追加(从尾部解压读)。
        for cand in [
            dir.join(format!("gateway-{date}.log.gz")),
            dir.join(format!("gateway-{date}.log")),
        ] {
            if cand.is_file() {
                files.push(cand);
                break;
            }
        }
    }
    files
}

/// 「加载更多」流式取行(2026-12-18):在 `day` 的日志里找**满足
/// `pick(line)` 的最新 count 条**——从最新小时文件往旧扫,每文件从文件尾
/// 向前分块读,凑满即停。
///
/// 为什么不读整份:小时文件几十上百 MB(单行可达数百 KB,含完整请求体),
/// `read_day_text` 全量读 + 全量 JSON 解析一次要几秒、内存峰值放大数倍
/// (761MB 文本 → Value 树 ~3GB)——「加载更多」点一下就把前端顶到假死
/// (2026-12-18 用户反馈)。倒着读只需要尾部一两 MB。
///
/// 返回 `(picked, more)`:picked 为**新→旧**排列(与旧实现返回序一致,
/// 前端反转后 prepend);more = 是否还有更早的未取行(文件里还有更旧的
/// 小时文件/更旧的块),前端据此判断"读尽"。
/// `pick` 在解析出的 JSON 行上调用;解析失败的行跳过(与旧行为一致)。
/// 注:gz(归档档与当天即时压缩的小时档)只支持整体解压流式读
/// (MultiGzDecoder 逐成员),从尾解压仍要扫过前面的成员——小时档是单
/// 成员,单文件几百 MB 内可接受;归档档只在历史天出现。
pub fn tail_day_lines<F>(dir: &Path, day: u64, count: usize, mut pick: F) -> (Vec<Value>, bool)
where
    F: FnMut(&Value) -> bool,
{
    let mut picked: Vec<Value> = Vec::new();
    let mut more = false;
    'outer: for path in day_files_newest_first(dir, day) {
        // 压缩档(xz/gz):整体解压逐行(历史 gz 归档档是多成员,新成员在后,
        // 顺序 = 写入序 = 旧→新;倒着读没有意义,只能顺解压)。跳过已读满的
        // 快捷路径:凑满 count 就不再开新文件。
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let is_xz = name.ends_with(".log.xz");
        let is_gz = name.ends_with(".log.gz");
        if is_xz || is_gz {
            let Ok(f) = File::open(&path) else { continue };
            let line_reader: Box<dyn std::io::Read> = if is_xz {
                let mut plain = Vec::new();
                if xz::copy_decode(BufReader::new(f), &mut plain).is_err() {
                    continue;
                }
                Box::new(std::io::Cursor::new(plain))
            } else {
                Box::new(MultiGzDecoder::new(f))
            };
            for line in std::io::BufRead::split(std::io::BufReader::new(line_reader), b'\n') {
                let Ok(bytes) = line else { continue };
                let line = String::from_utf8_lossy(&bytes);
                let line = line.trim_end_matches('\r');
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    if pick(&v) {
                        if picked.len() >= count {
                            // 多收一条用于 more 判断,超出即收手。
                            more = true;
                            break 'outer;
                        }
                        picked.push(v);
                    }
                }
            }
            continue;
        }
        // 明文小时文件:从尾部向前按块读。
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let file_len = meta.len();
        if file_len == 0 {
            continue;
        }
        let Ok(mut f) = File::open(&path) else { continue };
        // 块大小:512KB(单行可达数百 KB,块太小会把行头切出块外读不全)。
        const CHUNK: u64 = 512 * 1024;
        let mut pos = file_len;
        // 剩余未扫前缀长度(尾部向前);0 = 整文件扫完。
        let mut scanned_to_start = false;
        let mut carry = String::new(); // 块边界切开的行头
        while !scanned_to_start {
            let start = pos.saturating_sub(CHUNK);
            let len = (pos - start) as usize;
            let mut buf = vec![0u8; len];
            use std::io::{Read as _, Seek as _, SeekFrom};
            if f.seek(SeekFrom::Start(start)).is_err() || f.read_exact(&mut buf).is_err() {
                break;
            }
            pos = start;
            scanned_to_start = start == 0;
            let block = String::from_utf8_lossy(&buf).into_owned();
            // 拼接:本块文本 + carry(下一块的行头)。按 \n 切,块首残行
            // (不属于完整行,除非 scanned_to_start)丢弃。
            let combined = block + carry.as_str();
            let mut lines: Vec<&str> = combined.split('\n').collect();
            carry = if scanned_to_start {
                String::new()
            } else {
                lines.remove(0).to_string() // 块首残行 → 与上一块(更早)拼接
            };
            // 行序:combined 是文件顺序(旧→新),倒序处理 = 从新到旧。
            for line in lines.into_iter().rev() {
                let line = line.trim_end_matches('\r');
                if line.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    if pick(&v) {
                        if picked.len() >= count {
                            more = true;
                            break 'outer;
                        }
                        picked.push(v);
                    }
                }
            }
        }
        // 整文件扫完仍没凑满:该文件的更早部分(有行被 carry 吞着?不——
        // scanned_to_start 后 carry 清空,首行已在 lines 里)没戏了,继续
        // 上一个(更旧的)小时文件。more 的语义 = "凑满时被截断",只有
        // break 'outer 设它。
    }
    (picked, more)
}

// ---- 每小时请求量统计(stats.json)----

/// 天目录里的统计文件名:请求量按小时计数,GUI「每小时用量」柱状图直接读它,
/// 不再每次刷新全量扫日志行(小时文件几十 MB 时每次图表轮询都要重解析一遍)。
pub const STATS_FILE: &str = "stats.json";

/// 逐小时请求量计数器(进程内累计 + 落盘到天目录 stats.json)。
///
/// 写入端:`GatewayState::record_log` 对请求类条目(与图表同口径:无 `event`
/// 的常规请求行 / `event=route_hit`)调 `bump`,内存累加并**合并落盘**;
/// 读取端:`hourly_requests` 用 `read_day_stats` 拿当天(及昨天,本地天跨界)
/// 各小时计数。文件格式:`{"<布局小时>": count, ...}`(键为**本机布局小时**
/// = 本机天*24 + 本机小时,与日志文件布局同时区——2026-12-23 前是 UTC 小时,
/// 历史文件里的旧键读侧照常当小时数用,图表按秒换算回本地桶,口径不变)。
/// 并发:一把 Mutex 既保内存计数原子,又把读-改-写落盘串行化(请求日志
/// 本就逐条记,合并写一个小 JSON 可忽略)。
pub struct HourlyStats {
    dir: PathBuf,
    inner: Mutex<BTreeMap<u64, u64>>,
}

impl HourlyStats {
    pub fn new(dir: PathBuf) -> HourlyStats {
        HourlyStats {
            dir,
            inner: Mutex::new(BTreeMap::new()),
        }
    }

    /// 计一笔当前小时的请求量并落盘(启动后首次加载已有文件,进程内增量
    /// 叠加在其上——多实例同目录也不会互相覆盖)。
    pub fn bump(&self, layout_hour: u64) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *map.entry(layout_hour).or_insert(0) += 1;
        self.persist(&map);
        // 跨天清理:常驻进程不重启时,内存 map 里还留着昨天(更早天)的
        // 小时键——它们在诞生当天就随 persist 写进当天的 stats.json 了
        // (bump 时 now 天 == 键天),跨天后每次 persist 又被整张合并进
        // **今天**的文件:昨天的量被复制到今天文件里,读侧按"键天 ≠ 文件
        // 天 → 旧 UTC 键"解码,昨夜 22 点的量被画到今天早上 6-7 点
        // (2026-12-30 实测:12-29 22:00 的 407 条出现在 12-30 的 06:00)。
        // 键天 ≠ 当前天即残留,丢弃(计数已安全落盘)。
        let cur_day = layout_hour / 24;
        let stale: Vec<u64> = map
            .keys()
            .filter(|h| *h / 24 != cur_day)
            .copied()
            .collect();
        for h in stale {
            map.remove(&h);
        }
    }

    /// 把内存计数合并写进 stats.json(读盘上现值 → 叠加内存增量 → 原子写)。
    ///
    /// 合并时**只合并键天 == 本文件天号的键**(`h / 24 == day`):bump 的键
    /// 恒为"当下"的布局小时,正常情况全部吻合;吻合才合并是防御——万一调用
    /// 方传入别天的键(或时钟回拨),也别把别的天的量复制进本文件(读侧按
    /// 键天 ≠ 文件天判旧 UTC 键,会画到错误时段,见 bump 的跨天清理注释)。
    fn persist(&self, map: &BTreeMap<u64, u64>) {
        let (day, _) = local_layout(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        let date = days_to_date(day);
        let path = self.dir.join(&date).join(STATS_FILE);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 盘上现值为底(兼容其它实例/上次进程的累计),内存值覆盖同键。
        let mut merged = read_stats_file(&path);
        for (h, c) in map.iter() {
            if h / 24 != day {
                continue;
            }
            merged.insert(*h, *c);
        }
        let tmp = path.with_extension("json.tmp");
        if let Ok(mut f) = File::create(&tmp) {
            if serde_json::to_writer(&mut f, &json!({ "hours": merged })).is_ok() {
                if f.flush().is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        }
    }
}

/// 读一份 stats.json 为 hour→count 映射(文件缺失/损坏返回空表)。
pub fn read_stats_file(path: &Path) -> BTreeMap<u64, u64> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return out;
    };
    if let Some(h) = v.get("hours").and_then(|h| h.as_object()) {
        for (k, c) in h {
            if let (Ok(hour), Some(count)) = (k.parse::<u64>(), c.as_u64()) {
                out.insert(hour, count);
            }
        }
    }
    out
}

/// 读某天(UNIX 天数)的逐小时请求量:当天目录 stats.json;归档/多实例
/// 兼容——目录没了但归档旁落过 stats(archive_old_days 会把它挪成
/// `stats-<date>.json`,见 archive_one_day)也读。没有统计文件返回 None
/// (调用方回退扫日志行,兼容升级前的历史天)。
pub fn read_day_stats(dir: &Path, day: u64) -> Option<BTreeMap<u64, u64>> {
    let date = days_to_date(day);
    let in_dir = dir.join(&date).join(STATS_FILE);
    if in_dir.is_file() {
        return Some(read_stats_file(&in_dir));
    }
    let beside = dir.join(format!("stats-{date}.json"));
    if beside.is_file() {
        return Some(read_stats_file(&beside));
    }
    None
}

/// 旧版按天单文件(`gateway-<date>.log`,2026-12-17 之前的布局)的压缩。
///
/// 单文件单档 xz;读侧 read_day_text 第 3 步兼容(旧 .gz 也照读)。
fn compress_legacy_day_files(dir: &Path, today: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(date) = name
            .strip_prefix("gateway-")
            .and_then(|s| s.strip_suffix(".log"))
        else {
            continue;
        };
        if date == today || date_to_days(date).is_none() {
            continue;
        }
        // 当天文件保持明文;压过的(.xz 或旧 .gz)存在说明已处理,跳过。
        if dir.join(format!("{name}.xz")).exists() || dir.join(format!("{name}.gz")).exists() {
            continue;
        }
        let src = dir.join(name);
        // 大小为 0 的空日志直接删,不值得留一个档。
        let Ok(meta) = std::fs::metadata(&src) else { continue };
        if meta.len() == 0 {
            let _ = std::fs::remove_file(&src);
            continue;
        }
        if compress_file_xz(&src, &dir.join(format!("{name}.xz"))) {
            let _ = std::fs::remove_file(&src);
        }
    }
}

/// 把 `src` 压缩成 xz(LZMA2)写到 `dst`。成功(且解压校验通过)返回 true。
///
/// 先写临时文件 `dst.tmp` 再改名,压缩中途断电不留半截档冒充完整档。
/// 校验 = 压缩后再解压读一遍(解不出即视为失败,不删原文件)。
/// 级别 4(2026-12-24 从 3 升级):**xz-1/3 走 HC4 匹配器,xz-core(c2rust
/// 转译 liblzma)的 hc_find_func 有 depth 下溢 bug**——depth 耗尽后下一轮
/// 先执行 0-1,debug 构建直接 panic(release 静默 wrapping,不崩但语义悬)。
/// 同会话日志正是"同质长文本"形态(2MB 上下文快照 92% 重复),稳态触发。
/// xz-4+ 走 BT4 匹配器,先判后减,结构上不可能下溢;压缩比还略好
/// (真实小时文件 147× vs 141×),耗时 4.9s/48MB vs 0.9s(后台维护线程,
/// 隔天才压,无所谓)。**后台线程 panic 会带崩整个进程,零容忍。**
///
/// 后端 `xz` crate 默认的 `xz-core`:c2rust 转译的纯 Rust liblzma(真实
/// LZMA 编码器;注意 `lzma-rs` 0.3.0 的 xz 编码器是未实现的存根,只做分块
/// 原样存储,不能用)。无 C 编译依赖,6 平台打版无虞。
fn compress_file_xz(src: &Path, dst: &Path) -> bool {
    let Ok(input) = File::open(src) else {
        return false;
    };
    let tmp = dst.with_extension("xz.tmp");
    let Ok(mut out) = File::create(&tmp) else {
        return false;
    };
    let ok = xz::copy_encode(BufReader::new(input), &out, 4).is_ok();
    let _ = out.flush();
    drop(out);
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    // 解压校验:xz 流能完整读通才算压缩成功(防止磁盘满/损坏的坏档)。
    // 流式灌进 sink,不占内存(历史日志可能几百 MB)。
    let ok = File::open(&tmp)
        .map(BufReader::new)
        .map(|r| xz::copy_decode(r, std::io::sink()).is_ok())
        .unwrap_or(false);
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    match std::fs::rename(&tmp, dst) {
        Ok(()) => true,
        Err(_) => {
            let _ = std::fs::remove_file(&tmp);
            false
        }
    }
}

/// UNIX 天数 → `YYYY-MM-DD`(民用算法,无外部依赖)。
pub fn days_to_date(days: u64) -> String {
    // Howard Hinnant 的 civil_from_days。
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DD` → UNIX 天数;格式错误返回 None。
pub fn date_to_days(s: &str) -> Option<u64> {
    let mut it = s.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) as u64)
}

/// 当前 UTC 时间的 ISO 字符串(到秒)。
pub fn iso_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    format!("{}T{h:02}:{mi:02}:{s:02}Z", days_to_date(days))
}

/// 默认日志目录:`~/.linx-agent/logs/`(旧 `~/.agent-gateway/logs/` 首次运行
/// 时随数据目录整体迁移,见 config::data_home_dir)。
pub fn default_log_dir() -> PathBuf {
    crate::config::data_home_dir().join("logs")
}

/// 安装 panic 钩子:panic 消息追加写到日志根目录的 `panic.log`(一行一条,
/// 带时间戳与线程名)。**必须独立于 Logger**——panic 可能在任何时刻发生
/// (包括持锁/日志线程内部),走 Logger 会再入锁死锁;直接 OpenOptions 追加,
/// 失败静默(panic 路径上没有更好的去处)。
///
/// 背景(2026-12-18 崩溃排查):GUI 是 Windows 子系统,stderr 丢弃,panic
/// 消息完全不可见,事件日志只有 `0xc0000409` fail-fast(panic=abort 的
/// __fastfail),表现为"无缘无故退出进程"。装上钩子后 panic.log 里能看到
/// panic 位置与消息。abort 时 unwind 前消息已落盘(hook 先于 abort 运行)。
pub fn install_panic_hook() {
    let dir = default_log_dir();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>").to_string();
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let msg = payload_string(info);
        let line = json!({
            "time": iso_now(),
            "level": "panic",
            "msg": {
                "message": msg,
                "thread": name,
                "location": loc,
            }
        });
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("panic.log"))
        {
            let _ = writeln!(f, "{line}");
        }
        // stderr 也打一份(CLI 模式可见;GUI 模式丢弃无害)。
        eprintln!("[panic] {msg} at {loc} (thread {name})");
    }));
}

/// 从 panic 信息提取 payload 字符串(&str / String / 其他)。
fn payload_string(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// 从日志目录里列出保留期内的日志文件(调试/GUI 用)。
/// 归档档列 `gateway-*.log.gz`,明文列 `gateway-*.log`(旧版单文件;新版小时
/// 文件在天目录里,此处仍以根目录条目为准)。
#[cfg_attr(not(test), allow(dead_code))]
#[cfg_attr(test, allow(dead_code))]
pub fn list_log_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(n) = name.to_str() {
                if n.starts_with("gateway-")
                    && (n.ends_with(".log") || n.ends_with(".log.gz"))
                {
                    out.push(n.to_string());
                }
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_day_lines_reads_tail_not_head() {
        // 天目录 + 两个小时文件(02 旧 03 新,各多行);「加载更多」要的是
        // **紧挨指定 time 之前**的一批——从尾部流式读,不该碰文件头。
        let dir = std::env::temp_dir().join(format!("agent-gw-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day = 20670; // 2026-09-08 附近,任取
        let day_dir = dir.join(days_to_date(day));
        std::fs::create_dir_all(&day_dir).unwrap();
        // 02 文件:100 行(time t900..t999);03 文件:100 行(t1000..t1099)。
        for hh in ["02", "03"] {
            let base = if hh == "02" { 900u64 } else { 1000 };
            let mut text = String::new();
            for i in 0..100u64 {
                // 外壳行含 msg.time(与 Logger 落盘格式一致);塞点填充字节
                // 模拟大行(>1KB)让块边界有实义。
                text.push_str(&format!(
                    "{{\"time\":\"2026-09-08T{}:00:00Z\",\"level\":\"info\",\"msg\":{{\"time\":\"t{}\",\"pad\":\"{}\"}}}}\n",
                    hh,
                    base + i,
                    "x".repeat(1500)
                ));
            }
            std::fs::write(day_dir.join(format!("gateway-2026-09-08-{hh}.log")), text).unwrap();
        }
        // 取 time < t1090 的最新 5 条 → 应是 t1089..t1085(03 文件尾部),
        // 新→旧;不该碰 02 文件。
        let (picked, more) = tail_day_lines(&dir, day, 5, |v| {
            v.get("msg")
                .and_then(|m| m.get("time"))
                .and_then(|t| t.as_str())
                .and_then(|s| s.strip_prefix('t'))
                .and_then(|s| s.parse::<u64>().ok())
                .map(|t| t < 1090)
                .unwrap_or(false)
        });
        let times: Vec<u64> = picked
            .iter()
            .filter_map(|v| {
                v.get("msg")
                    .and_then(|m| m.get("time"))
                    .and_then(|t| t.as_str())
                    .and_then(|s| s.strip_prefix('t'))
                    .and_then(|s| s.parse::<u64>().ok())
            })
            .collect();
        assert_eq!(times, vec![1089, 1088, 1087, 1086, 1085]);
        assert!(more, "文件里还有更早的行,more 应为 true");
        // 取 10 条跨到 02 文件:03 的 t<1000 没有行,继续扫 02 → t999..t990。
        let (picked2, _) = tail_day_lines(&dir, day, 10, |v| {
            v.get("msg")
                .and_then(|m| m.get("time"))
                .and_then(|t| t.as_str())
                .and_then(|s| s.strip_prefix('t'))
                .and_then(|s| s.parse::<u64>().ok())
                .map(|t| t < 1000)
                .unwrap_or(false)
        });
        let times2: Vec<u64> = picked2
            .iter()
            .filter_map(|v| {
                v.get("msg")
                    .and_then(|m| m.get("time"))
                    .and_then(|t| t.as_str())
                    .and_then(|s| s.strip_prefix('t'))
                    .and_then(|s| s.parse::<u64>().ok())
            })
            .collect();
        assert_eq!(times2, vec![999, 998, 997, 996, 995, 994, 993, 992, 991, 990]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn date_roundtrip() {
        for &(y, m, d) in &[(2026, 1, 1), (2026, 11, 29), (2024, 2, 29), (1970, 1, 1)] {
            let days = date_to_days(&format!("{y:04}-{m:02}-{d:02}")).unwrap();
            assert_eq!(days_to_date(days), format!("{y:04}-{m:02}-{d:02}"));
        }
    }

    #[test]
    fn hourly_stats_bump_persist_and_read() {
        let dir = std::env::temp_dir().join(format!("agent-gw-stats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let day = 20462; // 2026-01-01 附近,任取
        let date = days_to_date(day);
        let day_dir = dir.join(&date);
        std::fs::create_dir_all(&day_dir).unwrap();
        // 预置一份已有统计(模拟另一实例/上一进程写的)。
        std::fs::write(
            day_dir.join(STATS_FILE),
            r#"{"hours": {"1767225600": 7}}"#,
        )
        .unwrap();
        // bump 同一小时:内存计数叠加在盘上现值之上(读-改-写合并)。
        let _stats = HourlyStats::new(dir.clone());
        // 直接写盘上现值再 bump:persist 会把内存值覆盖同键 → 1。
        // 为了不依赖当前时间(bump 用 now 的天目录),这里绕过 bump 直接测
        // read_stats_file + read_day_stats + 归档挪移。
        let map = read_stats_file(&day_dir.join(STATS_FILE));
        assert_eq!(map.get(&1767225600), Some(&7));
        // read_day_stats:天目录里能读到。
        assert_eq!(
            read_day_stats(&dir, day).unwrap().get(&1767225600),
            Some(&7)
        );
        // 归档场景:stats.json 挪到根目录 stats-<date>.json 后照样能读,
        // 天目录里的不再存在。
        std::fs::rename(
            day_dir.join(STATS_FILE),
            dir.join(format!("stats-{date}.json")),
        )
        .unwrap();
        assert!(read_day_stats(&dir, day).is_some());
        assert!(day_dir.join(STATS_FILE).is_file() == false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hourly_stats_bump_writes_into_today_dir() {
        let dir = std::env::temp_dir().join(format!("agent-gw-stats2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stats = HourlyStats::new(dir.clone());
        // 键 = 布局小时(本机天*24+本机小时,与文件名同时区——2026-12-23 起)。
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (day, hh) = local_layout(secs);
        let hour = day * 24 + hh as u64;
        stats.bump(hour);
        stats.bump(hour);
        // 落盘位置 = 当前本机天的目录,值 = 2(内存计数两次)。
        let date = days_to_date(day);
        let map = read_stats_file(&dir.join(&date).join(STATS_FILE));
        assert_eq!(map.get(&hour), Some(&2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hourly_stats_stale_day_keys_not_carried_into_new_day() {
        // 跨天残留(2026-12-30 实测):常驻进程跨天不重启,内存 map 里昨天
        // 的小时键在今天的 bump 里被整张 persist 进**今天**的 stats.json,
        // 读侧按"键天 ≠ 文件天 → 旧 UTC 键"解码,昨夜 22 点的量画到今天
        // 06:00。修后:bump 跨天清理内存残留 + persist 只合并键天吻合的键。
        let dir = std::env::temp_dir().join(format!("agent-gw-stats3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stats = HourlyStats::new(dir.clone());
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (day, hh) = local_layout(secs);
        let today_hour = day * 24 + hh as u64;
        // 模拟昨天残留:直接往内存里塞昨天的键(绕过 bump——用今日 bump 触发
        // persist 前种下)。昨日键 = (day-1)*24 + 22。
        let yesterday_hour = (day - 1) * 24 + 22;
        {
            let mut map = stats.inner.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(yesterday_hour, 407);
        }
        // 今天的 bump:残留键应在 persist 前被过滤(persist 不写它)、persist
        // 后被从内存丢弃。
        stats.bump(today_hour);
        let date = days_to_date(day);
        let today_map = read_stats_file(&dir.join(&date).join(STATS_FILE));
        assert_eq!(today_map.get(&today_hour), Some(&1));
        assert_eq!(
            today_map.get(&yesterday_hour),
            None,
            "昨天的键不得混进今天的 stats.json"
        );
        // 内存里的残留也被丢弃(后续 persist 不再复制)。
        assert!(!stats
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&yesterday_hour));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn epoch_is_1970_01_01() {
        assert_eq!(days_to_date(0), "1970-01-01");
        assert_eq!(date_to_days("1970-01-01"), Some(0));
    }

    #[test]
    fn local_layout_matches_chrono_local() {
        // 布局换算 = chrono 本地时间的 (天, 小时)。直接对拍 chrono:
        use chrono::TimeZone;
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (day, hh) = local_layout(secs);
        let date = days_to_date(day);
        let expect = chrono::Local
            .timestamp_opt(secs as i64, 0)
            .unwrap()
            .format("%Y-%m-%d %H")
            .to_string();
        assert_eq!(
            format!("{date} {hh:02}"),
            expect,
            "布局换算应与 chrono Local 一致"
        );
        // UNIX 纪元在东八区是 1970-01-01 08 点(负偏移时区则是 1969-12-31)。
        let (d0, h0) = local_layout(0);
        let d0_str = days_to_date(d0);
        let expect0 = chrono::Local
            .timestamp_opt(0, 0)
            .unwrap()
            .format("%Y-%m-%d %H")
            .to_string();
        assert_eq!(format!("{d0_str} {h0:02}"), expect0);
    }

    #[test]
    fn writes_hourly_files_and_cleans_expired() {
        let dir = std::env::temp_dir().join(format!("agent-gw-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 旧版过期单文件:启动清理应删除。
        let old = dir.join("gateway-2020-01-01.log");
        std::fs::write(&old, "{}\n").unwrap();
        // 过期天目录(纯日期名):启动清理应删除。
        let old_dir = dir.join("2020-01-02");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(old_dir.join("gateway-2020-01-02-10.log"), "{}\n").unwrap();
        let logger = Logger::new(dir.clone(), 2, false, true);
        logger.info(json!({"event": "test"}));
        assert!(!old.exists(), "过期单文件应被删除");
        assert!(!old_dir.exists(), "过期天目录应被删除");
        // 今天的小时文件存在(天目录 + gateway-<date>-HH.log;本机时区)。
        let now_layout = current_layout_hour_test();
        let today = days_to_date(now_layout / 24);
        let hh = (now_layout % 24) as u32;
        let f = dir
            .join(&today)
            .join(format!("gateway-{today}-{hh:02}.log"));
        assert!(f.exists(), "当天小时文件应存在: {}", f.display());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn yesterday_dir_is_kept_not_archived() {
        // 隔天归档已取消:昨天的天目录与里面的压缩小时档原样保留(只读),
        // 过期才删。
        let dir = std::env::temp_dir().join(format!("agent-gz-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 昨天的天目录(两个小时文件,预先压成 .gz 模拟停写后的常态)。
        let yesterday = days_to_date(
            (current_layout_hour_test() / 24).saturating_sub(1),
        );
        let ydir = dir.join(&yesterday);
        std::fs::create_dir_all(&ydir).unwrap();
        std::fs::write(ydir.join(format!("gateway-{yesterday}-08.log")), "{\"a\":1}\n".repeat(50))
            .unwrap();
        std::fs::write(ydir.join(format!("gateway-{yesterday}-09.log")), "{\"b\":2}\n".repeat(50))
            .unwrap();
        let ancient = dir.join("gateway-2020-01-01.log.gz");
        std::fs::write(&ancient, b"stale").unwrap();
        let logger = Logger::new(dir.clone(), 2, false, true);
        logger.info(json!({"event": "test"}));
        // 天目录保留(不再归档删除),读路径认里面的明文小时文件。
        assert!(ydir.is_dir(), "昨天的天目录不再被归档删除");
        let text = read_day_text(&dir, date_to_days(&yesterday).unwrap());
        assert_eq!(text.lines().filter(|l| !l.is_empty()).count(), 100, "两小时文件 100 行都在");
        // 超期归档档被清理。
        assert!(!ancient.exists(), "过期的 .gz 应被删除");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_flat_day_file_still_readable_and_compressed() {
        let dir = std::env::temp_dir().join(format!("agent-gz-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 旧版布局:昨天的按天单文件。
        let yesterday = days_to_date(
            (current_layout_hour_test() / 24).saturating_sub(1),
        );
        std::fs::write(dir.join(format!("gateway-{yesterday}.log")), "{\"old\":true}\n".repeat(20))
            .unwrap();
        let _logger = Logger::new(dir.clone(), 2, false, true);
        // 旧文件被压成 .xz,read_day_text 仍可读。
        assert!(!dir.join(format!("gateway-{yesterday}.log")).exists());
        assert!(dir.join(format!("gateway-{yesterday}.log.xz")).exists());
        let text = read_day_text(&dir, date_to_days(&yesterday).unwrap());
        assert_eq!(text.lines().filter(|l| !l.is_empty()).count(), 20);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_day_dir_is_kept_not_archived() {
        // 隔天归档取消后没有"归档时空目录顺带删"的行为;空目录留在盘上,
        // 过期清理负责删(这里只断言不被主动删除/报错)。
        let dir = std::env::temp_dir().join(format!("agent-gz-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let yesterday = days_to_date(
            (current_layout_hour_test() / 24).saturating_sub(1),
        );
        std::fs::create_dir_all(dir.join(&yesterday)).unwrap();
        let _logger = Logger::new(dir.clone(), 2, false, true);
        // 不归档也不删除(保留期内)。
        assert!(dir.join(&yesterday).is_dir(), "空天目录保留,过期才删");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 造一个"今天"天目录,内含三个小时文件:冷(hh−3)、温(hh−1,上一
    /// 小时,仍在写)、当前(hh)。行用外壳格式(与 Logger 落盘一致),
    /// msg 带各自的标记键(cold/warm/hot)与递增 time,供尾部读过滤。
    /// 小时按**布局口径**(本机天*24+本机小时,与被测代码同口径)。
    /// 返回 (dir, now_layout_hour, today_layout_day)。
    fn cold_day_setup(tag: &str) -> (PathBuf, u64, u64, u64) {
        // 返回 (dir, now_hour, cold_abs, warm_abs):冷/温用**绝对布局
        // 小时**(now_hour−3 / −1,跨天自动落到昨天的天目录)——2026-12-26
        // 修:此前用 (now_hour−3)%24 当钟点写进"今天"目录,午夜后 3 小时
        // 内(00:00–02:59)会算出未来小时,压缩器判不冷,测试必挂。
        let dir = std::env::temp_dir().join(format!("agent-cold-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now_hour = current_layout_hour_test();
        for (off, marker) in [(3usize, "cold"), (1, "warm"), (0, "hot")] {
            let abs = now_hour - off as u64; // 绝对布局小时(回退跨天)
            let (day, hh) = split_hour(abs);
            let date = days_to_date(day);
            let day_dir = dir.join(&date);
            std::fs::create_dir_all(&day_dir).unwrap();
            let base = abs * 1000;
            let mut text = String::new();
            for i in 0..10u64 {
                text.push_str(&format!(
                    "{{\"time\":\"2026-12-23T00:00:00Z\",\"level\":\"info\",\"msg\":{{\"{marker}\":true,\"time\":\"t{}\"}}}}\n",
                    base + i,
                ));
            }
            std::fs::write(
                day_dir.join(format!("gateway-{date}-{hh:02}.log")),
                text,
            )
            .unwrap();
        }
        (dir, now_hour, now_hour - 3, now_hour - 1)
    }

    #[test]
    fn cold_hour_files_compressed_within_today() {
        let (dir, now_hour, cold_abs, warm_abs) = cold_day_setup("main");
        let (cold_day, cold_hh) = split_hour(cold_abs);
        let (warm_day, warm_hh) = split_hour(warm_abs);
        let (hot_day, hot_hh) = split_hour(now_hour);
        let cold_dir = dir.join(days_to_date(cold_day));
        let warm_dir = dir.join(days_to_date(warm_day));
        let hot_dir = dir.join(days_to_date(hot_day));
        let today = days_to_date(now_hour / 24);
        // 走维护一轮(冷压缩在 compress_cold_and_legacy 里)。
        let logger = Logger::new(dir.clone(), 2, false, true);
        logger.info(json!({"event": "test"}));
        // 冷文件(−3h,跨天归昨天)被压成 .log.xz,明文消失;温(−1h)/
        // 当前(0h)保持明文。
        assert!(
            cold_dir.join(format!("gateway-{}-{cold_hh:02}.log.xz", days_to_date(cold_day))).is_file(),
            "冷小时文件应被即时压缩"
        );
        assert!(
            !cold_dir.join(format!("gateway-{}-{cold_hh:02}.log", days_to_date(cold_day))).exists(),
            "冷小时明文应被删除"
        );
        assert!(warm_dir.join(format!("gateway-{}-{warm_hh:02}.log", days_to_date(warm_day))).is_file(), "上一小时保持明文");
        assert!(hot_dir.join(format!("gateway-{}-{hot_hh:02}.log", days_to_date(hot_day))).is_file(), "当前小时保持明文");
        // 读路径照常:read_day_text 混合明文+压档,三类标记行都在
        // (冷行在冷文件所属的天目录——午夜前 3 小时跑时是昨天)。
        let cold_text = read_day_text(&dir, cold_day);
        assert!(cold_text.contains("\"cold\":true"), "冷档内容应可读");
        // 温/热各自在所属天目录(午夜前 3 小时跑时温在昨天)。
        let warm_text = read_day_text(&dir, warm_day);
        assert!(warm_text.contains("\"warm\":true"), "温档(所在天)应可读");
        let hot_text = read_day_text(&dir, hot_day);
        assert!(hot_text.contains("\"hot\":true"), "热档(所在天)应可读");
        // 尾部流式读(tail_day_lines)也能读出压档里的行。
        let (picked, _) = tail_day_lines(&dir, cold_day, 100, |v| {
            v.get("msg").and_then(|m| m.get("cold")).and_then(|c| c.as_bool()).unwrap_or(false)
        });
        assert_eq!(picked.len(), 10, "压档里的冷行应被尾部读命中");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cold_compression_respects_existing_gz_and_empty_file() {
        let (dir, now_hour, cold_abs, warm_abs) = cold_day_setup("reuse");
        let _ = warm_abs;
        let (cold_day, cold_hh) = split_hour(cold_abs);
        let cold_date = days_to_date(cold_day);
        let cold_dir = dir.join(&cold_date);
        // 冷文件位置预置一份旧格式 .gz(模拟升级前已压):明文残留应被跳过。
        let cold_name = format!("gateway-{cold_date}-{cold_hh:02}");
        std::fs::remove_file(cold_dir.join(format!("{cold_name}.log"))).unwrap();
        std::fs::write(cold_dir.join(format!("{cold_name}.log.gz")), b"stale-bytes").unwrap();
        std::fs::write(cold_dir.join(format!("{cold_name}.log")), "{\"residual\":1}\n").unwrap();
        // 另一个冷小时:空明文文件应直接删而不留档(−5h,同为绝对回退)。
        let (empty_day, empty_hh) = split_hour(now_hour - 5);
        let empty_date = days_to_date(empty_day);
        let empty_dir = dir.join(&empty_date);
        std::fs::create_dir_all(&empty_dir).unwrap();
        std::fs::write(empty_dir.join(format!("gateway-{empty_date}-{empty_hh:02}.log")), "").unwrap();
        let logger = Logger::new(dir.clone(), 2, false, true);
        logger.info(json!({"event": "test"}));
        // 预置 .gz 原样保留(没被重压覆盖);明文残留不动(内容可能在 .gz 里
        // 已有,重压会重复,留给过期清理)。
        assert_eq!(
            std::fs::read(cold_dir.join(format!("{cold_name}.log.gz"))).unwrap(),
            b"stale-bytes",
            "已有 .gz 不应被重压覆盖"
        );
        assert!(cold_dir.join(format!("{cold_name}.log")).is_file(), "已有 .gz 时的明文残留不动");
        // 空文件:明文被删且不产生档。
        assert!(!empty_dir.join(format!("gateway-{empty_date}-{empty_hh:02}.log")).exists());
        assert!(!empty_dir.join(format!("gateway-{empty_date}-{empty_hh:02}.log.xz")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xz_cold_files_readable_after_maintenance() {
        // 冷小时文件被压成 .log.xz 后,读路径(全量读/尾部流式读)应原样
        // 读出行内容;天目录保留(隔天归档已取消)。
        let (dir, now_hour, cold_abs, warm_abs) = cold_day_setup("xzread");
        let (cold_day, cold_hh) = split_hour(cold_abs);
        let (warm_day, warm_hh) = split_hour(warm_abs);
        let (hot_day, hot_hh) = split_hour(now_hour);
        let cold_dir = dir.join(days_to_date(cold_day));
        let warm_dir = dir.join(days_to_date(warm_day));
        let hot_dir = dir.join(days_to_date(hot_day));
        let logger = Logger::new(dir.clone(), 2, false, true);
        logger.info(json!({"event": "test"}));
        // 冷文件(−3h,跨天归昨天)被压成 .log.xz,明文消失;温(−1h)/
        // 当前(0h)保持明文。
        assert!(
            cold_dir.join(format!("gateway-{}-{cold_hh:02}.log.xz", days_to_date(cold_day))).is_file(),
            "冷小时文件应被即时压缩成 xz"
        );
        assert!(
            !cold_dir.join(format!("gateway-{}-{cold_hh:02}.log", days_to_date(cold_day))).exists(),
            "冷小时明文应被删除"
        );
        assert!(warm_dir.join(format!("gateway-{}-{warm_hh:02}.log", days_to_date(warm_day))).is_file(), "上一小时保持明文");
        assert!(hot_dir.join(format!("gateway-{}-{hot_hh:02}.log", days_to_date(hot_day))).is_file(), "当前小时保持明文");
        // 天目录保留(隔天归档取消):模拟隔天再触发一轮维护,目录不动。
        let logger2 = Logger::new(dir.clone(), 2, false, true);
        logger2.info(json!({"event": "test2"}));
        assert!(cold_dir.is_dir(), "天目录不再被隔天归档删除");
        // 读路径照常:read_day_text 混合明文+xz 档,各标记行在各自天目录
        // (午夜前 3 小时跑时温在昨天、冷在昨天)。
        let cold_text = read_day_text(&dir, cold_day);
        assert!(cold_text.contains("\"cold\":true"), "xz 档内容应可读");
        let warm_text = read_day_text(&dir, warm_day);
        assert!(warm_text.contains("\"warm\":true"), "温档(所在天)应可读");
        let hot_text = read_day_text(&dir, hot_day);
        assert!(hot_text.contains("\"hot\":true"), "热档(所在天)应可读");
        // 尾部流式读(tail_day_lines)也能读出 xz 档里的行。
        let (picked, _) = tail_day_lines(&dir, cold_day, 100, |v| {
            v.get("msg").and_then(|m| m.get("cold")).and_then(|c| c.as_bool()).unwrap_or(false)
        });
        assert_eq!(picked.len(), 10, "xz 档里的冷行应被尾部读命中");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_gz_hour_files_still_readable_alongside_xz() {
        // 历史兼容:同一目录里旧 gzip 小时档与新 xz 小时档混存,读路径都要
        // 认(gzip 读 gz,xz 读 xz,按扩展名分流)。
        let (dir, now_hour, cold_abs, warm_abs) = cold_day_setup("mixera");
        // 冷小时(−3h)压成旧格式 .log.gz(模拟升级前压缩的档):手工编一个
        // 最小 gzip 成员(单行 JSON 的 gzip,flate2 编码)。绝对回退,跨天
        // 归属各自的天目录。
        let (cold_day, cold_hh) = split_hour(cold_abs);
        let (warm_day, warm_hh) = split_hour(warm_abs);
        let cold_date = days_to_date(cold_day);
        let cold_dir = dir.join(&cold_date);
        let cold_name = format!("gateway-{cold_date}-{cold_hh:02}");
        {
            use flate2::write::GzEncoder;
            use flate2::Compression;
            let f = File::create(cold_dir.join(format!("{cold_name}.log.gz"))).unwrap();
            let mut enc = GzEncoder::new(f, Compression::fast());
            for i in 0..10u64 {
                use std::io::Write as _;
                writeln!(
                    enc,
                    "{{\"time\":\"t1\",\"level\":\"info\",\"msg\":{{\"cold\":true,\"i\":{}}}}}",
                    i
                )
                .unwrap();
            }
            enc.finish().unwrap();
        }
        std::fs::remove_file(cold_dir.join(format!("{cold_name}.log"))).unwrap();
        // 温小时(−1h)压成新格式 .log.xz。
        let warm_date = days_to_date(warm_day);
        let warm_dir = dir.join(&warm_date);
        let warm_name = format!("gateway-{warm_date}-{warm_hh:02}");
        assert!(compress_file_xz(
            &warm_dir.join(format!("{warm_name}.log")),
            &warm_dir.join(format!("{warm_name}.log.xz")),
        ));
        std::fs::remove_file(warm_dir.join(format!("{warm_name}.log"))).unwrap();
        // 全量读:gz 与 xz 的行都能读出(各自的天目录)。
        let cold_text = read_day_text(&dir, cold_day);
        assert!(cold_text.contains("\"cold\":true"), "旧 gz 档应可读");
        let warm_text = read_day_text(&dir, warm_day);
        assert!(warm_text.contains("\"warm\":true"), "新 xz 档应可读");
        // 尾部读:两种档都能命中(各自天目录分别读)。
        let (picked_cold, _) = tail_day_lines(&dir, cold_day, 100, |v| {
            v.get("msg").and_then(|m| m.get("cold")).and_then(|c| c.as_bool()).unwrap_or(false)
        });
        let (picked_warm, _) = tail_day_lines(&dir, warm_day, 100, |v| {
            v.get("msg").and_then(|m| m.get("warm")).and_then(|c| c.as_bool()).unwrap_or(false)
        });
        assert_eq!(picked_cold.len() + picked_warm.len(), 20, "gz+xz 两档各 10 行都应命中");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn current_hour_unix() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 3600)
            .unwrap_or(0)
    }

    /// 当前**布局小时**(本机天*24+本机小时;测试造期望文件路径统一走它,
    /// 与被测代码同口径——文件名是本机时区,2026-12-23 起)。
    fn current_layout_hour_test() -> u64 {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (day, hh) = local_layout(secs);
        day * 24 + hh as u64
    }
}
