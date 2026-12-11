//! 应用自更新:发现新版本 exe → 校验 → 换文件 → 重启。
//!
//! 文件约定(全部在**启动目录**——快捷方式指向的 `linx-agent.exe` 所在处,
//! 通常是 target\release;`~\.linx-agent\` 下不再放任何 exe):
//! - **启动入口** `linx-agent.exe`(不带版本号):cargo 编译产物,快捷方式指向
//!   它。启动后自搬迁成带版本号副本常驻,自身立即退出——运行中的进程不
//!   占用 cargo 产物,重新编译不需要先杀实例;
//! - **常驻运行版本 = 更新包** `linx-agent-0.0.<编译时间>.exe`(带版本号):
//!   postbuild 生成的产物既是更新包也是常驻文件,更新时直接 spawn 它,
//!   不再复制出第三份。
//!
//! 改名兼容(旧名 `agent.exe` / `agent-0.0.*.exe`):旧版产物仍按墓碑/过期包
//! 清理,已消费的旧更新包不会误判成新版本;旧入口 exe 由用户下次用新快捷
//! 方式启动,不参与新更新链(旧名不匹配 `is_update_candidate_name`)。
//!
//! 更新流程:扫描目录里的带版本号产物 → 编译时间比当前新 → 刷新启动入口
//! `linx-agent.exe` = 新版本(快捷方式下次启动即新版)→ 直接 spawn 候选包(新
//! 常驻)→ 旧常驻文件(运行中被锁定,删不掉)等新进程下次启动按「编译时间
//! 更旧」清理。
//!
//! 自搬迁:release 构建以不带版本号的 `linx-agent.exe` 启动时,同目录复制自身
//! 为带版本号副本再 spawn 常驻;从旧版运行目录(~\.agent-gateway\app)被
//! 旧版更新器拉起时,按 --from 的目录自愈回启动目录。
//!
//! 版本比较:每个 exe 里都有编译期注入的标记字符串 `agent-build-ts=<unix秒>`
//! (`main.rs::BUILD_STAMP`,沿用旧键名——二进制标记格式,改了新旧包互认失败),
//! 读二进制搜该标记,时间戳更大即更新。
//!
//! 换文件(Windows):运行中的 exe 不能覆盖也不能删,但**可以改名**——先把旧
//! exe 改名 `linx-agent.exe.old.*`,再把新 exe 复制到原路径;下次启动清理 .old 残留。

use std::env::current_exe;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 启动来源 exe 路径(--from 参数):自搬迁/更新重启时传递。
/// 其所在目录是「本地新版本」的默认扫描位置(如 target\release);
/// 若该文件带版本号,新进程起来后把它删掉(只保留不带版本号的运行版本)。
static LAUNCH_FROM: OnceLock<PathBuf> = OnceLock::new();

/// 记录启动来源 exe(仅首次有效)。
pub fn set_launch_from(p: PathBuf) {
    let _ = LAUNCH_FROM.set(p);
}

/// 启动来源 exe 路径。
pub fn launch_from() -> Option<&'static PathBuf> {
    LAUNCH_FROM.get()
}

/// 配置根目录 `~\.linx-agent\`(扫描状态文件放这里;约定:**不放任何 exe**)。
pub fn base_home_dir() -> PathBuf {
    crate::config::data_home_dir()
}

/// 旧版运行目录 `~\.linx-agent\app\`(旧版自搬迁落点,含一个常驻
/// `agent.exe`)。新版启动时清空删除,见 `cleanup_legacy_app_dir()`。
pub fn runtime_dir() -> PathBuf {
    base_home_dir().join("app")
}

/// 当前 exe 是否在 cargo 编译产物目录里(target\release / target\debug)。
pub fn in_target_build_dir() -> bool {
    let Ok(exe) = current_exe() else {
        return false;
    };
    let p = exe.to_string_lossy().to_lowercase();
    p.contains("target\\release")
        || p.contains("target/release")
        || p.contains("target\\debug")
        || p.contains("target/debug")
}

/// 当前运行的 exe 是否为带版本号的常驻文件(新约定下的常态)。
pub fn running_versioned() -> bool {
    current_exe()
        .ok()
        .map(|p| is_versioned_exe_file(&p))
        .unwrap_or(false)
}

/// 当前应用的 bin 名(不带扩展名):`linx-agent`。
pub const APP_BIN_NAME: &str = "linx-agent";
/// 改名前的 bin 名(旧入口/旧更新包仍按墓碑与过期包清理)。
pub const LEGACY_BIN_NAME: &str = "agent";

/// 文件名是否是带版本号的产物名:`linx-agent-0.0.<纯数字>.exe`
/// (旧名 `agent-0.0.<数字>.exe` 也认——已消费的旧包按过期清理,不误判成新版本)。
pub fn is_versioned_exe_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    let Some(rest) = lower
        .strip_prefix(&format!("{APP_BIN_NAME}-0.0."))
        .or_else(|| lower.strip_prefix(&format!("{LEGACY_BIN_NAME}-0.0.")))
    else {
        return false;
    };
    let Some(digits) = rest.strip_suffix(".exe") else {
        return false;
    };
    digits.len() >= 8 && digits.bytes().all(|b| b.is_ascii_digit())
}

/// 文件名是否是本应用的更新候选:`linx-agent*.exe`(新名),
/// 或旧名 `agent-*.exe` 带版本号产物(仅用于清理,不作为更新来源)。
/// 旧名不带版本号的入口 `agent.exe` 不算(那是旧版 cargo 产物,与新版无关)。
fn is_update_candidate_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.starts_with(&format!("{APP_BIN_NAME}")) && lower.ends_with(".exe") {
        return true;
    }
    false
}

/// 文件名是否是改名遗留的旧产物(墓碑/旧更新包/旧入口):
/// `agent*.exe` 及 `agent*.old.*` / `agent*.tmp` 墓碑。新版启动时清理。
fn is_legacy_artifact_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with(LEGACY_BIN_NAME)
}

/// 路径指向的文件是否带版本号名。
pub fn is_versioned_exe_file(p: &Path) -> bool {
    p.file_name()
        .map(|n| is_versioned_exe_name(&n.to_string_lossy()))
        .unwrap_or(false)
}

/// 已知扫描目录的状态文件:记录启动来源目录,之后直接双击运行版本的
/// `linx-agent.exe`(无 --from)时也能扫描到 target\release 里的新产物。
/// 放在 `~\.linx-agent\` 根目录(旧版在 app\ 子目录,迁移后删除)。
fn scan_state_file() -> PathBuf {
    base_home_dir().join("update-scan.json")
}

/// 记录一个扫描目录(去重;尽力而为,失败静默)。
/// 旧版运行目录不记(新版已把它清空删除,记了也只是死条目)。
pub fn remember_scan_dir(dir: &Path) {
    if dir.starts_with(runtime_dir()) {
        return;
    }
    let mut dirs = remembered_scan_dirs();
    let dir = dir.to_path_buf();
    if dirs.contains(&dir) {
        return;
    }
    dirs.push(dir);
    let _ = std::fs::create_dir_all(base_home_dir());
    if let Ok(s) = serde_json::to_string(&serde_json::json!({ "dirs": dirs })) {
        let _ = std::fs::write(scan_state_file(), s);
    }
}

/// 读取记录的扫描目录。
fn remembered_scan_dirs() -> Vec<PathBuf> {
    std::fs::read_to_string(scan_state_file())
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v.get("dirs")
                .and_then(|d| d.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(PathBuf::from)).collect())
        })
        .unwrap_or_default()
}

/// 更新候选扫描目录:exe 所在目录 + 启动来源目录(--from)+
/// 历史记录的目录 + 配置的 local_dir,全部去重,只保留存在的。
pub fn scan_dirs(config_local_dir: Option<&str>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    let mut push = |d: Option<PathBuf>| {
        if let Some(d) = d {
            if d.is_dir() && !v.contains(&d) {
                v.push(d);
            }
        }
    };
    if let Ok(exe) = current_exe() {
        push(exe.parent().map(|p| p.to_path_buf()));
    }
    if let Some(f) = launch_from() {
        push(f.parent().map(|p| p.to_path_buf()));
    }
    for d in remembered_scan_dirs() {
        push(Some(d));
    }
    push(
        config_local_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
    );
    v
}

/// release 构建以不带版本号的 `linx-agent.exe`(cargo 产物/快捷方式入口)启动时,
/// 自搬迁为**同目录**的带版本号副本常驻:
/// 复制自身为 `linx-agent-0.0.<自身ts>.exe` → spawn 常驻副本(带 --from 记录来源、
/// --restart-wait-ms 等本进程退出释放互斥体)→ 返回 true(调用方应立即退出)。
///
/// 为什么留在启动目录:`~\.linx-agent\` 下不允许出现 exe;带版本号的文件名
/// 让 cargo 永远只写不带版本号的 `linx-agent.exe`,运行中的常驻文件不会被重编译覆盖。
///
/// 只对 release 生效——`tauri dev` 的 debug 进程不搬(会脱离 dev 会话)。
/// 目标副本已存在(postbuild 产物/上次启动生成)→ 尽力覆盖,失败容忍(被锁 =
/// 同版本实例在跑,spawn 后单实例机制会激活已有窗口)。搬迁失败返回 false,
/// 原址继续(入口 exe 自身运行,少一次复制)。
///
/// 自愈:从旧版运行目录(~\.agent-gateway\app\agent.exe)被旧版更新器拉起时
/// (自身不带版本号且不在 target 目录),改以 `--from` 的目录为目标搬迁,搬回
/// 规范位置;拿不到 --from 时返回 false 原地继续。
pub fn relocate_out_of_target() -> bool {
    if cfg!(debug_assertions) {
        return false;
    }
    let Ok(exe) = current_exe() else {
        return false;
    };
    let versioned_self = is_versioned_exe_file(&exe);
    // 已是带版本号的常驻文件,或不在 target 目录也不在旧运行目录:无事可做。
    // 旧运行目录判定放这里:只有「不带版本号 + 不在 target」才可能是旧版拉起的。
    let in_legacy_dir = exe.starts_with(runtime_dir());
    if versioned_self || (!in_target_build_dir() && !in_legacy_dir) {
        return false;
    }
    // 搬迁目标目录:target 产物目录(常态)/ 旧目录场景 = 启动来源所在目录。
    let dest_dir = if in_legacy_dir {
        let from_dir = launch_from()
            .and_then(|f| f.parent().map(|p| p.to_path_buf()))
            .filter(|d| !d.starts_with(runtime_dir()));
        match from_dir {
            Some(d) => d,
            None => return false,
        }
    } else {
        match exe.parent() {
            Some(d) => d.to_path_buf(),
            None => return false,
        }
    };
    let self_ts = current_build_ts();
    let dest = dest_dir.join(format!("{APP_BIN_NAME}-0.0.{self_ts}.exe"));
    if std::fs::copy(&exe, &dest).is_err() {
        // Windows 上运行中的 exe 拒绝写打开:目标已存在且被同 ts 实例占用时
        // copy 失败,但该副本正是已在跑的同一版本——容忍,直接 spawn 它
        // (单实例机制会激活已有窗口)。目标根本不存在才是真失败。
        if !dest.is_file() {
            return false;
        }
    }
    let mut cmd = crate::netinfo::silent_command(&dest.to_string_lossy());
    // 透传原启动参数(去掉内部用的 --restart-wait-ms / --from),保住 serve/-c 等。
    let mut skip_next = false;
    for a in std::env::args().skip(1) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a == "--restart-wait-ms" || a == "--from" {
            skip_next = true;
            continue;
        }
        cmd.arg(&a);
    }
    cmd.arg("--restart-wait-ms").arg("1200");
    cmd.arg("--from").arg(&exe);
    if cmd.spawn().is_err() {
        return false;
    }
    true
}

/// 从 exe 二进制里读编译时间戳(unix 秒)。
///
/// 在文件字节里搜 `agent-build-ts=` 标记,取后面的十进制数字。
/// 找不到(老版本 / 文件损坏)返回 None。
pub fn read_build_stamp(path: &Path) -> Option<u64> {
    let data = std::fs::read(path).ok()?;
    read_build_stamp_from_bytes(&data)
}

/// 从字节序列里解析编译标记(读文件与单测共用)。
fn read_build_stamp_from_bytes(data: &[u8]) -> Option<u64> {
    let marker = b"agent-build-ts=";
    let pos = data.windows(marker.len()).position(|w| w == marker)?;
    let rest = &data[pos + marker.len()..];
    let end = rest
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    std::str::from_utf8(&rest[..end]).ok()?.parse().ok()
}

/// 当前版本的编译时间戳(编译期常量)。
pub fn current_build_ts() -> u64 {
    crate::build_ts()
}

/// 候选新版本。
pub struct Candidate {
    /// 新 exe 的本地路径(带版本号的产物,或下载的临时文件)。
    pub path: PathBuf,
    /// 该 exe 的编译时间戳。
    pub build_ts: u64,
    /// 来源描述("下载 URL" / 本地目录),提示用。
    pub source: String,
}

/// 在多个本地目录里找比当前版本新的 exe,返回编译时间最新的一个。
///
/// 每个目录里候选 `linx-agent*.exe`,排除当前运行的文件与 `.old`/`.tmp` 残留。
pub fn find_local_update(dirs: &[PathBuf]) -> Option<Candidate> {
    let cur = current_exe().ok()?;
    let cur_ts = current_build_ts();
    let mut best: Option<Candidate> = None;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p == cur || !p.is_file() {
                continue;
            }
            let name = match p.file_name() {
                Some(n) => n.to_string_lossy().to_lowercase(),
                None => continue,
            };
            // 只认新名 `linx-agent*.exe`;旧名 `agent-0.0.*.exe` 是改名前产物,
            // 由 cleanup_old_files 按过期/墓碑清理,不作为更新来源(其编译
            // 标记同样是旧包格式,误认会覆盖掉新名版本)。
            if !is_update_candidate_name(&name) {
                continue;
            }
            // 排除改名残留(Windows 换文件时旧 exe 改名成 .old)与下载临时文件。
            if name.contains(".old") || name.ends_with(".tmp") {
                continue;
            }
            let Some(ts) = read_build_stamp(&p) else {
                continue;
            };
            if ts <= cur_ts {
                continue;
            }
            if best.as_ref().map(|b| ts > b.build_ts).unwrap_or(true) {
                best = Some(Candidate {
                    path: p,
                    build_ts: ts,
                    source: dir.to_string_lossy().to_string(),
                });
            }
        }
    }
    best
}

/// 从 URL 下载新版本 exe,**落成规范的带版本号更新包**后返回候选。
///
/// 下载直连(不走上游代理);失败返回 Err。
///
/// 为什么要落盘成 `agent-0.0.<编译时间>.exe` 而不是用临时文件:临时文件名
/// (`.download.tmp`)被 `find_local_update` 排除、被 `cleanup_old_files` 当
/// 墓碑清理——「检查更新」从 URL 下载后若只留临时文件,点「重启更新版本」时
/// 本地扫描不到,只能再从 URL 重新下载一遍;落成规范包后下载一次永久可用,
/// 托盘菜单的「重启更新版本」文案与实际可用性一致。
pub fn download_update(url: &str) -> Result<Candidate, String> {
    let cur_ts = current_build_ts();
    let exe = current_exe().map_err(|e| format!("取自身路径失败: {e}"))?;
    // 临时文件放同目录,保证与目标同盘(改名才是原子操作)。
    let tmp = exe.with_extension("exe.download.tmp");
    let resp = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("下载失败: {e}"))?;
    let bytes = resp.bytes().map_err(|e| format!("下载失败: {e}"))?;
    if bytes.len() < 1024 {
        return Err(format!(
            "下载内容太小({} 字节),不像有效的 exe",
            bytes.len()
        ));
    }
    std::fs::write(&tmp, &bytes).map_err(|e| format!("写临时文件失败: {e}"))?;
    let ts = read_build_stamp(&tmp).ok_or_else(|| {
        let _ = std::fs::remove_file(&tmp);
        "下载的文件里没有编译标记,不是本应用的新版本".to_string()
    })?;
    if ts <= cur_ts {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "线上版本(编译时间 {ts})不比当前版本({cur_ts})新"
        ));
    }
    // 校验通过:改名为规范的带版本号更新包(与 postbuild.mjs 产物同名格式),
    // 之后它就是普通的本地候选——检查/应用都走 find_local_update 一条路。
    // 同名已存在(上次下载过同一个包)直接覆盖。
    let final_path = exe
        .parent()
        .map(|d| d.join(format!("{APP_BIN_NAME}-0.0.{ts}.exe")))
        .unwrap_or_else(|| tmp.clone());
    if final_path != tmp {
        let _ = std::fs::remove_file(&final_path);
        std::fs::rename(&tmp, &final_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("保存更新包失败: {e}")
        })?;
    }
    Ok(Candidate {
        path: final_path,
        build_ts: ts,
        source: url.to_string(),
    })
}

/// 检查更新:先查本地目录,再试配置的 URL,返回比当前新的候选。
///
/// 本地有更新的编译产物时优先用本地(不依赖网络);否则试 URL。
/// `url` 为空/下载失败不影响本地检测。
pub fn check_for_update(url: Option<&str>, dirs: &[PathBuf]) -> Result<Option<Candidate>, String> {
    let mut errors: Vec<String> = Vec::new();
    if let Some(c) = find_local_update(dirs) {
        return Ok(Some(c));
    }
    if let Some(u) = url.map(str::trim).filter(|s| !s.is_empty()) {
        match download_update(u) {
            Ok(c) => return Ok(Some(c)),
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        Ok(None)
    } else {
        Err(errors.join("; "))
    }
}

/// 应用更新:用候选替换正在运行的版本,然后重启。
///
/// 新约定下常驻运行文件就是带版本号的候选(运行版本 = 更新包合一):
/// - **运行版本带版本号**(常态):刷新启动入口 `linx-agent.exe` = 新版本(Windows
///   下被锁则先改名 `.old` 腾路径;保证快捷方式下次启动即新版)→ **直接 spawn
///   候选包**(它就是新的常驻文件)→ 退出。旧常驻文件运行中被锁,留给新进程
///   下次启动按「编译时间更旧」清理。
/// - **运行版本不带版本号**(入口搬迁失败的兜底):走旧的改名/复制流程——
///   旧 exe 改名 `.old` → 候选复制为不带版本号 `linx-agent.exe`(成为新的入口)
///   → 删除候选原文件 → spawn 新入口。
///
/// spawn 都带 `--restart-wait-ms 1500`(等旧进程退出释放端口/互斥体)+ `--from`
/// (候选目录继续作为扫描位置)。成功时进程退出不返回;失败返回 Err(旧 exe 已还原)。
pub fn apply_update_and_restart(
    candidate: &Candidate,
    app: Option<&tauri::AppHandle>,
) -> Result<(), String> {
    let exe = current_exe().map_err(|e| format!("取自身路径失败: {e}"))?;
    if !running_versioned() {
        apply_update_unversioned(exe, candidate, app)
    } else {
        apply_update_versioned(exe, candidate, app)
    }
}

/// 常态:运行版本带版本号。刷新入口 + 直接 spawn 候选包。
fn apply_update_versioned(
    exe: PathBuf,
    candidate: &Candidate,
    app: Option<&tauri::AppHandle>,
) -> Result<(), String> {
    // 入口 linx-agent.exe 在运行文件同目录;刷新失败不阻断更新(仅影响下次
    // 快捷方式启动的版本,常驻已是新版)。
    if let Some(entry) = exe.parent().map(|d| d.join(format!("{APP_BIN_NAME}.exe"))) {
        let _ = refresh_entry_exe(&entry, candidate);
    }
    // 直接 spawn 候选包:它就是新的常驻文件(运行版本 = 更新包合一)。
    // 注意不能 spawn 旧运行文件——那会把旧版本再拉起来。
    spawn_successor(&candidate.path.to_string_lossy(), candidate, app)
}

/// 刷新启动入口 exe 为新版本(尽力而为):
/// - 入口不存在(cargo clean 等删掉了)→ 直接复制重建;
/// - 存在 → 先直接覆盖,被锁(旧版入口实例在跑)则改名 `.old` 腾路径再复制,
///   复制失败把旧入口改回来。
#[cfg(windows)]
fn refresh_entry_exe(entry: &Path, candidate: &Candidate) -> Result<(), String> {
    if !entry.is_file() {
        return std::fs::copy(&candidate.path, entry)
            .map(|_| ())
            .map_err(|e| format!("重建启动入口失败: {e}"));
    }
    if std::fs::copy(&candidate.path, entry).is_ok() {
        return Ok(());
    }
    let old = entry.with_extension(format!("exe.old.{}", candidate.build_ts));
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(entry, &old).is_ok() {
        if std::fs::copy(&candidate.path, entry).is_err() {
            // 复制失败把旧入口改回来,别让入口消失。
            let _ = std::fs::rename(&old, entry);
            return Err("复制新 exe 到启动入口失败(入口保持旧版)".to_string());
        }
    }
    Ok(())
}

/// Unix 版:文件可原子替换,直接写临时文件再 rename。
#[cfg(not(windows))]
fn refresh_entry_exe(entry: &Path, candidate: &Candidate) -> Result<(), String> {
    let tmp = entry.with_extension("exe.new");
    std::fs::copy(&candidate.path, &tmp).map_err(|e| format!("复制新 exe 失败: {e}"))?;
    std::fs::rename(&tmp, entry).map_err(|e| format!("替换启动入口失败: {e}"))?;
    Ok(())
}

/// spawn 新常驻进程(带等待与来源记录),随后隐藏托盘 + 退出。
/// 成功时进程退出不返回;spawn 失败返回 Err。
fn spawn_successor(
    new_exe: &str,
    candidate: &Candidate,
    app: Option<&tauri::AppHandle>,
) -> Result<(), String> {
    let mut cmd = crate::netinfo::silent_command(new_exe);
    cmd.arg("--restart-wait-ms").arg("1500");
    cmd.arg("--from").arg(&candidate.path);
    if let Err(e) = cmd.spawn() {
        return Err(format!("启动新进程失败: {e}"));
    }
    finish_update_exit(app)
}

/// 隐藏托盘图标再退出,避免残留"幽灵图标"(鼠标扫过托盘才消失)。
///
/// 不能只 `run_on_main_thread(hide_tray)` + 立即 `process::exit`:那个调用
/// 只是**投递**消息就返回,真正的隐藏要等主线程事件循环下一轮才执行;
/// process::exit 抢在前面,图标就留下。这里用 channel 阻塞等隐藏跑完
/// (托盘 UI 操作必须回主线程,所以是等它而不是直接调)。
fn finish_update_exit(app: Option<&tauri::AppHandle>) -> Result<(), String> {
    if let Some(h) = app {
        let h2 = h.clone();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let sent = h.run_on_main_thread(move || {
            crate::tray::hide_tray(&h2);
            let _ = tx.send(());
        });
        // 投递成功且等到了隐藏完成(最多 2 秒兜底,主线程卡死时不无限等)。
        if sent.is_ok() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
        }
    }
    // 走 AppHandle::exit:触发 Tauri 的正常退出流程(清理托盘/菜单/窗口资源)。
    // request_exit 是向事件循环投递退出请求,事件循环会先跑完 RunEvent::Exit
    // 回调(tauri 内部 cleanup_before_exit 会清掉托盘图标),再结束进程;
    // 直接 std::process::exit 会跳过这些清理,托盘图标残留到下次鼠标扫过。
    if let Some(h) = app {
        h.exit(0);
        // exit 内部是异步投递,极端情况下事件循环可能不响应;2 秒后强退兜底。
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    std::process::exit(0);
}

/// 兜底:运行版本是不带版本号的 `linx-agent.exe`(入口自搬迁失败等场景)。
/// 保留旧版换文件流程:旧 exe 改名 `.old` → 候选复制为运行版本 → 删除候选
/// 原文件 → spawn 运行版本。失败时旧 exe 已还原。
#[cfg_attr(windows, allow(unused_mut))]
fn apply_update_unversioned(
    exe: PathBuf,
    candidate: &Candidate,
    app: Option<&tauri::AppHandle>,
) -> Result<(), String> {
    #[cfg(windows)]
    let old_path: Option<PathBuf> = {
        // Windows:运行中的 exe 不能覆盖,先改名腾出路径。
        let old = exe.with_extension(format!("exe.old.{}", candidate.build_ts));
        // 上次更新残留的 .old 同名时先删(改过名的旧 exe 不再被锁定)。
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old).map_err(|e| format!("改名旧 exe 失败: {e}"))?;
        if let Err(e) = std::fs::copy(&candidate.path, &exe) {
            // 复制失败要把旧 exe 改回来,别让应用直接没了。
            let _ = std::fs::rename(&old, &exe);
            return Err(format!("复制新 exe 失败: {e}"));
        }
        Some(old)
    };
    #[cfg(not(windows))]
    let old_path: Option<PathBuf> = {
        // Unix:运行中的文件可直接原子替换(写临时文件再 rename)。
        let tmp = exe.with_extension("exe.new");
        std::fs::copy(&candidate.path, &tmp).map_err(|e| format!("复制新 exe 失败: {e}"))?;
        std::fs::rename(&tmp, &exe).map_err(|e| format!("替换 exe 失败: {e}"))?;
        None
    };
    // 删除带版本号的候选文件(下载的临时文件也一并清理):
    // 「只保留文件名没有版本号的」成为正在运行的正式版本。
    let _ = std::fs::remove_file(&candidate.path);
    let spawned = spawn_successor(&exe.to_string_lossy(), candidate, app);
    if spawned.is_err() {
        // 拉起失败:还原旧 exe,报错(应用本体没坏)。
        #[cfg(windows)]
        if let Some(old) = old_path {
            let _ = std::fs::remove_file(&exe);
            let _ = std::fs::rename(&old, &exe);
        }
        #[cfg(not(windows))]
        let _ = old_path;
    }
    spawned
}

/// 清理更新残留(exe 目录 + 记录的扫描目录):
/// - `agent*.old.*` / `*.tmp`(Windows 换文件时的旧版本墓碑、下载临时文件);
/// - 编译时间不大于当前版本的带版本号产物(已被消费/过期的更新包)。
///
/// 编译时间更新的带版本号产物是待安装的更新包,**保留**。
/// 另外清理旧版运行目录 `~\.agent-gateway\app\`(迁移 update-scan.json 后
/// 整目录删除——新版常驻文件在启动目录,那里不再需要)。
/// 正常启动、确认自己是唯一实例后调用。
pub fn cleanup_old_files() {
    cleanup_legacy_app_dir();
    let Ok(exe) = current_exe() else { return };
    let cur_ts = current_build_ts();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = exe.parent() {
        dirs.push(d.to_path_buf());
    }
    if let Some(f) = launch_from() {
        if let Some(d) = f.parent() {
            dirs.push(d.to_path_buf());
        }
    }
    for d in remembered_scan_dirs() {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p == exe || !p.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            // 新名(linx-agent*)与旧名(agent*)都算自家产物:旧名是改名前
            // 遗留,全部按墓碑/过期包清理;新名只在墓碑或已被消费时清理。
            let looks_agent =
                name.starts_with(APP_BIN_NAME) || is_legacy_artifact_name(&name);
            let is_tombstone = looks_agent
                && (name.contains(".old") || name.ends_with(".tmp") || name.contains(".download.tmp"));
            // 已消费 = 带版本号且编译时间不比当前新(旧名产物天然属于此类:
            // 新版总是编译时间更新,旧名包不会误删待安装的新名更新包)。
            let is_consumed = looks_agent
                && is_versioned_exe_name(&name)
                .then(|| read_build_stamp(&p))
                .flatten()
                .map(|ts| ts <= cur_ts)
                .unwrap_or(false);
            // 旧名不带版本号的入口 exe(旧版 cargo 产物/快捷方式目标)也清理:
            // 新版入口叫 linx-agent.exe,旧 agent.exe 不再被任何流程引用。
            let is_legacy_entry = is_legacy_artifact_name(&name)
                && name.ends_with(".exe")
                && !name.contains(".old")
                && !name.ends_with(".tmp");
            if is_tombstone || is_consumed || is_legacy_entry {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// 清理旧版运行目录 `~\.linx-agent\app\`(或迁移前的 `~\.agent-gateway\app\`):
/// update-scan.json 迁到数据根目录后,删掉旧状态文件、
/// 旧常驻 agent.exe 与带版本号产物,最后删除空目录。每次启动尽力而为、
/// 静默失败(文件被旧实例锁定时下下次启动再试)。
fn cleanup_legacy_app_dir() {
    let app_dir = runtime_dir();
    if !app_dir.is_dir() {
        return;
    }
    // 迁移旧状态文件(新版已改放根目录;目标已存在则旧的可直接删)。
    let legacy_state = app_dir.join("update-scan.json");
    let new_state = scan_state_file();
    if legacy_state.is_file() && !new_state.is_file() {
        if let Some(parent) = new_state.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::rename(&legacy_state, &new_state);
    }
    let _ = std::fs::remove_file(&legacy_state);
    // 删旧 exe:常驻 agent.exe(无实例运行时必不锁)+ 带版本号产物 + 墓碑。
    if let Ok(entries) = std::fs::read_dir(&app_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with(LEGACY_BIN_NAME) && name.ends_with(".exe") {
                let _ = std::fs::remove_file(&p);
            } else if name == "update-scan.json" {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    // 目录空了才删;还有别的残留文件时保留目录(下次启动再试)。
    let _ = std::fs::remove_dir(&app_dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 编译标记字符串在二进制常量里存在(BUILD_STAMP 的格式契约)。
    /// 时间戳是 14 位本地时间 yyyymmddhhmmss(单调递增,可直接比较大小);
    /// 10 位 unix 秒是旧版本格式,同样允许(旧 exe 也能被识别和比较)。
    #[test]
    fn build_stamp_format() {
        let stamp = crate::BUILD_STAMP;
        assert!(stamp.starts_with("agent-build-ts="));
        let ts: u64 = stamp["agent-build-ts=".len()..]
            .parse()
            .expect("BUILD_STAMP 时间戳应为十进制数字");
        assert!(ts > 1_600_000_000, "时间戳应是合理的编译时间数字");
    }

    /// 读不存在的文件返回 None(不 panic)。
    #[test]
    fn read_missing_file_is_none() {
        assert!(read_build_stamp(Path::new("Z:/no/such/file.exe")).is_none());
    }

    /// 从字节序列解析标记:正常解析、无标记、空数字各一条。
    #[test]
    fn parse_stamp_from_bytes() {
        let ok = b"prefix agent-build-ts=1733300000 trailing";
        assert_eq!(read_build_stamp_from_bytes(ok), Some(1733300000));
        let tail = b"agent-build-ts=123";
        assert_eq!(read_build_stamp_from_bytes(tail), Some(123));
        assert_eq!(read_build_stamp_from_bytes(b"no marker here"), None);
        assert_eq!(read_build_stamp_from_bytes(b"agent-build-ts="), None);
    }

    /// 带版本号文件名判定:`linx-agent-0.0.<数字>.exe`(旧名 `agent-0.0.*` 也认,
    /// 用于把改名前的过期包按已消费清理)。
    #[test]
    fn versioned_name_detection() {
        assert!(is_versioned_exe_name("linx-agent-0.0.20261204133025.exe"));
        assert!(is_versioned_exe_name("Linx-Agent-0.0.20261204133025.EXE"));
        // 旧名兼容:已消费的旧更新包仍要能识别出来清理。
        assert!(is_versioned_exe_name("agent-0.0.20261204133025.exe"));
        assert!(!is_versioned_exe_name("linx-agent.exe"));
        assert!(!is_versioned_exe_name("agent.exe"));
        assert!(!is_versioned_exe_name("linx-agent-0.0.abc.exe"));
        assert!(!is_versioned_exe_name("linx-agent-0.0.exe"));
        assert!(!is_versioned_exe_name("linx-agent.exe.old.123"));
        assert!(is_versioned_exe_file(Path::new(
            "C:/x/linx-agent-0.0.20261204133025.exe"
        )));
        assert!(!is_versioned_exe_file(Path::new("C:/x/linx-agent.exe")));
        assert!(!is_versioned_exe_file(Path::new("C:/x/agent.exe")));
    }

    /// 更新候选名只认新 bin 名:旧名 agent-0.0.* 不作为更新来源(由
    /// cleanup_old_files 按过期包清理),避免旧包覆盖新名版本。
    #[test]
    fn update_candidate_names() {
        assert!(is_update_candidate_name("linx-agent.exe"));
        assert!(is_update_candidate_name("linx-agent-0.0.20261204133025.exe"));
        assert!(is_update_candidate_name("Linx-Agent-0.0.20261204133025.EXE"));
        assert!(!is_update_candidate_name("agent.exe"));
        assert!(!is_update_candidate_name("agent-0.0.20261204133025.exe"));
        assert!(!is_update_candidate_name("notepad.exe"));
    }

    /// 旧名产物识别:旧入口/旧更新包/墓碑都归入改名遗留,启动时清理。
    #[test]
    fn legacy_artifact_names() {
        assert!(is_legacy_artifact_name("agent.exe"));
        assert!(is_legacy_artifact_name("agent-0.0.20261204133025.exe"));
        assert!(is_legacy_artifact_name("agent.exe.old.123"));
        assert!(is_legacy_artifact_name("agent.exe.download.tmp"));
        assert!(!is_legacy_artifact_name("linx-agent.exe"));
        assert!(!is_legacy_artifact_name("lint.exe"));
    }

    /// 新约定:常驻运行文件 = 带版本号副本;入口 linx-agent.exe 永不被 spawn
    /// 锁定(relocate 的目标名必须带版本号,cargo 才能重写 linx-agent.exe)。
    /// 这里验证搬迁目标名的推导逻辑(纯函数部分)。
    #[test]
    fn relocate_dest_name_is_versioned() {
        let ts = 20_261_207_000_000_u64;
        let dest = PathBuf::from(format!("{APP_BIN_NAME}-0.0.{ts}.exe"));
        assert!(is_versioned_exe_file(&dest));
        assert!(!is_versioned_exe_file(Path::new("linx-agent.exe")));
        assert!(!is_versioned_exe_file(Path::new("agent.exe")));
    }
}
