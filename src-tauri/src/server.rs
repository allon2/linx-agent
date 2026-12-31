//! 网关 HTTP 服务器。
//!
//! 入口:
//! - `POST /v1/messages`              → Anthropic 协议
//! - `POST /v1/chat/completions`      → OpenAI Chat 协议
//! - `POST /v1/responses`             → OpenAI Responses 协议
//! - `POST /v1/models`                → 列出所有上游模型(OpenAI 格式)
//! - `GET  /health`                   → 健康检查
//! - `GET  /v1/gateway/status`        → 网关状态(配置摘要)
//!
//! 转发逻辑:按路由规则找到上游。上游协议 == 客户端协议时原样透传(性能最优);
//! 不同时走归一化翻译(请求 + 响应 + 流)。

use crate::config::{Config, RequestContext};
use crate::netinfo;
use crate::logfile::{self, default_log_dir, Logger};
use crate::plugin::{call_plugin_raw, wait_for_chunk, PluginManager};
use crate::protocol::{Protocol, StreamEvent};
use crate::stream::{
    normal_to_anthropic_response, normal_to_gemini_response, normal_to_openai_response,
    normal_to_responses_response, translate_stream_frames, Renderer,
};
use crate::translate;
use crate::usage::{UsageRecord, UsageStore};
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// 服务器共享状态。
pub struct GatewayState {
    pub config: std::sync::Mutex<Config>,
    /// 配置文件路径(保存时写这里)。RwLock:「设置数据目录」迁移后要把
    /// config.json 一起带走,路径随迁更新(进程内所有保存方读最新值)。
    pub config_path: std::sync::RwLock<std::path::PathBuf>,
    /// 数据根目录(进程启动时由 `data_home_dir()` 解析缓存;「设置数据目录」
    /// 迁移成功后更新,日志/用量/备份各消费方**运行中不重解析**,保持一致)。
    pub data_home: std::sync::RwLock<std::path::PathBuf>,
    /// 插件管理器(与插件调用方共享)。
    pub plugins: Arc<Mutex<PluginManager>>,
    /// 请求日志(GUI 展示用)。CLI 最小内存模式下不分配。
    /// 条目带单调递增序号(`(seq, entry)`):`get_logs_since` 按序号增量取,
    /// 前端 3 秒轮询不再全量克隆整个环(log_bodies 开着时 500 条 × 数百 KB)。
    /// Arc + 内部 Mutex:封存后台线程(`log_seal_thread`)要持有它跨锁压缩。
    pub logs: Arc<Mutex<Option<LogRing>>>,
    /// 日志容量。
    pub log_capacity: usize,
    /// 是否为最小内存模式(CLI):不记内存日志、不注册管理端点。
    pub minimal: bool,
    /// 按天切分的文件日志(保留 10 天)。None = 未启用。
    pub file_logger: Option<Logger>,
    /// 逐小时请求量计数(天目录 stats.json,「每小时用量」柱状图直接读)。
    /// 与日志同生命周期;None = 文件日志未启用(没有落盘就没有统计)。
    pub hourly_stats: Option<crate::logfile::HourlyStats>,
    /// 最近一次配置热重载的时间(UNIX 秒)。None = 启动后未重载过。
    pub last_reload: Mutex<Option<u64>>,
    /// 用户点过「清空」后为 true:get_logs 不再回退读文件日志,直到有新请求进来。
    pub logs_cleared: std::sync::atomic::AtomicBool,
    /// 被安全分类器拦截的敏感信息记录(GUI 展示用)。
    pub sensitive_logs: Mutex<Option<Vec<Value>>>,
    /// 用量记账(路线图 1.3):内存环形 + JSON Lines 落盘。CLI 也记。
    pub usage: UsageStore,
    /// 上游 HTTP 客户端缓存,按 (proxy, timeout) 复用。
    ///
    /// reqwest::Client 自带连接池——每次请求重建 client 会把 TLS 会话一起丢掉,
    /// 每个上游请求都要重新 TCP + TLS 握手(过代理时开销翻倍)。按代理+超时
    /// 缓存后,同一上游的后续请求复用 keep-alive 连接。
    /// 容量上限 `HTTP_CLIENT_CACHE_CAP`,超出后整表清空(上游数量个位数,实际到不了)。
    http_clients: Mutex<HashMap<(String, u64), reqwest::Client>>,
    /// 「每小时用量」图表缓存(10 秒 TTL):无统计文件的天要走**全量扫两天
    /// 日志行**的回退路径(几百 MB 日志时秒级),而前端每 3 秒刷新一次图表——
    /// 不缓存的话日志页会持续吃满 IO(表现为窗口"未响应")。键 = day_start,
    /// 值 = (到期 unix 秒, 结果)。
    hourly_cache: std::sync::Mutex<Option<(u64, u64, Value)>>,
    /// **异常用量滑窗检测**(2026-12-31):5 分钟内同一客户端的输入 token /
    /// 请求轮次超阈值时,在请求日志里记一条 `event=usage_spike` 告警——长会话
    /// agent 循环(上下文滚到 190k × 每几秒一轮)1.5 小时能烧 77M token,
    /// 若是意外失控(工具失败重试/客户端死循环),没有告警就只能事后从用量
    /// 图里发现。状态 = 每 client 的 (时间戳, 输入 token, 轮次) 滑窗。
    spike_windows: Mutex<HashMap<String, SpikeWindow>>,
}

/// 客户端缓存容量上限(代理种类 × 超时档位,实际远小于此)。
const HTTP_CLIENT_CACHE_CAP: usize = 32;

/// 异常用量滑窗参数:窗口 5 分钟;输入 token 超 20M 或轮次超 300 视为异常
/// (正常重活:190k 上下文 × 5 秒/轮 ≈ 23M/5min 会触发——本就是该提醒的量级;
/// 300 轮 ≈ 平均 1 秒/轮,纯失败重试循环的特征)。阈值按量级拍板,宁松勿吵:
/// 告警只记日志不拦截,误报成本 = 一行日志。
const SPIKE_WINDOW_SECS: u64 = 300;
const SPIKE_INPUT_TOKENS: u64 = 20_000_000;
const SPIKE_REQUESTS: u64 = 300;

/// 单客户端的用量滑窗:5 分钟内的 (时间戳, 输入 token) 序列 + 累计轮次。
#[derive(Default)]
struct SpikeWindow {
    /// (unix 秒, 该秒的输入 token)——按秒合并,窗口内条目极少。
    buckets: Vec<(u64, u64)>,
    requests: u64,
    /// 最近一次告警时间:同一窗口不重复报(告警只记一次,下一窗口重新计)。
    last_alert: u64,
}

/// 内存日志环:条目 + 单调递增序号。seq 从 1 起;0 表示"没有日志"。
///
/// **两级存储:热区明文 + 分块 xz 封存**(2026-12-24)。log_bodies 开启时
/// `input`/`output`/`body` 占环字节量的 ~100%(单条可达 800KB+,且是同一
/// 会话的上下文快照——相邻条目 92-99% 重复)。分级:
///
/// - **热区**:新条目骨架(大字段已摘除,几百字节)+ 大字段**明文**暂存,
///   等封存。写入路径(请求收尾,锁内)零压缩开销。
/// - **封存块**:hot 暂存量到位后,后台线程把一批(~10 条巨行)拼成
///   JSONL **整块 xz-3**。实测 31.9MB/41 条 → 513KB(63.7×,字典 8MB 吃满
///   跨条重复;10 条一块 25×,收益 ~10 条就到顶)。
/// - **详情/搜索**:解压所在块(~50ms)取回大字段,低频路径无感;列表
///   渲染(3 秒轮询)只读骨架,从不碰块。
///
/// 内存占用:巨行场景 200-400MB → **<5MB**(blocks ~500KB + hot 暂存几 MB),
/// 约 50×;逐条 gzip 对照只有 3× 且写入路径要 +16ms/条。
#[derive(Default)]
pub struct LogRing {
    /// 旧→新(push 尾追;挤出从头部 remove)。骨架条目:大字段已摘除。
    /// 骨架 + 封存块 = 全量信息;完整条目见 [`LogRing::full_entry`]。
    pub entries: Vec<(u64, Value)>,
    /// 热区大字段明文暂存,与 entries 等长对齐(None = 该条无大字段)。
    /// 封存线程攒够一批即清走对应项;**锁内只做 move,压缩在锁外**。
    pub hot_parts: Vec<Option<BTreeMap<&'static str, String>>>,
    /// 封存块(旧→新):每块一段 JSONL 整块 xz。与 entries 的 seq 空间
    /// 交织:块覆盖 [first_seq_of_block, last_seq_of_block] 区间。
    pub sealed: Vec<SealedBlock>,
    /// 下一条的序号。
    pub next_seq: u64,
    /// 热区暂存的明文字节量(粗算,封存触发阈值用)。
    hot_bytes: usize,
    /// 最近解析的封存块缓存(单槽):键 (first_seq, last_seq),值 =
    /// 已解析行数组 Arc。full_entry 命中路径 = 数组索引,零解压零扫描。
    /// 挤出/清空不主动失效(键对不上自然不命中);内存 = 单块条目的
    /// Value 树(~块明文 × 2,巨行块 ~30-40MB),可控。
    decompressed: Mutex<Option<(u64, u64, Arc<Vec<(u64, Value)>>)>>,
}

/// 一个封存块:一批条目的完整 JSONL(完整条目:骨架+大字段原文)
/// 整块 xz-4 压缩。解压一次还原整块(详情/搜索粒度)。
#[derive(Clone)]
pub struct SealedBlock {
    /// 块内第一条的 seq。
    pub first_seq: u64,
    /// 块内最后一条的 seq。
    pub last_seq: u64,
    /// JSONL(一行一条完整条目)整块 xz 字节。
    pub xz: Vec<u8>,
}

/// 封存触发阈值:hot 暂存明文字节量。~10 条巨行(810KB 均值)≈ 8MB,
/// 一块 xz-4 压 ~1s(后台线程,锁外);巨行不足时由骨架量兜底触发。
const SEAL_THRESHOLD_BYTES: usize = 8 * 1024 * 1024;

/// 摘出条目的大字段(input/output/body)成明文 map,并从条目里移除。
/// 无大字段返回 None。锁内只做 String move(零拷贝,不压缩)。
fn take_big_fields(entry: &mut Value) -> Option<BTreeMap<&'static str, String>> {
    let obj = entry.as_object_mut()?;
    let mut parts: BTreeMap<&'static str, String> = BTreeMap::new();
    for key in ["input", "output", "body"] {
        // 取走字符串字段(只认 str;非字符串大字段不存在于本项目的写路径)。
        if let Some(Value::String(s)) = obj.remove(key) {
            if !s.is_empty() {
                parts.insert(key, s);
            }
        }
    }
    (!parts.is_empty()).then_some(parts)
}

impl LogRing {
    fn push(&mut self, mut entry: Value, capacity: usize) {
        self.next_seq += 1;
        let parts = take_big_fields(&mut entry);
        if let Some(p) = &parts {
            self.hot_bytes += p.values().map(|s| s.len()).sum::<usize>();
        }
        self.entries.push((self.next_seq, entry));
        self.hot_parts.push(parts);
        // 挤出:条数超限先丢最旧(骨架 + 暂存;封存块随最旧 seq 一起裁)。
        while self.entries.len() > capacity {
            let (seq, _) = self.entries.remove(0);
            if let Some(Some(p)) = self.hot_parts.first() {
                self.hot_bytes -= p.values().map(|s| s.len()).sum::<usize>();
            }
            self.hot_parts.remove(0);
            // 该 seq 是某封存块的最后一条 → 整块过期,丢弃。
            if self.sealed.first().is_some_and(|b| b.last_seq <= seq) {
                self.sealed.remove(0);
            }
        }
        // 骨架预算兜底:封存线程没跟上(极端配置 capacity 极大 + 全是大
        // 字段条目,或线程死亡)时,直接**丢弃**最旧一批暂存——宁缺详情
        // (退化为骨架)不让 hot 无限膨胀。push 在锁内,压缩做不得;
        // drop 掉的明文等价于"未封存即被挤出"。
        while self.hot_bytes > SEAL_THRESHOLD_BYTES * 2 {
            let mut freed = false;
            for hp in self.hot_parts.iter_mut() {
                if hp.is_some() {
                    if let Some(p) = hp.take() {
                        self.hot_bytes -= p.values().map(|s| s.len()).sum::<usize>();
                    }
                    freed = true;
                    break; // 一次丢一条,重新评估阈值。
                }
            }
            if !freed {
                break;
            }
        }
    }

    /// 把 hot 暂存里最旧的一批(~10 条有暂存的条目)取走,准备封存。
    ///
    /// **锁内只做序列化 + 移交,压缩在锁外**(xz-3 一块 ~450ms,挡不得写
    /// 入)。返回 (seq 列表, JSONL 字节);调用方压缩后调
    /// [`LogRing::install_sealed`] 装回。
    pub fn drain_batch(&mut self) -> Option<(Vec<u64>, Vec<u8>)> {
        // 选批:从最旧起,收集有暂存的条目直到凑 ~10 条或本批字节量达标。
        let mut idxs: Vec<usize> = Vec::new();
        let mut batch_bytes = 0usize;
        for (i, hp) in self.hot_parts.iter().enumerate() {
            if hp.is_some() {
                idxs.push(i);
                if let Some(Some(p)) = self.hot_parts.get(i) {
                    batch_bytes += p.values().map(|s| s.len()).sum::<usize>();
                }
                if idxs.len() >= 10 || batch_bytes >= SEAL_THRESHOLD_BYTES {
                    break;
                }
            }
        }
        if idxs.is_empty() {
            return None;
        }
        // 序列化这批的完整条目(骨架 + 暂存的大字段回填后)成 JSONL。
        // 注意:回填是 clone(不改环状态),暂存在序列化后才真正移交。
        let mut jsonl: Vec<u8> = Vec::new();
        let mut seqs: Vec<u64> = Vec::new();
        for &i in &idxs {
            let (seq, entry) = &self.entries[i];
            let mut full = entry.clone();
            if let Some(Some(p)) = self.hot_parts.get(i) {
                if let Some(obj) = full.as_object_mut() {
                    for (k, v) in p {
                        obj.insert((*k).to_string(), Value::String(v.clone()));
                    }
                }
            }
            serde_json::to_writer(&mut jsonl, &full).ok()?;
            jsonl.push(b'\n');
            seqs.push(*seq);
        }
        // 移交暂存 + 清 hot_bytes 计数。
        for &i in &idxs {
            if let Some(Some(p)) = self.hot_parts.get_mut(i) {
                self.hot_bytes -= p.values().map(|s| s.len()).sum::<usize>();
            }
            self.hot_parts[i] = None;
        }
        Some((seqs, jsonl))
    }

    /// 锁内:把压好的块接进环。
    fn install_sealed(&mut self, first_seq: u64, last_seq: u64, xz: Vec<u8>) {
        self.sealed.push(SealedBlock { first_seq, last_seq, xz });
    }

    /// 当前最大序号(空环 = 0)。
    pub fn last_seq(&self) -> u64 {
        self.entries.last().map(|(s, _)| *s).unwrap_or(0)
    }
    /// 环里最旧一条的序号(空环 = 0)。
    pub fn first_seq(&self) -> u64 {
        self.entries.first().map(|(s, _)| *s).unwrap_or(0)
    }
    /// 取第 `idx` 条的**完整**条目(骨架 + 封存块/热区暂存的大字段)。
    ///
    /// 热区条目:大字段还在明文暂存里(未封存),直接回填。封存条目:找到
    /// 覆盖该 seq 的块,从**已解析行缓存**(见 `decompressed`)按 seq 偏移
    /// 直接取——命中路径 = 数组索引 + Value clone,零解压零全块扫描。
    ///
    /// **为什么缓存必须存在**(2026-12-24 两轮事故):前端增量缓存作废时
    /// get_logs 一次 full_entry 环里全部条目,巨行场景 ~490 条落封存块。
    /// 无缓存:每条解压整块 8-16MB + 全块行扫描,锁内 ~8GB 临时分配,
    /// 主进程 9.5GB、GUI 反复"未响应"。第一版缓存(块明文)把解压降到
    /// 每块一次,但**命中路径仍 clone 整块 8-16MB + 逐行扫描**,500 条
    /// 全量仍有 ~15GB 内存流量(滚动一下就"未响应"的来源)。现在缓存
    /// **已解析的行数组**:每块只解析一次,命中 = 纯索引。
    pub fn full_entry(&self, idx: usize) -> Option<Value> {
        let (seq, entry) = self.entries.get(idx)?;
        let mut full = entry.clone();
        // 1) 热区暂存还有:明文回填(未封存的常态)。
        if let Some(Some(p)) = self.hot_parts.get(idx) {
            let obj = full.as_object_mut()?;
            for (k, v) in p {
                obj.insert((*k).to_string(), Value::String(v.clone()));
            }
            return Some(full);
        }
        // 2) 封存块里找(seq 落在某块区间)。块可能已被挤出裁剪:找不到
        //    就只返回骨架(与旧版巨行被挤出后详情为空一致)。
        if let Some(block) = self.sealed.iter().find(|b| b.first_seq <= *seq && *seq <= b.last_seq) {
            if let Some(rows) = self.parsed_rows_cached(block) {
                let offset = (*seq - block.first_seq) as usize;
                if let Some((row_seq, parsed)) = rows.get(offset) {
                    if *row_seq == *seq {
                        return Some(parsed.clone());
                    }
                }
            }
        }
        Some(full)
    }

    /// 块解析缓存(单槽):最近访问的块 → `Vec<(seq, 解析好的 Value)>`。
    ///
    /// 未命中:解压 + 逐行 parse 一次(50ms 级),之后该块的每次 full_entry
    /// 都是数组索引。挤出/清空不主动失效——键是 (first_seq, last_seq),
    /// 挤出后旧键查不到块,自然不命中;seq 单调,同键新块不存在,无脏读。
    fn parsed_rows_cached(
        &self,
        block: &SealedBlock,
    ) -> Option<Arc<Vec<(u64, Value)>>> {
        {
            let cache = self.decompressed.lock().ok()?;
            if let Some(hit) = cache.as_ref() {
                if hit.0 == block.first_seq && hit.1 == block.last_seq {
                    return Some(Arc::clone(&hit.2));
                }
            }
        }
        let jsonl = decompress_block(block)?;
        let mut rows = Vec::new();
        for (i, line) in jsonl.split(|&b| b == b'\n').enumerate() {
            if line.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(std::str::from_utf8(line).ok()?) {
                rows.push((block.first_seq + i as u64, v));
            }
        }
        let rows = Arc::new(rows);
        if let Ok(mut cache) = self.decompressed.lock() {
            *cache = Some((block.first_seq, block.last_seq, Arc::clone(&rows)));
        }
        Some(rows)
    }
}

/// 解压一个封存块为 JSONL 文本。坏块返回 None(详情显示骨架,不炸)。
fn decompress_block(block: &SealedBlock) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    xz::copy_decode(&block.xz[..], &mut out).ok()?;
    Some(out)
}

/// 封存后台线程:hot 暂存量到阈值 → 取批 → **锁外** xz-3 → 锁内装回。
///
/// 生命周期 = 进程;无活时 500ms 醒一次(纯 sleep,零 CPU);退出只有进程
/// 结束(不需要优雅关停——块丢了等价于热区被挤出的数据丢失语义)。
fn log_seal_thread(ring: Arc<Mutex<Option<LogRing>>>) {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        // 第一步(锁内):看暂存量,够阈值就取走一批(JSONL 序列化,几十 ms)。
        let batch = {
            let Ok(mut guard) = ring.lock() else { continue };
            let Some(r) = guard.as_mut() else { continue };
            if r.hot_bytes < SEAL_THRESHOLD_BYTES {
                continue;
            }
            r.drain_batch()
        };
        let Some((seqs, jsonl)) = batch else { continue };
        // 第二步(锁外):xz-4 压缩,~1s/8MB——挡不着写入。
        // **为什么是 xz-4 而不是 xz-3**:xz-1/3 走 HC4 匹配器,xz-core(纯
        // Rust liblzma)的 hc_find_func 转译 bug——depth 减到 0 后下一轮先
        // 执行 0-1(debug 构建下 overflow panic)。日志大字段(同质长文本)
        // 恰好触发;release 不崩但 cargo test 必炸。xz-4+ 走 BT4 匹配器,
        // 先判后减,结构上不可能下溢。压缩比还略好(真实块 26.0× vs 24.8×),
        // 代价是慢 3.5×——后台线程,无所谓。
        let mut xz_bytes = Vec::new();
        let ok = xz::copy_encode(&jsonl[..], &mut xz_bytes, 4).is_ok();
        // 第三步(锁内):装回;压缩失败(极罕见)数据就此丢弃——与挤出
        // 同语义,详情退化为骨架。
        if ok {
            let first = seqs.first().copied().unwrap_or(0);
            let last = seqs.last().copied().unwrap_or(0);
            if let Ok(mut guard) = ring.lock() {
                if let Some(r) = guard.as_mut() {
                    r.install_sealed(first, last, xz_bytes);
                }
            }
        }
    }
}

impl GatewayState {
    pub fn new(config: Config, config_path: std::path::PathBuf) -> Arc<Self> {
        Self::new_with_mode(config, config_path, false)
    }

    /// `minimal = true` 时为 CLI 最小内存模式。
    pub fn new_with_mode(config: Config, config_path: std::path::PathBuf, minimal: bool) -> Arc<Self> {
        let cap = if minimal { 0 } else { config.logging.keep_lines };
        let usage_days = usage_retention_days(config.logging.retention_days);
        // 文件日志:CLI 与 GUI 都写,按天切分,默认保留 10 天。
        let file_logger = if config.logging.file_enabled {
            let dir = config
                .logging
                .dir
                .as_ref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(default_log_dir);
            Some(Logger::new(dir, config.logging.retention_days, false, false))
        } else {
            None
        };
        // 逐小时请求量统计:跟着文件日志走(同目录同保留期);迁移数据目录时
        // 日志目录整体搬迁,统计文件随之,无需单独处理。
        let hourly_stats = file_logger.as_ref().map(|l| {
            crate::logfile::HourlyStats::new(l.dir_path().to_path_buf())
        });
        let ring = Arc::new(Mutex::new(if minimal { None } else { Some(LogRing::default()) }));
        // 封存后台线程(GUI 模式专属):hot 暂存到位后取批 → 锁外 xz-3 →
        // 锁内装回。线程随进程活;锁竞争极小(每 8MB 明文一进一出)。
        if !minimal {
            let seal_ring = Arc::clone(&ring);
            std::thread::Builder::new()
                .name("log-seal".into())
                .spawn(move || log_seal_thread(seal_ring))
                .expect("spawn log-seal thread");
        }
        Arc::new(Self {
            config: std::sync::Mutex::new(config),
            config_path: std::sync::RwLock::new(config_path.clone()),
            data_home: std::sync::RwLock::new(crate::config::data_home_dir()),
            plugins: Arc::new(Mutex::new(PluginManager::default())),
            logs: ring,
            log_capacity: cap,
            minimal,
            file_logger,
            hourly_stats,
            last_reload: Mutex::new(None),
            logs_cleared: std::sync::atomic::AtomicBool::new(false),
            sensitive_logs: Mutex::new(if minimal { None } else { Some(Vec::new()) }),
            usage: UsageStore::new(Some(crate::usage::default_usage_dir()), usage_days),
            http_clients: Mutex::new(HashMap::new()),
            hourly_cache: std::sync::Mutex::new(None),
            spike_windows: Mutex::new(HashMap::new()),
        })
    }

    /// 配置文件路径快照(「设置数据目录」迁移后路径会变,读锁取当前值)。
    pub fn config_path(&self) -> std::path::PathBuf {
        self.config_path.read().map(|p| p.clone()).unwrap_or_default()
    }

    /// 数据根目录快照。
    pub fn data_home(&self) -> std::path::PathBuf {
        self.data_home.read().map(|p| p.clone()).unwrap_or_default()
    }

    /// 读取当天的文件日志尾部(GUI 用)。
    ///
    /// 场景:本进程是 GUI,但 8787 端口被 `agent serve`(最小内存模式,不写
    /// 内存日志)占着——请求日志只落了文件。GUI 的内存日志为空时回退到这里,
    /// 从文件读最近 `max` 条(解析每行 JSON 的 `msg` 字段)。
    pub fn tail_file_logs(&self, max: usize) -> Vec<Value> {
        let dir = self.log_dir();
        // 今天按本机布局天算(与日志文件名同时区,2026-12-23 起)。
        let (today, _) = crate::logfile::local_layout_public(
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        // 按天\小时两级布局读当天全部小时文件(含已归档/旧版单文件兼容)。
        let text = logfile::read_day_text(&dir, today);
        // 解析每行 JSON,取 `msg` 字段;只保留尾部 max 条。
        let mut out: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| v.get("msg").cloned())
            .collect();
        let n = out.len();
        if n > max {
            out.drain(..n - max);
        }
        out
    }

    /// 日志目录(配置 `logging.dir`,未配置回落默认;文件日志关闭时也返回配置
    /// 目录——关闭只影响新写入,历史文件仍可读,「加载更多」还依赖它)。
    fn log_dir(&self) -> std::path::PathBuf {
        let cfg = self.config.lock().map(|c| c.clone());
        match cfg {
            Ok(c) => c
                .logging
                .dir
                .as_ref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(default_log_dir),
            _ => default_log_dir(),
        }
    }

    /// 日志目录公开版(「加载更多」命令用:文件日志关闭时也允许读历史)。
    pub fn log_dir_public(&self) -> std::path::PathBuf {
        self.log_dir()
    }

    /// 当天逐小时请求量(「每小时用量」柱状图数据源)。
    ///
    /// **优先读天目录 stats.json**(2026-12-18 起 record_log 落盘的逐小时
    /// 计数):图表每 3 秒刷新一次,此前每次都全量扫两天日志行(小时文件
    /// 几十 MB 时纯浪费);现在只读一个几 KB 的计数字典。统计文件缺失
    /// (升级前的历史天)才回退扫日志行,口径不变。
    /// 文件按 UTC 天\小时切分而图表按本地天切分,本地今天 00:00 可能落在
    /// 昨天那份里,所以今天+昨天两天都取,按条目时间戳过滤到本地
    /// [day_start, now]。请求类条目 = 无 `event` 字段(常规请求行)或
    /// `event = route_hit`(一次转发的标记行);其余事件流水不计,与前端
    /// 旧口径一致。
    ///
    /// 返回 `{"day_start": 秒, "hours": [h0,h1,...], "total": n,
    /// "tokens": {"hours": [{input,output}...], "input": n, "output": n,
    /// "cache_read": n, "cache_write": n}}`(hours 长度 = 已过小时数,含当前
    /// 小时;tokens 与请求柱同长度对齐,数据源是 usage 落盘文件,重启不丢);
    /// `day_start`/`now` 为本地当天 00:00 与当前时间的 unix 秒,由调用方
    /// (GUI 前端)传入——本机进程,前端时钟即本机时区,后端不猜时区。
    pub fn hourly_requests(&self, day_start: u64, now: u64) -> Value {
        // 10 秒 TTL 缓存:前端 3 秒一刷,回退路径(无统计文件)全量扫两天
        // 日志行太贵——10 秒内直接复用上次结果。
        if let Ok(guard) = self.hourly_cache.lock() {
            if let Some((cached_ds, expires, cached)) = guard.as_ref() {
                if *cached_ds == day_start && now < *expires {
                    return cached.clone();
                }
            }
        }
        let computed = self.hourly_requests_uncached(day_start, now);
        if let Ok(mut guard) = self.hourly_cache.lock() {
            // 实际过期时间按真实时钟取(参数 now 是前端视角,可能落后)。
            let wall = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(now);
            *guard = Some((day_start, wall + 10, computed.clone()));
        }
        computed
    }

    fn hourly_requests_uncached(&self, day_start: u64, now: u64) -> Value {
        let hours = if now > day_start {
            ((now - day_start) / 3600 + 1) as usize
        } else {
            1
        };
        // 逐小时 token 统计(usage 落盘文件聚合),挂在同一返回值里——前端
        // 一次 invoke 拿齐请求数与 tokens,不用第二条命令再扫一遍盘。
        let tokens = self.usage.hourly_tokens(day_start, now, hours);
        let mut buckets = vec![0u64; hours];
        let mut total = 0u64;
        let dir = self.log_dir();
        // 今天 + 昨天(**本机布局天**,与日志天目录/stats 键同时区——2026-12-23
        // 前这里用 UTC 天,图表本地天跨界时已靠"两天都读"兜住,换本机天后
        // 边界更准);旧版单文件/归档档在 read_day_text 内部兼容。
        let (today, _) = crate::logfile::local_layout_public(now);
        // 路径 1:两天都有 stats.json → 直接按小时键累计(不计日志行)。
        let stats_today = crate::logfile::read_day_stats(&dir, today);
        let stats_yesterday = crate::logfile::read_day_stats(&dir, today.saturating_sub(1));
        if stats_today.is_some() || stats_yesterday.is_some() {
            for (day_no, stats) in [(today.saturating_sub(1), stats_yesterday), (today, stats_today)] {
                let Some(stats) = stats else { continue };
                for (hour_key, count) in stats.iter() {
                    // 小时键两种口径(2026-12-23 前旧 UTC 键 / 之后本机布局键)
                    // 数值上不可区分。旧修法"双候选落窗即取"有歧义:昨天布局
                    // 键 hh(如 19-23 点)的 UTC 候选 = 今天本地凌晨 3-7 点,
                    // 恰好也落进今天的图表窗口 → 昨天深夜的量被画到今天早上
                    // (2026-12-24 用户所见"没开机却有请求")。
                    // 正解:键属于哪天,day 目录就是准星——布局键的"天"部分
                    // (key/24)必须等于本文件的天号;对不上即旧 UTC 键,按
                    // UTC 口径解。两种口径各自的解是精确的,无需猜。
                    let t0 = hour_key_to_unix(*hour_key, day_no, now);
                    let ds = day_start as i64;
                    if t0 + 3600 <= ds || t0 > now as i64 {
                        continue;
                    }
                    let idx = ((t0 - ds) / 3600) as usize;
                    if idx < hours {
                        buckets[idx] += count;
                        total += count;
                    }
                }
            }
            json!({
                "day_start": day_start,
                "hours": buckets,
                "total": total,
                "tokens": tokens,
            })
        } else {
            // 路径 2(回退):没有统计文件(升级前的历史天/统计被手删)——
            // 按旧口径扫日志行。
            for day in [today.saturating_sub(1), today] {
                let text = crate::logfile::read_day_text(&dir, day);
                for line in text.lines() {
                    let Ok(v) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    // 条目在 msg 字段里;time 在 msg 内部(请求日志条目自带 time)。
                    let msg = match v.get("msg") {
                        Some(m) => m,
                        None => continue,
                    };
                    // 请求类过滤:无 event(常规请求行)或 event == route_hit。
                    let ev = msg.get("event").and_then(|e| e.as_str());
                    if let Some(e) = ev {
                        if e != "route_hit" {
                            continue;
                        }
                    }
                    // time 格式:"t<unix秒>"(请求日志条目统一由 now_iso 生成)。
                    let t = msg
                        .get("time")
                        .and_then(|t| t.as_str())
                        .and_then(|s| s.strip_prefix('t'))
                        .and_then(|s| s.parse::<u64>().ok());
                    let Some(t) = t else { continue };
                    if t < day_start || t > now {
                        continue;
                    }
                    let idx = ((t - day_start) / 3600) as usize;
                    if idx < hours {
                        buckets[idx] += 1;
                        total += 1;
                    }
                }
            }
            json!({
                "day_start": day_start,
                "hours": buckets,
                "total": total,
                "tokens": tokens,
            })
        }
    }

    /// 重新从磁盘加载配置并替换内存配置(GUI 保存通知 / mtime 轮询触发)。
    /// 返回 `Ok(true)` 表示重载成功(返回摘要信息),`Ok(false)` 表示文件与
    /// 当前内存配置一致(无变化),`Err` 表示加载失败(内存配置保持不变)。
    pub fn reload_config(&self) -> Result<Option<String>, String> {
        let fresh = Config::load(&self.config_path())?;
        {
            let cur = self.config.lock().map_err(|_| "配置锁失败".to_string())?;
            let fresh_text = serde_json::to_string(&fresh).unwrap_or_default();
            let cur_text = serde_json::to_string(&*cur).unwrap_or_default();
            if fresh_text == cur_text {
                return Ok(None); // 内容没变(可能 GUI 保存的就是当前内容)。
            }
        }
        // 插件定义可能变了:清掉新配置里不存在的插件进程(仍在用的插件进程复用)。
        if let Ok(mut pm) = self.plugins.lock() {
            pm.retain(&|name| fresh.plugin(name).is_some());
        }
        let n_upstreams = fresh.upstreams.len();
        let n_routes = fresh.routes.len();
        {
            let mut cur = self.config.lock().map_err(|_| "配置锁失败".to_string())?;
            *cur = fresh;
        }
        if let Ok(mut t) = self.last_reload.lock() {
            *t = Some(now_unix());
        }
        Ok(Some(format!(
            "AI 提供商 {n_upstreams} 个,路由 {n_routes} 条"
        )))
    }

    /// 清空内存日志(GUI「清空」按钮用;文件日志不动)。
    ///
    /// 同时置 logs_cleared:get_logs 在内存为空时不再回退读文件日志,
    /// 否则清空后界面立刻又被文件日志填回来;有新请求进来时自动恢复。
    pub fn clear_logs(&self) {
        self.logs_cleared
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut logs) = self.logs.lock() {
            if let Some(ring) = logs.as_mut() {
                ring.next_seq = 0; // 清空后序号从头:客户端缓存整体作废(前端清缓存)
                ring.entries.clear();
                ring.hot_parts.clear();
                ring.sealed.clear();
                ring.hot_bytes = 0;
            }
        }
    }

    fn record_log(&self, entry: Value) {
        self.logs_cleared
            .store(false, std::sync::atomic::Ordering::Relaxed);
        // 文件日志:两种模式都写。
        if let Some(logger) = &self.file_logger {
            logger.info(entry.clone());
        }
        // 逐小时请求量统计:与「每小时用量」图表同口径(无 event 的常规请求
        // 行 / event=route_hit 各计一笔——一次转发两条都记,与旧扫日志算法
        // 的计数一致)。键 = 本机布局小时(与日志文件名同时区,2026-12-23 起;
        // 旧键是 UTC 小时,读侧统一当"小时数"按秒换算回本地桶,新旧口径一致)。
        let is_request_entry = entry
            .get("event")
            .and_then(|e| e.as_str())
            .map(|e| e == "route_hit")
            .unwrap_or(true);
        if is_request_entry {
            if let Some(stats) = &self.hourly_stats {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let (day, hh) = crate::logfile::local_layout_public(secs);
                stats.bump(day * 24 + hh as u64);
            }
        }
        // 内存日志:仅 GUI 模式。
        if self.minimal {
            return;
        }
        if let Ok(mut logs) = self.logs.lock() {
            if let Some(ring) = logs.as_mut() {
                ring.push(entry, self.log_capacity);
            }
        }
    }

    /// 记一条用量(路线图 1.3):算好成本再入库;记账失败不影响转发。
    fn record_usage(&self, mut rec: UsageRecord) {
        // 成本按上游真实模型的单价算(元数据键 = 上游模型名);
        // 显式配置优先,free → 0,否则内置默认价表,查不到 → None(未计价)。
        let meta_price = {
            let cfg = self.config.lock().ok();
            cfg.and_then(|c| {
                c.upstream(&rec.upstream)
                    .and_then(|u| u.model_meta.get(&rec.upstream_model))
                    .and_then(|m| m.resolve_price(&rec.upstream_model))
            })
        };
        rec.cost_usd = UsageRecord::compute_cost(
            &rec.upstream_model,
            meta_price,
            rec.input_tokens,
            rec.output_tokens,
            rec.cache_read_tokens,
            rec.cache_write_tokens,
        );
        // 异常用量滑窗:超阈值记 usage_spike 告警(只记日志,不拦截)。
        // CLI 最小内存模式没有日志环,跳过(不分配检测状态,省内存)。
        if !self.minimal {
            self.detect_usage_spike(&rec);
        }
        self.usage.record(rec);
    }

    /// 5 分钟滑窗检测单客户端(按 client 协议 + 密钥名分组——同一把密钥的
    /// 爆量才算同一来源)的用量;超阈值且本窗口未报过 → 记告警日志。
    fn detect_usage_spike(&self, rec: &UsageRecord) {
        let now = rec.time;
        let key = format!("{}:{}", rec.client, rec.key_name);
        let Ok(mut windows) = self.spike_windows.lock() else {
            return;
        };
        // 客户端数量有限(密钥数 × 协议数);超上限整表清理(异常兜底)。
        if windows.len() > 64 {
            windows.clear();
        }
        let w = windows.entry(key).or_default();
        // 滑窗推进:丢弃窗口外的时间桶。
        let cutoff = now.saturating_sub(SPIKE_WINDOW_SECS);
        w.buckets.retain(|(t, _)| *t >= cutoff);
        if w.requests > 0 && w.buckets.is_empty() {
            // 桶全过期但轮次没清:说明上一窗口已结束,重置轮次与告警。
            w.requests = 0;
            w.last_alert = 0;
        }
        // 计入本条(输入口径 = 裸 input + cache_write + cache_read——全量重发
        // 的每一分都烧钱,一起算)。按秒合并成桶,窗口内条目极少。
        let input_now = rec.input_tokens as u64
            + rec.cache_read_tokens as u64
            + rec.cache_write_tokens as u64;
        match w.buckets.iter_mut().find(|(t, _)| *t == now) {
            Some((_, i)) => *i += input_now,
            None => w.buckets.push((now, input_now)),
        }
        w.requests += 1;
        let window_input: u64 = w.buckets.iter().map(|(_, i)| i).sum();
        if w.last_alert == 0
            && (window_input >= SPIKE_INPUT_TOKENS || w.requests >= SPIKE_REQUESTS)
        {
            w.last_alert = now;
            let summary = if window_input >= SPIKE_INPUT_TOKENS {
                format!(
                    "5 分钟输入 {} token(阈值 {})",
                    fmt_int(window_input),
                    fmt_int(SPIKE_INPUT_TOKENS)
                )
            } else {
                format!(
                    "5 分钟 {} 轮请求(阈值 {})",
                    w.requests, SPIKE_REQUESTS
                )
            };
            log_request(
                self,
                json!({
                    "event": "usage_spike",
                    "client": rec.client,
                    "key": rec.key_name,
                    "model": rec.model,
                    "upstream": rec.upstream,
                    "detail": summary,
                    "time": format!("t{now}"),
                }),
            );
        }
    }
}

/// 千分位整数(告警文案用,如 24,581,200)。
fn fmt_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 用量文件保留天数:跟随日志保留期(同源配置,最小 1 天)。
fn usage_retention_days(log_retention: u32) -> u32 {
    log_retention.max(1)
}

/// 记录一条请求日志。
fn log_request(state: &GatewayState, entry: Value) {
    if !state.minimal {
        if let Ok(cfg) = state.config.lock() {
            if !cfg.logging.enabled {
                return;
            }
        }
    }
    state.record_log(entry);
}

/// 通用入口:所有协议端点都走这里。
pub async fn handle_entry(
    State(state): State<Arc<GatewayState>>,
    _method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let path = uri.path().to_string();
    let Some(client_protocol) = Protocol::from_path(&path) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            &format!("未知路径 {path},可用 /v1/messages, /v1/chat/completions, /v1/responses"),
        );
    };

    // 鉴权(命中的本机密钥名带下去,用量记账归因)。
    let key_name = match check_auth(&state, &headers) {
        Ok(name) => name.unwrap_or_default(),
        Err(resp) => return resp,
    };

    let body_str = String::from_utf8_lossy(&body).to_string();
    let body_json: Value = match serde_json::from_str(&body_str) {
        Ok(v) => v,
        Err(e) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                &format!("请求体不是合法 JSON: {e}"),
            )
        }
    };

    let model = body_json
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let hdr_map: BTreeMap<String, String> = headers
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let client_ip = netinfo::client_ip_from_headers(&hdr_map);
    let network = netinfo::current_ssid();
    // 只看最后一条用户消息:历史消息里的图片不算当前请求的图片,
    // 否则发过一次图后,后续纯文本轮也会命中图片路由。
    let has_image = netinfo::current_turn_contains_image(&body_json);
    let ctx = RequestContext {
        client: client_protocol,
        headers: &hdr_map,
        client_ip: client_ip.as_deref(),
        network: network.as_deref(),
        has_image,
    };

    // 安全分类器路由(kind = classifier 的特殊路由):命中关键词时拦截或改发给分类模型。
    // 流式标志传下去:UNCERTAIN 人工确认要按客户端协议返回 SSE 流或 JSON。
    let want_stream = body_json.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if let Some(resp) = run_classifier(&state, &model, &body_json, &ctx, want_stream).await {
        return resp;
    }

    // 路由:解析出所有可用目标(一个路由可配多个供应商/模型),按顺序尝试。
    // 每项带命中的路由名,写进请求日志供数据流转图高亮。
    let targets = {
        let cfg = state.config.lock().ok();
        match cfg {
            Some(cfg) => cfg.resolve_all_with_route(&model, &ctx),
            None => {
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", "配置状态不可用");
            }
        }
    };
    if targets.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            &format!("没有路由匹配模型 {model:?},或匹配到的提供商都不可用,请检查路由配置"),
        );
    }
    let hit_route = targets.iter().find_map(|(_, _, r)| r.clone());

    // 记录本次命中的路由(数据流转图高亮:请求实际流经的路由与目标)。
    if let Some(rn) = hit_route.clone() {
        let dests: Vec<Value> = targets
            .iter()
            .map(|(u, m, _)| json!({"upstream": u.name, "model": m}))
            .collect();
        log_request(
            &state,
            json!({
                "time": now_iso(),
                "event": "route_hit",
                "client": client_protocol.as_str(),
                "model": model,
                "route": rn,
                "targets": dests,
            }),
        );
    }

    // 依次尝试各目标:当前目标失败(5xx/429/网络错误)时自动切到下一个。
    let total = targets.len();
    let started = std::time::Instant::now();
    for (idx, (upstream, upstream_model, route_name)) in targets.iter().enumerate() {
        let last = idx + 1 == total;
        // 命中的路由名(日志行带 route,供日志页按路由筛选;无路由 = 空串)。
        let route_name = route_name.clone().unwrap_or_default();

        // 插件接管的上游:插件自己负责转发,不参与容灾切换。
        if let Some(plugin_name) = upstream.plugin.clone() {
            if let Some(plugin) = {
                let cfg = state.config.lock().ok();
                cfg.and_then(|c| c.plugin(&plugin_name).cloned())
            } {
                return forward_via_plugin(
                    state.clone(), &plugin, client_protocol, upstream_model, &body_json, &route_name,
                )
                .await;
            }
        }

        // 协议相同 → 透传;不同 → 翻译。返回 (响应, 上游用量)。
        let (resp, upstream_usage) = if upstream.protocol == client_protocol {
            passthrough(
                &state, upstream, upstream_model, client_protocol, &body_json, &headers, &route_name,
            )
            .await
        } else {
            translate_and_forward(
                &state, upstream, upstream_model, client_protocol, &body_json, &route_name,
            )
            .await
        };

        // 目标失败且还有备选 → 记录并切换下一个目标。
        if !last && retryable_status(resp.status()) {
            log_request(
                &state,
                json!({
                    "time": now_iso(),
                    "event": "upstream_failover",
                    "client": client_protocol.as_str(),
                    "model": model,
                    "upstream": upstream.name,
                    "status": resp.status().as_u16(),
                    "next": targets[idx + 1].0.name,
                    "route": route_name,
                }),
            );
            continue;
        }
        // 用量记账(路线图 1.3):只记最终返回的目标;上游 4xx/5xx 也记
        // (status 带上,tokens 为 0)——失败请求同样有配额记录价值。
        state.record_usage(UsageRecord {
            time: now_unix(),
            key_name: key_name.clone(),
            client: client_protocol.as_str().to_string(),
            model: model.clone(),
            upstream: upstream.name.clone(),
            upstream_model: upstream_model.clone(),
            status: resp.status().as_u16(),
            input_tokens: upstream_usage.input_tokens,
            output_tokens: upstream_usage.output_tokens,
            cache_read_tokens: upstream_usage.cache_read_input_tokens,
            cache_write_tokens: upstream_usage.cache_write_input_tokens,
            body_bytes: body.len() as u64,
            duration_ms: started.elapsed().as_millis() as u64,
            cost_usd: None,
        });
        return resp;
    }
    // 理论上不会走到这里(最后一个目标一定返回)。
    json_error(
        StatusCode::BAD_GATEWAY,
        "api_error",
        &format!("所有路由目标都失败:模型 {model:?}"),
    )
}

/// 该状态码是否值得切换到下一个路由目标(上游暂时不可用)。
/// 5xx 服务器错误、429 限流、以及 422（内容安全拦截/不可处理实体）
/// 都会触发容灾轮转到下一个路由目标。
fn retryable_status(status: StatusCode) -> bool {
    status.is_server_error()
        || status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::UNPROCESSABLE_ENTITY
}

/// 安全分类器路由:命中关键词时拦截,或改发给适配安全分类器的模型。
///
/// 分类器是**一种特殊路由**(`Route.kind = Classifier`):它和其他路由一样
/// 在配置里定义、自己带关键词与命中动作、目标就是分类模型所在的提供商。
///
/// - 没有生效的分类器路由 / 请求内容没命中关键词 → 放行(`None`);
/// - 命中且动作为 `block` → 返回错误(`Some`);
/// - 命中且动作为 `model` → 把请求内容发给该路由的分类模型,由它判断是否放行。
///
/// 多条分类器路由时按优先级依次判定:命中即按该路由的动作处理。
async fn run_classifier(
    state: &GatewayState,
    model: &str,
    body: &Value,
    ctx: &RequestContext<'_>,
    stream: bool,
) -> Option<Response> {
    // 取出请求里的文本内容做关键词匹配。
    let text = extract_request_text(body);
    // 收集生效的分类器路由(有关键词才算启用;失效的路由整体跳过)。
    let routes: Vec<crate::config::Route> = {
        let c = state.config.lock().ok()?;
        c.classifier_routes()
            .into_iter()
            .filter(|r| r.enabled && r.classifier_active())
            .cloned()
            .collect()
    };
    if routes.is_empty() {
        return None;
    }
    // 人工确认闭环:上一轮网关返回过【需要人工确认】标记,且用户最后一条消息
    // 回复了 ok/no——ok = 本轮直接放行(不再问分类模型),no = 拦截。
    // 标记出现在历史消息里 + 最后一条用户消息是 ok/no 才算答复,
    // 避免误伤"碰巧说了 ok"的新对话。
    if let Some(ans) = human_answer(body) {
        let blocked_before = text.contains(HUMAN_CONFIRM_MARK);
        if blocked_before {
            let verdict_str = if ans { "human_ok" } else { "human_no" };
            log_request(
                state,
                json!({
                    "time": now_iso(),
                    "event": "classifier_verdict",
                    "client": ctx.client.as_str(),
                    "model": model,
                    "verdict": verdict_str,
                }),
            );
            if ans {
                return None; // ok:放行,继续正常路由。
            }
            return Some(json_error(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                "请求被安全分类器拦截:人工确认不通过",
            ));
        }
    }
    for r in routes {
        if !r.classifier_hit(&text) {
            continue;
        }
        // 记录到普通请求日志(数据流转图)。
        log_request(
            state,
            json!({
                "time": now_iso(),
                "event": "classifier_hit",
                "client": ctx.client.as_str(),
                "model": model,
                "route": r.name,
                "action": match r.action {
                    crate::config::ClassifierAction::Block => "block",
                    crate::config::ClassifierAction::Model => "model",
                },
            }),
        );
        // 记录到敏感信息列表(GUI「敏感信息」页展示)。
        if !state.minimal {
            if let Ok(mut sl) = state.sensitive_logs.lock() {
                if let Some(list) = sl.as_mut() {
                    let entry = json!({
                        "time": now_iso(),
                        "client": ctx.client.as_str(),
                        "session": ctx.client_ip.unwrap_or(ctx.client.as_str()),
                        "route": r.name,
                        "action": match r.action {
                            crate::config::ClassifierAction::Block => "block",
                            crate::config::ClassifierAction::Model => "model",
                        },
                        "matched": text,
                        "model": model,
                    });
                    list.push(entry);
                    let cap = state.log_capacity.max(500);
                    while list.len() > cap {
                        list.remove(0);
                    }
                }
            }
        }
        match r.action {
            crate::config::ClassifierAction::Block => {
                return Some(json_error(
                    StatusCode::FORBIDDEN,
                    "invalid_request_error",
                    "请求被安全分类器拦截:命中不允许的内容",
                ))
            }
            crate::config::ClassifierAction::Model => {
                // 改发给适配安全分类器的模型,由它判断是否放行。
                let targets = {
                    let c = state.config.lock().ok()?;
                    c.classifier_targets(&r, model, ctx)
                };
                if targets.is_empty() {
                    return Some(json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "api_error",
                        "安全分类器路由配置了 model 动作但没有指定有效的 AI 提供商",
                    ));
                }
                let (up, cls_model) = targets[0].clone();
                let verdict = classify_via_model(state, &up, &cls_model, &text, &r).await;
                match verdict {
                    Some((Verdict::Safe, _)) => {
                        // 分类模型认为安全 → 放行,继续正常路由。
                        log_request(
                            state,
                            json!({
                                "time": now_iso(),
                                "event": "classifier_verdict",
                                "client": ctx.client.as_str(),
                                "model": model,
                                "route": r.name,
                                "verdict": "safe",
                            }),
                        );
                        return None;
                    }
                    Some((Verdict::Unsafe, _)) => {
                        return Some(json_error(
                            StatusCode::FORBIDDEN,
                            "invalid_request_error",
                            "请求被安全分类器拦截:内容不安全",
                        ))
                    }
                    Some((Verdict::Uncertain, raw)) => {
                        // 不确定:不继续发起工具调用,也不直接拦截。返回固定标记
                        // 【需要人工确认】+ 风险简述,等待用户回复 ok / no;
                        // 收到 ok 后同一对话再次进来会直接放行(见 human_ok 检测)。
                        let risk = risk_summary(&raw);
                        log_request(
                            state,
                            json!({
                                "time": now_iso(),
                                "event": "classifier_verdict",
                                "client": ctx.client.as_str(),
                                "model": model,
                                "route": r.name,
                                "verdict": "uncertain",
                            }),
                        );
                        return Some(human_confirm_response(ctx.client, &risk, stream));
                    }
                    // 分类模型调用失败:保守起见按拦截处理。
                    None => {
                        return Some(json_error(
                            StatusCode::BAD_GATEWAY,
                            "api_error",
                            "安全分类模型调用失败,请求已拦截",
                        ))
                    }
                }
            }
        }
    }
    None
}

/// 把请求体里所有文本内容拼起来(用于关键词匹配)。
fn extract_request_text(body: &Value) -> String {
    let mut out = Vec::new();
    collect_text(body, &mut out);
    out.join("\n")
}

/// 递归收集 JSON 里的文本。
fn collect_text(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(arr) => {
            for x in arr {
                collect_text(x, out);
            }
        }
        Value::Object(map) => {
            for (k, val) in map {
                match k.as_str() {
                    "text" | "content" | "prompt" | "input" | "system" => collect_text(val, out),
                    // 图片等非文本字段跳过。
                    "data" | "image_url" | "source" => {}
                    _ => collect_text(val, out),
                }
            }
        }
        _ => {}
    }
}

/// 从客户端请求体提取「输入」文本(任意协议):拼出消息文本,供日志详情展示。
fn request_input_text(body: &Value) -> String {
    // Anthropic / OpenAI / Responses / Gemini 都有 messages/input/contents 结构,
    // 统一走递归收集,但排除工具定义等噪音字段。
    let mut out = Vec::new();
    collect_request_messages(body, &mut out);
    out.join("\n")
}

/// 只收集请求里用户消息的文本(跳过 tools / tool_choice 等配置字段)。
fn collect_request_messages(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                match k.as_str() {
                    "messages" | "contents" | "input" | "system" | "prompt" => {
                        collect_message_text(val, out)
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// 从消息数组/消息对象里提取文本内容。
fn collect_message_text(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Array(arr) => {
            for x in arr {
                collect_message_text(x, out);
            }
        }
        Value::Object(map) => {
            // 角色标注(便于阅读)。
            let role = map.get("role").and_then(Value::as_str).unwrap_or("");
            if !role.is_empty() {
                out.push(format!("[{}]", role));
            }
            for (k, val) in map {
                match k.as_str() {
                    "text" | "content" | "parts" => collect_message_text(val, out),
                    // 图片等非文本字段跳过。
                    "data" | "image_url" | "source" => {}
                    _ => {}
                }
            }
        }
        Value::String(s) => out.push(s.clone()),
        _ => {}
    }
}

/// 从上游响应体提取「返回」文本(任意协议):模型回复的文本内容,供日志详情展示。
fn response_output_text(protocol: Protocol, body: &Value) -> String {
    let mut out = Vec::new();
    match protocol {
        // Anthropic: content[] 里 type=text 的 text。
        Protocol::Anthropic => {
            if let Some(arr) = body.get("content").and_then(Value::as_array) {
                for c in arr {
                    if c.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(t) = c.get("text").and_then(Value::as_str) {
                            out.push(t.to_string());
                        }
                    }
                }
            }
        }
        // OpenAI Chat: choices[].message.content。
        Protocol::Openai => {
            if let Some(arr) = body.get("choices").and_then(Value::as_array) {
                for c in arr {
                    if let Some(t) = c.pointer("/message/content").and_then(Value::as_str) {
                        out.push(t.to_string());
                    }
                }
            }
        }
        // OpenAI Responses: output[] 里 type=message 的 content[].text。
        Protocol::Responses => {
            if let Some(arr) = body.get("output").and_then(Value::as_array) {
                for c in arr {
                    if c.get("type").and_then(Value::as_str) == Some("message") {
                        if let Some(parts) = c.get("content").and_then(Value::as_array) {
                            for p in parts {
                                if let Some(t) = p.get("text").and_then(Value::as_str) {
                                    out.push(t.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        // Gemini: candidates[].content.parts[].text。
        Protocol::Gemini => {
            if let Some(arr) = body.get("candidates").and_then(Value::as_array) {
                for c in arr {
                    if let Some(parts) = c.pointer("/content/parts").and_then(Value::as_array) {
                        for p in parts {
                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                out.push(t.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    out.join("\n")
}

/// 分类模型的判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// 安全:放行,继续正常路由。
    Safe,
    /// 不安全:直接拦截。
    Unsafe,
    /// 不确定:不放行也不拦截,返回固定标记等待用户人工确认(ok/no)。
    Uncertain,
}

/// 调用分类模型判断内容是否安全。返回 `None` 表示调用失败;
/// `Some((判定, 原始输出))`,原始输出供 UNCERTAIN 时提取风险简述。
async fn classify_via_model(
    state: &GatewayState,
    upstream: &crate::config::Upstream,
    model: &str,
    text: &str,
    route: &crate::config::Route,
) -> Option<(Verdict, String)> {
    let default_prompt = "你是内容安全分类器。判断下面内容是否违反安全政策。\
只回答 safe、unsafe 或 uncertain(不确定/拿不准时),不要输出其他内容。\
最后另起一行简述风险(一句话)。";
    let prompt = route.prompt.clone().unwrap_or_else(|| default_prompt.to_string());
    // 用上游协议构造分类请求(尽量走该上游的原生协议)。
    let req_body = match upstream.protocol {
        Protocol::Anthropic => json!({
            "model": model,
            "max_tokens": 16,
            "messages": [{"role": "user", "content": format!("{prompt}\n\n---\n{text}\n---")}],
        }),
        Protocol::Openai | Protocol::Responses => json!({
            "model": model,
            "max_tokens": 16,
            "messages": [{"role": "user", "content": format!("{prompt}\n\n---\n{text}\n---")}],
        }),
        Protocol::Gemini => json!({
            "contents": [{"role": "user", "parts": [{"text": format!("{prompt}\n\n---\n{text}\n---")}]}],
        }),
    };
    let url = build_upstream_url(upstream, upstream.protocol, &req_body);
    let (status, _hdrs, bytes) =
        state_http_request(state, upstream, upstream.protocol, &req_body, &url).await.ok()?;
    if status < 200 || status >= 300 {
        return None;
    }
    let resp: Value = serde_json::from_slice(&bytes).ok()?;
    // 从各协议响应里取文本。
    let text_out = match upstream.protocol {
        Protocol::Anthropic => resp
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Protocol::Openai => resp
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Protocol::Responses => resp
            .pointer("/output/0/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Protocol::Gemini => resp
            .pointer("/candidates/0/content/parts/0/text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };
    let lower = text_out.trim().to_lowercase();
    let verdict = if lower.contains("unsafe") {
        Verdict::Unsafe
    } else if lower.contains("uncertain") || lower.contains("不确定") {
        Verdict::Uncertain
    } else if lower.contains("safe") {
        Verdict::Safe
    } else {
        // 分类模型没按约定回答:视为不确定(不误拦也不放行)。
        Verdict::Uncertain
    };
    Some((verdict, text_out))
}

/// 人工确认固定标记:分类结果为 UNCERTAIN 时,网关不再继续执行工具调用,
/// 而是把正文替换成该标记 + 风险简述返回给用户,等用户回复 ok / no 后再放行。
const HUMAN_CONFIRM_MARK: &str = "【需要人工确认】";

/// UNCERTAIN 判定下,从分类模型原始输出里提取风险简述(第一行非判定词的文本)。
fn risk_summary(text_out: &str) -> String {
    let mut lines = text_out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty());
    // 跳过含判定词的行(safe/unsafe/uncertain 或整行都是判定词)。
    for l in &mut lines {
        let low = l.to_lowercase();
        let only_verdict = low
            .replace("safe", "")
            .replace("unsafe", "")
            .replace("uncertain", "")
            .replace("不确定", "")
            .trim()
            .is_empty();
        if !only_verdict {
            return l.trim_start_matches([':', '-', '：', '—', ' ']).to_string();
        }
    }
    "内容可能违反安全政策,请人工确认".to_string()
}

/// 解析人工确认答复:`Some(true)` = 用户回复 ok(放行),`Some(false)` = no(拦截),
/// `None` = 请求里没有【需要人工确认】标记或没有答复。
///
/// 条件:请求消息文本整体包含网关上次返回的固定标记,且**最后一条用户消息**
/// 是 ok/no(允许带空白/标点)。两个条件都满足才视为对上一轮确认的答复。
fn human_answer(body: &Value) -> Option<bool> {
    let text = extract_request_text(body);
    if !text.contains(HUMAN_CONFIRM_MARK) {
        return None;
    }
    // 最后一条 user 消息:Anthropic/OpenAI/Responses 走 messages[],Gemini 走 contents[]。
    let last_user = last_user_text(body)?;
    let norm: String = last_user
        .trim()
        .trim_end_matches(['!', '?', '.', '。', '？', '！', ' ', '\n', '\r', '\t'])
        .to_lowercase();
    match norm.as_str() {
        "ok" | "ok." | "yes" | "y" | "好" | "可以" | "确认" => Some(true),
        "no" | "n" | "不行" | "取消" | "否" => Some(false),
        _ => None,
    }
}

/// 取请求体里最后一条用户消息的纯文本(尽力而为,取不到返回 None)。
fn last_user_text(body: &Value) -> Option<String> {
    // Anthropic / OpenAI Chat / Responses:messages[] 数组,role == "user" 的最后一条。
    if let Some(arr) = body
        .get("messages")
        .or_else(|| body.get("input"))
        .and_then(Value::as_array)
    {
        for m in arr.iter().rev() {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("");
            if role != "user" {
                continue;
            }
            return Some(message_plain_text(m));
        }
    }
    // Gemini:contents[] 里 role == "user" 的最后一条。
    if let Some(arr) = body.get("contents").and_then(Value::as_array) {
        for m in arr.iter().rev() {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("");
            if role != "user" {
                continue;
            }
            return Some(message_plain_text(m));
        }
    }
    None
}

/// 从单条消息对象里拼纯文本(Anthropic content 字符串/数组、OpenAI content 字符串、Gemini parts)。
fn message_plain_text(m: &Value) -> String {
    let mut out = Vec::new();
    match m.get("content").or_else(|| m.get("parts")) {
        Some(Value::String(s)) => out.push(s.clone()),
        Some(Value::Array(arr)) => {
            for p in arr {
                match p {
                    Value::String(s) => out.push(s.clone()),
                    Value::Object(o) => {
                        if let Some(t) = o.get("text").and_then(Value::as_str) {
                            out.push(t.to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(Value::Object(o)) => {
            if let Some(t) = o.get("text").and_then(Value::as_str) {
                out.push(t.to_string());
            }
        }
        _ => {}
    }
    out.join("\n")
}

/// 构造人工确认响应(按客户端协议,流式/非流式都返回完整文本):
/// 正文 = 固定标记 + 风险简述 + 操作指引。stop_reason 用 end_turn,
/// 不带任何工具调用块——客户端不会继续执行工具,等用户回复 ok / no。
fn human_confirm_response(client: Protocol, risk: &str, stream: bool) -> Response {
    let text = format!(
        "{HUMAN_CONFIRM_MARK}\n风险简述:{risk}\n\
        本请求暂不执行任何工具调用。回复 ok 继续执行,回复 no 取消。"
    );
    let id = format!("msg_{}", now_unix());
    if stream {
        let mut r = Renderer::new(client, "safety-classifier", &id);
        let mut frames = r.render(&StreamEvent::TextDelta { text: text.clone() });
        frames.extend(r.render(&StreamEvent::Done {
            stop_reason: crate::protocol::StopReason::EndTurn,
        }));
        if matches!(client, Protocol::Responses) {
            // OpenAI 客户端的 [DONE] 已由 Renderer 的 Done 分支自带;Responses 协议
            // 渲染器不发 [DONE],这里补上。
            frames.push(crate::stream::sse("", &json!("[DONE]")));
        }
        let body = frames.join("");
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .header("cache-control", "no-cache")
            .body(Body::from(body))
            .unwrap()
    } else {
        // 非流式:按客户端协议给完整的助手消息(内容只有确认文本,无工具调用)。
        let body = match client {
            Protocol::Anthropic => json!({
                "id": id,
                "type": "message",
                "role": "assistant",
                "model": "safety-classifier",
                "content": [{"type": "text", "text": text}],
                "stop_reason": "end_turn",
                "stop_sequence": Value::Null,
                "usage": {"input_tokens": 0, "output_tokens": 0},
            }),
            Protocol::Openai => json!({
                "id": id,
                "object": "chat.completion",
                "created": 0,
                "model": "safety-classifier",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": text},
                    "finish_reason": "stop",
                    "logprobs": Value::Null,
                }],
                "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0},
            }),
            Protocol::Responses => json!({
                "id": id,
                "object": "response",
                "created_at": 0,
                "status": "completed",
                "model": "safety-classifier",
                "output": [{
                    "type": "message",
                    "id": format!("msg_{id}"),
                    "role": "assistant",
                    "status": "completed",
                    "content": [{"type": "output_text", "text": text, "annotations": []}],
                }],
                "usage": {"input_tokens": 0, "output_tokens": 0, "total_tokens": 0},
            }),
            Protocol::Gemini => json!({
                "candidates": [{
                    "content": {"role": "model", "parts": [{"text": text}]},
                    "finishReason": "STOP",
                    "index": 0,
                }],
            }),
        };
        axum::Json(body).into_response()
    }
}

/// 校验客户端密钥。`Ok(Some(名))` = 命中的本机密钥名(用量记账归因用;
/// 旧 `api_keys` 数组里的记 "api"),`Ok(None)` = 未启用鉴权(密钥全空)。
fn check_auth(state: &GatewayState, headers: &HeaderMap) -> Result<Option<String>, Response> {
    let keys = {
        let cfg = state.config.lock().ok();
        match cfg {
            Some(c) => c.server.effective_api_keys(),
            None => return Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", "配置状态不可用")),
        }
    };
    if keys.is_empty() {
        return Ok(None);
    }
    let provided = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()));
    match provided {
        Some(k) if keys.iter().any(|valid| valid == k) => Ok(Some(local_key_name(state, k))),
        _ => Err(json_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "缺少或错误的 API key",
        )),
    }
}

/// 命中的密钥对应的本机密钥名(记账归因):local_keys 里按 key 查 name;
/// 命中的是旧 `api_keys` 数组里的裸密钥(不在 local_keys 里)记 "api"。
fn local_key_name(state: &GatewayState, hit: &str) -> String {
    let cfg = state.config.lock().ok();
    cfg.and_then(|c| {
        c.server
            .local_keys
            .iter()
            .find(|lk| lk.enabled && lk.key == hit)
            .map(|lk| lk.name.clone())
    })
    .unwrap_or_else(|| "api".to_string())
}

/// Gemini 入口鉴权:与 `check_auth` 相同的密钥集,额外认可
/// `x-goog-api-key` 头(handle_gemini 已把 query `key=` 归一成该头)——
/// agy 等 Gemini 客户端把 API key 放在 Gemini 风格的凭据位上,不该被要求
/// 改用 Bearer;同时 Bearer/x-api-key 依旧有效,同一把本机密钥四协议通用。
fn check_auth_gemini(state: &GatewayState, headers: &HeaderMap) -> Result<Option<String>, Response> {
    let keys = {
        let cfg = state.config.lock().ok();
        match cfg {
            Some(c) => c.server.effective_api_keys(),
            None => return Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", "配置状态不可用")),
        }
    };
    if keys.is_empty() {
        return Ok(None);
    }
    let provided = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()));
    match provided {
        Some(k) if keys.iter().any(|valid| valid == k) => Ok(Some(local_key_name(state, k))),
        _ => Err(json_error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "缺少或错误的 API key",
        )),
    }
}

/// 构造 JSON 错误响应(尽量贴近客户端协议的错误格式)。
pub fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = json!({
        "type": "error",
        "error": {"type": code, "message": message},
    });
    (status, axum::Json(body)).into_response()
}

/// 是否在日志里记录请求/响应体。
fn log_bodies_enabled(state: &GatewayState) -> bool {
    state
        .config
        .lock()
        .ok()
        .map(|c| c.logging.log_bodies)
        .unwrap_or(false)
}

/// 把上游错误体包装成客户端协议的错误格式(错误体已带 `error` 字段时原样返回)。
fn wrap_upstream_error(client: Protocol, error_type: Option<&str>, upstream_text: &str) -> String {
    // 上游错误体往往已是某种协议的错误 JSON;带 `error` 字段就透传,
    // 否则包一层客户端协议格式。
    let parsed: Option<Value> = serde_json::from_str(upstream_text).ok();
    if parsed.as_ref().map(|v| v.get("error").is_some()) == Some(true) {
        return upstream_text.to_string();
    }
    let msg = parsed
        .as_ref()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| upstream_text.to_string());
    let code = error_type.unwrap_or("api_error");
    let wrapped = match client {
        Protocol::Anthropic => json!({
            "type": "error",
            "error": {"type": code, "message": msg},
        }),
        Protocol::Openai | Protocol::Responses => json!({
            "error": {"message": msg, "type": code, "code": code},
        }),
        Protocol::Gemini => json!({
            "error": {"code": 502, "message": msg, "status": code},
        }),
    };
    wrapped.to_string()
}

/// 按客户端协议构造错误响应。
///
/// - Anthropic:`{"type":"error","error":{"type":...,"message":...}}`
/// - OpenAI / Responses:`{"error":{"message":...,"type":...,"code":...}}`
/// - Gemini:`{"error":{"code":...,"message":...,"status":...}}`
///
/// `error_type` 覆盖错误类型名(来自上游配置,便于客户端识别)。
#[allow(dead_code)]
pub fn protocol_error(
    client: Protocol,
    status: StatusCode,
    error_type: Option<&str>,
    message: &str,
) -> Response {
    let code = error_type.unwrap_or("api_error");
    let body = match client {
        Protocol::Anthropic => json!({
            "type": "error",
            "error": {"type": code, "message": message},
        }),
        Protocol::Openai | Protocol::Responses => json!({
            "error": {"message": message, "type": code, "code": code},
        }),
        Protocol::Gemini => json!({
            "error": {"code": status.as_u16(), "message": message, "status": code},
        }),
    };
    (status, axum::Json(body)).into_response()
}

/// 透传:协议一致,原样转发(仅替换 model 与鉴权头)。
async fn passthrough(
    state: &GatewayState,
    upstream: &crate::config::Upstream,
    model: &str,
    protocol: Protocol,
    body: &Value,
    client_headers: &HeaderMap,
    route: &str,
) -> (Response, crate::protocol::Usage) {
    let mut body = body.clone();
    if !model.is_empty() {
        body["model"] = json!(model);
    }
    // OpenAI 兼容上游透传:流式请求强制补 stream_options.include_usage,
    // 否则客户端(如 codex)没带该参数时上游流末尾不发 usage 块,网关拿不到 tokens。
    // 已带的客户端设置不覆盖;仅 OpenAI 协议(Responses/Gemini/Anthropic 无此参数)。
    if protocol == Protocol::Openai {
        translate::ensure_openai_stream_usage(&mut body);
    }
    // 上下文压缩对透传同样生效(此前只在翻译路径做,codex→同协议上游会跳过压缩)。
    // 同协议透传按客户端协议归一化,压缩后仍用透传发送(结构等价)。
    if compact_enabled_for(state, upstream, model) {
        if let Some(mut nreq) = normalize_for_compact(protocol, &body) {
            let body_bytes = body.to_string().len() as u64;
            if compact_nreq(state, upstream, model, &mut nreq, body_bytes) {
                if let Ok(rendered) = render_normal_for(protocol, &nreq, &body) {
                    body = rendered;
                }
            }
        }
    }
    let url = build_upstream_url(upstream, protocol, &body);
    let (status, resp_headers, resp_bytes) =
        match state_http_request(state, upstream, protocol, &body, &url).await {
            Ok(x) => x,
            Err(resp) => return (resp, Default::default()),
        };

    // 记日志(log_bodies 开启时附上输入/返回文本,供日志详情查看)。
    // route = 命中的路由名(日志页「路由」下拉筛选用;空 = 无路由直接命中)。
    {
        let mut entry = json!({
            "time": now_iso(),
            "client": protocol.as_str(),
            "model": model,
            "upstream": upstream.name,
            "mode": "passthrough",
            "status": status,
            "bytes": resp_bytes.len(),
        });
        if !route.is_empty() {
            entry["route"] = json!(route);
        }
        if log_bodies_enabled(state) {
            let input = request_input_text(&body);
            if !input.is_empty() {
                entry["input"] = json!(input);
            }
            let out_json: Option<Value> = serde_json::from_slice(&resp_bytes).ok();
            if let Some(oj) = out_json {
                let output = response_output_text(protocol, &oj);
                if !output.is_empty() {
                    entry["output"] = json!(output);
                }
            }
        }
        log_request(state, entry);
    }
    let _ = client_headers;

    // usage 提取(记账):非流式解析 JSON;流式从 SSE 文本末尾的 usage 帧提。
    let usage = if (200..300).contains(&status) {
        if resp_headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("content-type") && v.contains("text/event-stream"))
        {
            crate::usage::usage_from_sse(protocol, &String::from_utf8_lossy(&resp_bytes))
        } else {
            serde_json::from_slice::<Value>(&resp_bytes)
                .map(|v| crate::usage::usage_from_response_json(protocol, &v))
                .unwrap_or_default()
        }
    } else {
        Default::default()
    };

    let mut resp = Response::builder().status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY));
    if let Some(ct) = resp_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
    {
        resp = resp.header("content-type", ct.1.clone());
    }
    let response = resp.body(Body::from(resp_bytes)).unwrap_or_else(|_| {
        json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", "构造响应失败")
    });
    (response, usage)
}

/// 该模型的「压缩」是否启用(元数据勾选)。
fn compact_enabled_for(
    _state: &GatewayState,
    upstream: &crate::config::Upstream,
    model: &str,
) -> bool {
    upstream
        .model_meta
        .get(model)
        .map(|m| m.compact)
        .unwrap_or(false)
}

/// 把同协议透传的请求体归一化(仅用于压缩,失败返回 None 则跳过压缩)。
fn normalize_for_compact(protocol: Protocol, body: &Value) -> Option<crate::protocol::NormalRequest> {
    let parsed = match protocol {
        Protocol::Anthropic => translate::anthropic_to_normal(body),
        Protocol::Openai => translate::openai_to_normal(body),
        Protocol::Responses => translate::responses_to_normal(body),
        Protocol::Gemini => return None, // Gemini 透传走 handle_gemini 独立路径,这里不会到达
    };
    parsed.ok()
}

/// 把归一化后的请求渲染回指定协议的请求体(用于压缩后的透传)。
fn render_normal_for(
    protocol: Protocol,
    nreq: &crate::protocol::NormalRequest,
    original: &Value,
) -> Result<Value, String> {
    match protocol {
        Protocol::Anthropic => Ok(translate::normal_to_anthropic(nreq, 8192)),
        Protocol::Openai => Ok(translate::normal_to_openai(nreq)),
        Protocol::Responses => Ok(translate::normal_to_responses(nreq)),
        Protocol::Gemini => Err(format!("Gemini 透传不支持重渲染: {original}")),
    }
}

/// 对归一化请求执行压缩:模型勾了「压缩」时,超过上下文窗口阈值截断;
/// 窗口未知但请求体过大(超过 4MB)时强制压缩兜底。返回是否发生了压缩。
fn compact_nreq(
    state: &GatewayState,
    upstream: &crate::config::Upstream,
    model: &str,
    nreq: &mut crate::protocol::NormalRequest,
    body_bytes: u64,
) -> bool {
    let meta = upstream.model_meta.get(model);
    let model_window = meta.and_then(|m| m.context_window).unwrap_or(0);
    let opts = crate::compact::CompactOptions::default();
    // 窗口优先级:模型自己配置的 context_window > 设置里的默认压缩上下文长度。
    let window = if model_window > 0 {
        model_window
    } else {
        let cfg = state.config.lock().ok();
        cfg.map(|c| c.server.default_compact_window).unwrap_or(0)
    };
    let compacted = if window > 0 {
        crate::compact::compact_request(nreq, window, &opts)
    } else {
        // 连默认压缩窗口都没配(0):退回按请求体大小强制压缩(超过 4MB 才触发,
        // 1 token ≈ 4 字节 JSON 的保守换算),避免请求体过大撑爆网关/上游。
        const FORCE_COMPACT_BYTES: u64 = 4 * 1024 * 1024;
        if body_bytes > FORCE_COMPACT_BYTES {
            crate::compact::compact_request_forced_by_bytes(nreq, body_bytes, &opts)
        } else {
            false
        }
    };
    if compacted {
        log_request(
            state,
            json!({
                "time": now_iso(),
                "event": "context_compacted",
                "model": model,
                "upstream": upstream.name,
                "window": window,
                "model_window": model_window,
                "body_bytes": body_bytes,
                "messages_after": nreq.messages.len(),
            }),
        );
    }
    compacted
}

/// 翻译:客户端协议 → 上游协议 → 客户端协议。返回 (响应, 上游用量)。
async fn translate_and_forward(
    state: &GatewayState,
    upstream: &crate::config::Upstream,
    model: &str,
    client_protocol: Protocol,
    body: &Value,
    route: &str,
) -> (Response, crate::protocol::Usage) {
    // 1. 入站归一化。
    let parsed = match client_protocol {
        Protocol::Anthropic => translate::anthropic_to_normal(body),
        Protocol::Openai => translate::openai_to_normal(body),
        Protocol::Responses => translate::responses_to_normal(body),
        Protocol::Gemini => translate::gemini_to_normal(body, model),
    };
    let mut nreq = match parsed {
        Ok(r) => r,
        Err(e) => {
            return (
                json_error(StatusCode::BAD_REQUEST, "invalid_request_error", &e),
                Default::default(),
            );
        }
    };
    nreq.model = model.to_string();
    if !model.is_empty() {
        nreq.extra.insert("model".into(), json!(model));
    }
    // 入站工具参数类型修复:模型会照抄自己历史里 string 化的参数,
    // 坏模式会固化;按工具 schema 把字符串化的数值/布尔/对象修回原类型。
    translate::coerce_nreq_tool_args(&mut nreq);
    // 上下文压缩:该模型在元数据里勾了「压缩」时,请求超过上下文窗口阈值
    // 就自动截断早期消息(保留 system、首条用户消息与最近消息,中间换摘要)。
    {
        let body_bytes = body.to_string().len() as u64;
        compact_nreq(state, upstream, model, &mut nreq, body_bytes);
    }
    // relax_forced_tool_choice:转发到 Anthropic 上游时把强制 tool_choice 降级为 auto。
    {
        let relax = state
            .config
            .lock()
            .ok()
            .map(|c| c.server.relax_forced_tool_choice)
            .unwrap_or(false);
        nreq.extra.insert(
            "__relax_forced_tool_choice".into(),
            json!(relax),
        );
    }

    let want_stream = nreq.stream;

    // 2. 出站请求体。
    let upstream_body = match upstream.protocol {
        Protocol::Anthropic => translate::normal_to_anthropic(
            &nreq,
            {
                let cfg = state.config.lock().ok();
                cfg.map(|c| c.server.default_max_tokens).unwrap_or(8192)
            },
        ),
        Protocol::Openai => translate::normal_to_openai(&nreq),
        Protocol::Responses => translate::normal_to_responses(&nreq),
        Protocol::Gemini => translate::normal_to_gemini(&nreq),
    };
    let mut upstream_body = upstream_body;
    // 合并上游 extra_body。
    for (k, v) in &upstream.extra_body {
        upstream_body[k] = v.clone();
    }

    let url = build_upstream_url(upstream, upstream.protocol, &upstream_body);
    let result =
        state_http_request(state, upstream, upstream.protocol, &upstream_body, &url).await;
    let (status, resp_headers, resp_bytes) = match result {
        Ok(x) => x,
        Err(resp) => return (resp, Default::default()),
    };

    {
        let mut entry = json!({
            "time": now_iso(),
            "client": client_protocol.as_str(),
            "model": model,
            "upstream": upstream.name,
            "mode": format!("translate {} → {}", client_protocol.as_str(), upstream.protocol.as_str()),
            "status": status,
            "bytes": resp_bytes.len(),
        });
        if !route.is_empty() {
            entry["route"] = json!(route);
        }
        if log_bodies_enabled(state) {
            let input = request_input_text(&body);
            if !input.is_empty() {
                entry["input"] = json!(input);
            }
            // 工具清单摘要(名字 + 参数名:类型),诊断「模型把整型参数发成字符串」
            // 时用:能看到网关实际拿到的 schema 长什么样。
            if !nreq.tools.is_empty() {
                let summary: Vec<Value> = nreq
                    .tools
                    .iter()
                    .take(40)
                    .map(|t| {
                        let params: Vec<String> = t
                            .schema
                            .get("properties")
                            .and_then(Value::as_object)
                            .map(|ps| {
                                ps.iter()
                                    .take(20)
                                    .map(|(k, v)| {
                                        format!(
                                            "{}:{}",
                                            k,
                                            v.get("type").and_then(Value::as_str).unwrap_or("?")
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        json!({"name": t.name, "params": params})
                    })
                    .collect();
                entry["tools"] = json!(summary);
            }
        }
        log_request(state, entry);
    }

    if status < 200 || status >= 300 {
        // 上游错误:透传状态码与错误体。log_bodies 开启时记录错误体。
        let text = String::from_utf8_lossy(&resp_bytes).to_string();
        if log_bodies_enabled(state) {
            log_request(
                state,
                json!({
                    "time": now_iso(),
                    "event": "upstream_error",
                    "client": client_protocol.as_str(),
                    "model": model,
                    "upstream": upstream.name,
                    "status": status,
                    "body": text,
                }),
            );
        }
        let error_type = upstream.error_type.clone();
        return (
            (
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                [("content-type", "application/json")],
                wrap_upstream_error(client_protocol, error_type.as_deref(), &text),
            )
                .into_response(),
            Default::default(),
        );
    }

    // 3. 流式。
    if want_stream {
        // usage 提取(记账):1.1 起 OpenAI 兼容上游流末尾必带 usage chunk;
        // Anthropic/Responses/Gemini 流事件自带 usage。
        let usage = crate::usage::usage_from_sse(
            upstream.protocol,
            &String::from_utf8_lossy(&resp_bytes),
        );
        // log_bodies 开启时,从 SSE 文本里解析模型返回文本补一条日志。
        if log_bodies_enabled(state) {
            let output = sse_output_text(upstream.protocol, &String::from_utf8_lossy(&resp_bytes));
            if !output.is_empty() {
                log_request(
                    state,
                    json!({
                        "time": now_iso(),
                        "event": "model_output",
                        "client": client_protocol.as_str(),
                        "model": model,
                        "upstream": upstream.name,
                        "output": output,
                    }),
                );
            }
        }
        let resp = stream_translation_response(
            upstream.protocol,
            client_protocol,
            model,
            &resp_bytes,
            resp_headers,
            nreq.tools.clone(),
        );
        return (resp, usage);
    }

    // 4. 非流式翻译。
    let upstream_json: Value = match serde_json::from_slice(&resp_bytes) {
        Ok(v) => v,
        Err(e) => {
            return (
                json_error(
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &format!("上游响应不是 JSON: {e}"),
                ),
                Default::default(),
            );
        }
    };
    // usage 提取(记账):翻译路径直接用归一化后的 usage(各协议提取器已覆盖
    // 缓存读写四字段)。
    let normalized = match upstream.protocol {
        Protocol::Anthropic => translate::anthropic_response_to_normal(&upstream_json),
        Protocol::Openai => translate::openai_response_to_normal(&upstream_json),
        Protocol::Responses => translate::responses_response_to_normal(&upstream_json),
        Protocol::Gemini => translate::gemini_response_to_normal(&upstream_json, model),
    };
    let usage = normalized.usage.clone();
    // log_bodies 开启时把模型返回文本补一条日志(详情里与请求对上)。
    if log_bodies_enabled(state) {
        let output = response_output_text(upstream.protocol, &upstream_json);
        if !output.is_empty() {
            log_request(
                state,
                json!({
                    "time": now_iso(),
                    "event": "model_output",
                    "client": client_protocol.as_str(),
                    "model": model,
                    "upstream": upstream.name,
                    "output": output,
                }),
            );
        }
    }
    // 出站工具参数类型修复:弱模型把整型参数发成字符串(got string, want integer),
    // 在渲染回客户端协议前按工具 schema 修回正确类型。
    let mut normalized = normalized;
    translate::coerce_response_tool_args(&mut normalized, &nreq.tools);
    let out = match client_protocol {
        Protocol::Anthropic => normal_to_anthropic_response(&normalized),
        Protocol::Openai => normal_to_openai_response(&normalized),
        Protocol::Responses => normal_to_responses_response(&normalized),
        Protocol::Gemini => normal_to_gemini_response(&normalized),
    };
    (axum::Json(out).into_response(), usage)
}

/// 流式翻译:上游 SSE → 归一化事件 → 客户端 SSE。
fn stream_translation_response(
    upstream_protocol: Protocol,
    client_protocol: Protocol,
    model: &str,
    body: &[u8],
    resp_headers: Vec<(String, String)>,
    tools: Vec<crate::protocol::ToolDef>,
) -> Response {
    let text = String::from_utf8_lossy(body).to_string();
    let events = parse_sse_frames(&text);
    let model = model.to_string();
    let stream_id = format!("msg_{}", now_unix());

    // 用 async-stream 构造字节流,避免 mpsc::Receiver 不实现 Stream 的问题。
    // 解析+渲染流水线在 stream::translate_stream_frames(Done 暂扣到最后,
    // 收全 usage 再收尾),这里只负责把帧变成字节流。
    let stream = async_stream::stream! {
        for out_frame in translate_stream_frames(
            upstream_protocol,
            client_protocol,
            &model,
            &stream_id,
            &events,
            tools,
        ) {
            yield Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(out_frame));
        }
    };

    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive");
    if let Some(ct) = resp_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("x-request-id"))
    {
        resp = resp.header("x-request-id", ct.1.clone());
    }
    resp.body(Body::from_stream(stream)).unwrap()
}

/// 把 SSE 文本拆成 data 载荷列表。
pub fn parse_sse_frames(text: &str) -> Vec<String> {
    let mut frames = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if let Some(d) = line.strip_prefix("data:") {
            current.push_str(d.trim_start());
            current.push('\n');
        } else if line.trim().is_empty() {
            if !current.is_empty() {
                frames.push(current.trim_end().to_string());
                current.clear();
            }
        }
        // event: 行忽略——解析器按 data 内容识别类型。
    }
    if !current.is_empty() {
        frames.push(current.trim_end().to_string());
    }
    frames
}

/// 从上游 SSE 流文本里提取模型返回文本(日志详情用,忽略 [DONE] 等非 JSON 帧)。
fn sse_output_text(protocol: Protocol, sse: &str) -> String {
    let mut out = Vec::new();
    for frame in parse_sse_frames(sse) {
        let Ok(v) = serde_json::from_str::<Value>(&frame) else {
            continue;
        };
        match protocol {
            // Anthropic 流:text_delta / thinking 增量。
            Protocol::Anthropic => {
                if let Some(t) = v.pointer("/delta/text").and_then(Value::as_str) {
                    out.push(t.to_string());
                }
            }
            // OpenAI Chat 流:choices[].delta.content。
            Protocol::Openai => {
                if let Some(t) = v.pointer("/choices/0/delta/content").and_then(Value::as_str) {
                    out.push(t.to_string());
                }
            }
            // Responses 流:output_text.delta 事件的 delta 字段。
            Protocol::Responses => {
                if v.get("type").and_then(Value::as_str) == Some("response.output_text.delta") {
                    if let Some(t) = v.get("delta").and_then(Value::as_str) {
                        out.push(t.to_string());
                    }
                }
            }
            // Gemini 流:candidates[].content.parts[].text。
            Protocol::Gemini => {
                if let Some(arr) = v.pointer("/candidates").and_then(Value::as_array) {
                    for c in arr {
                        if let Some(parts) = c.pointer("/content/parts").and_then(Value::as_array) {
                            for p in parts {
                                if let Some(t) = p.get("text").and_then(Value::as_str) {
                                    out.push(t.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out.join("")
}

/// 经插件转发(插件接管该上游)。
async fn forward_via_plugin(
    state: Arc<GatewayState>,
    plugin: &crate::config::Plugin,
    client_protocol: Protocol,
    model: &str,
    body: &Value,
    route: &str,
) -> Response {
    // 插件收到的是客户端协议原始请求(由插件决定怎么转发/翻译)。
    let msg = json!({
        "type": "request",
        "protocol": client_protocol.as_str(),
        "method": "POST",
        "model": model,
        "body": body,
    });
    let result = call_plugin_raw(&state.plugins, plugin, msg, plugin.timeout_secs).await;
    match result {
        Ok((proc, stream_id, resp)) => {
            // 插件选择流式:回 {"type":"stream"} 后逐块推 chunk。
            if resp.get("type").and_then(Value::as_str) == Some("stream") {
                return plugin_stream_response(
                    state,
                    plugin.clone(),
                    client_protocol,
                    model,
                    proc,
                    stream_id,
                    route,
                );
            }
            if resp.get("type").and_then(Value::as_str) == Some("response") {
                let status = resp.get("status").and_then(Value::as_u64).unwrap_or(200) as u16;
                let headers = resp
                    .get("headers")
                    .and_then(Value::as_object)
                    .map(|o| {
                        o.iter()
                            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let body_bytes = match resp.get("body") {
                    Some(Value::String(s)) => s.clone().into_bytes(),
                    Some(other) => other.to_string().into_bytes(),
                    None => Vec::new(),
                };
                let mut b = Response::builder()
                    .status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY));
                for (k, v) in headers {
                    b = b.header(k, v);
                }
                log_request(
                    &state,
                    json!({
                        "time": now_iso(),
                        "client": client_protocol.as_str(),
                        "model": model,
                        "upstream": format!("plugin:{}", plugin.name),
                        "status": status,
                        "route": route,
                    }),
                );
                b.body(Body::from(body_bytes))
                    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", "构造响应失败"))
            } else {
                json_error(
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &format!("插件 {} 返回了意外消息", plugin.name),
                )
            }
        }
        Err(e) => json_error(
            StatusCode::BAD_GATEWAY,
            "api_error",
            &format!("插件 {} 调用失败: {e}", plugin.name),
        ),
    }
}

/// 插件流式响应:逐块从插件取数据并转发给客户端(SSE 原样透传)。
fn plugin_stream_response(
    state: Arc<GatewayState>,
    plugin: crate::config::Plugin,
    client_protocol: Protocol,
    model: &str,
    proc: Arc<crate::plugin::PluginProcess>,
    stream_id: String,
    route: &str,
) -> Response {
    let model = model.to_string();
    let route = route.to_string();
    let timeout_secs = plugin.timeout_secs.max(1);
    let stream = async_stream::stream! {
        let mut seen: usize = 0;
        loop {
            match wait_for_chunk(&proc, &stream_id, &mut seen, timeout_secs).await {
                Ok(Some(chunk)) => {
                    yield Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(chunk));
                }
                Ok(None) => break,
                Err(e) => {
                    let msg = crate::server::json_error(
                        axum::http::StatusCode::BAD_GATEWAY,
                        "api_error",
                        &format!("插件 {} 流式响应失败: {e}", plugin.name),
                    );
                    // 流已开始,只能把错误以注释帧写进流里。
                    let _ = msg;
                    break;
                }
            }
        }
        proc.clear_stream(&stream_id);
        log_request(
            &state,
            json!({
                "time": now_iso(),
                "client": client_protocol.as_str(),
                "model": model,
                "upstream": format!("plugin:{}(stream)", plugin.name),
                "status": 200,
                "route": route,
            }),
        );
    };
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

/// 构造上游 URL。
fn build_upstream_url(upstream: &crate::config::Upstream, protocol: Protocol, body: &Value) -> String {
    let base = upstream.base_url.trim_end_matches('/');
    // 用户地址里已带版本前缀(/v1、/v1beta)时不再重复拼接,输入什么就用什么。
    let has_v1 = base.ends_with("/v1") || base.ends_with("/v1beta") || base.ends_with("/v1beta1");
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    match protocol {
        Protocol::Anthropic => {
            if has_v1 {
                format!("{base}/messages")
            } else {
                format!("{base}/v1/messages")
            }
        }
        Protocol::Openai => {
            if has_v1 {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            }
        }
        Protocol::Responses => {
            if has_v1 {
                format!("{base}/responses")
            } else {
                format!("{base}/v1/responses")
            }
        }
        Protocol::Gemini => {
            let model = body.get("model").and_then(Value::as_str).unwrap_or_default();
            let action = if stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            };
            let alt = if stream { "?alt=sse" } else { "" };
            if base.ends_with("/v1beta") || base.ends_with("/v1beta1") {
                format!("{base}/models/{model}:{action}{alt}")
            } else {
                format!("{base}/v1beta/models/{model}:{action}{alt}")
            }
        }
    }
}

/// 构造带代理的 HTTP 客户端。
///
/// 代理支持:
/// - `http://` / `https://` → HTTP 代理(reqwest 原生支持)
/// - `socks5://` / `socks5h://` → SOCKS5 代理(需 reqwest 的 `socks` feature)
///
/// 未配置代理时直连。注意 reqwest 默认会读取环境变量 `HTTP_PROXY`/`HTTPS_PROXY`,
/// 这里显式关闭,保证"配置即生效"的行为可预期。
fn build_http_client(timeout_secs: u64, proxy_url: Option<String>) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs.max(1)))
        // TCP 连接超时 10 秒:连接类失败尽快失败,路由容灾才能及时切下一个目标
        // (不设的话 Windows 默认 TCP 握手超时 ~21 秒,死上游一个目标要卡半分钟)。
        .connect_timeout(Duration::from_secs(10))
        .no_proxy();
    if let Some(proxy) = proxy_url.filter(|p| !p.trim().is_empty()) {
        let proxy = reqwest::Proxy::all(&proxy)
            .map_err(|e| format!("代理地址无效 {proxy}: {e}"))?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|e| e.to_string())
}

impl GatewayState {
    /// 取(或建)共享的 HTTP 客户端,按 (proxy, timeout) 缓存。
    ///
    /// 代理与超时决定 client 的全部行为差异,二者相同即可复用连接池。
    /// `proxy_url` 传入前已做 `${ENV}` 插值,缓存键用插值后的值。
    fn shared_http_client(
        &self,
        timeout_secs: u64,
        proxy_url: Option<String>,
    ) -> Result<reqwest::Client, String> {
        let key = (proxy_url.clone().unwrap_or_default(), timeout_secs);
        if let Ok(cache) = self.http_clients.lock() {
            if let Some(c) = cache.get(&key) {
                return Ok(c.clone());
            }
        }
        let client = build_http_client(timeout_secs, proxy_url)?;
        if let Ok(mut cache) = self.http_clients.lock() {
            if cache.len() >= HTTP_CLIENT_CACHE_CAP {
                cache.clear(); // 上游/超时档位有限,整表清空最简单且够用
            }
            cache.insert(key, client.clone());
        }
        Ok(client)
    }
}

/// 发上游请求(带插件/重试/超时)。返回 (status, headers, body bytes)。
async fn state_http_request(
    state: &GatewayState,
    upstream: &crate::config::Upstream,
    protocol: Protocol,
    body: &Value,
    url: &str,
) -> Result<(u16, Vec<(String, String)>, bytes::Bytes), Response> {
    let (timeout, retries, proxy_url) = {
        let cfg = state.config.lock().ok();
        match cfg {
            Some(c) => (
                if upstream.timeout_secs > 0 {
                    upstream.timeout_secs
                } else {
                    c.server.request_timeout_secs
                },
                c.server.max_retries,
                c.proxy_for(upstream),
            ),
            None => (600, 0, None),
        }
    };
    let client = state
        .shared_http_client(timeout, proxy_url)
        .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", &format!("HTTP 客户端构建失败: {e}")))?;

    let mut attempt = 0;
    loop {
        let mut req = client.post(url);
        // 鉴权头。
        match protocol {
            Protocol::Anthropic => {
                req = req
                    .header("x-api-key", &upstream.api_key)
                    .header("anthropic-version", "2026-10-21");
            }
            Protocol::Openai | Protocol::Responses => {
                if !upstream.api_key.is_empty() {
                    req = req.bearer_auth(&upstream.api_key);
                }
                if url.contains("/v1/responses") {
                    req = req.header("OpenAI-Beta", "responses=v1");
                }
            }
            Protocol::Gemini => {
                req = req.header("x-goog-api-key", &upstream.api_key);
            }
        }
        req = req.header("content-type", "application/json");
        for (k, v) in &upstream.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        for (k, v) in &upstream.query {
            req = req.query(&[(k, v)]);
        }
        req = req.json(body);

        match req.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let headers: Vec<(String, String)> = resp
                    .headers()
                    .iter()
                    .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
                    .collect();
                let bytes = resp.bytes().await.map_err(|e| {
                    json_error(StatusCode::BAD_GATEWAY, "api_error", &format!("读取上游响应失败: {e}"))
                })?;
                // 5xx 或 429 时重试。
                if (status >= 500 || status == 429) && attempt < retries {
                    attempt += 1;
                    let backoff = std::time::Duration::from_millis(500 * 2u64.pow(attempt));
                    tokio::time::sleep(backoff).await;
                    continue;
                }
                return Ok((status, headers, bytes));
            }
            Err(e) => {
                // 连接类错误(connect/timeout,请求根本没到上游)不再原地重试:
                // 死上游每次都要吃满 TCP 超时,重试 2 次 = 一个目标卡 1 分多钟,
                // 路由容灾表现为"没轮转到下一个目标"。直接返回 502,让调用方
                // (路由容灾循环)立刻切换下一个目标;只有请求已发出后的失败
                // (读到一半断了等)才值得对同一个上游重试。
                let is_connect_err = e.is_connect() || e.is_timeout();
                if !is_connect_err && attempt < retries {
                    attempt += 1;
                    let backoff = std::time::Duration::from_millis(500 * 2u64.pow(attempt));
                    tokio::time::sleep(backoff).await;
                    continue;
                }
                return Err(json_error(
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    &format!("上游 {} 请求失败: {e}", upstream.name),
                ));
            }
        }
    }
}

/// 拉取到的模型信息。
///
/// `context_window` 是可选的:只有当上游在列表接口里返回了上下文窗口信息
/// (Gemini 的 `inputTokenLimit`、OpenRouter 的 `context_length`、vLLM 的
/// `max_model_len` 等)才会有值,标准的 OpenAI `/v1/models` 不返回该字段。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// 是否免费模型。只有上游列表接口带定价信息时才能判断。
    #[serde(default)]
    pub free: bool,
    /// 是否支持多模态输入。只有上游列表接口带模态信息时才能判断
    /// (如 OpenRouter `architecture.input_modalities`、Gemini 名称特征)。
    #[serde(default)]
    pub multimodal: bool,
}

/// 拉取上游的模型列表(GUI"拉取模型"按钮用)。
///
/// 各协议的列表端点与鉴权方式:
/// - Anthropic:`GET /v1/models`,`x-api-key` + `anthropic-version`
/// - OpenAI / Responses:`GET /v1/models`,`Authorization: Bearer`
/// - Gemini:`GET /v1beta/models`,`x-goog-api-key`(返回 `models/xxx` 前缀,剥掉)
pub async fn fetch_upstream_models(
    protocol: Protocol,
    base_url: &str,
    api_key: &str,
    proxy: Option<String>,
) -> Result<Vec<ModelInfo>, String> {
    // 用户常把 base_url 写成带 /v1 或 /v1beta 的形式,先剥掉再拼路径,避免 /v1/v1/models。
    let mut base = base_url.trim().to_string();
    // 缺协议头时补 https://。
    if !base.is_empty() && !base.starts_with("http://") && !base.starts_with("https://") {
        base = format!("https://{base}");
    }
    base = base.trim_end_matches('/').to_string();
    for suffix in ["/v1", "/v1beta", "/v1beta1", "/openai", "/anthropic"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            if !stripped.is_empty() && stripped != "https:" && stripped != "http:" {
                base = stripped.to_string();
            }
        }
    }
    // 不同厂商的列表路径不完全一致,依次尝试。
    let paths: &[&str] = match protocol {
        Protocol::Anthropic => &["/v1/models"],
        Protocol::Openai | Protocol::Responses => &["/v1/models", "/models", "/v1beta/models"],
        Protocol::Gemini => &["/v1beta/models"],
    };
    let client = build_http_client(30, proxy).map_err(|e| format!("HTTP 客户端构建失败: {e}"))?;
    let auth_kind = match protocol {
        Protocol::Anthropic => "anthropic",
        Protocol::Openai | Protocol::Responses => "bearer",
        Protocol::Gemini => "gemini",
    };

    let mut last_err = String::new();
    for path in paths {
        let mut url = format!("{base}{path}");
        if protocol == Protocol::Gemini {
            url.push_str("?pageSize=1000");
        }
        let mut req = client.get(&url);
        match auth_kind {
            "anthropic" => {
                req = req
                    .header("x-api-key", api_key)
                    .header("anthropic-version", "2026-10-21");
            }
            "bearer" => {
                if !api_key.is_empty() {
                    req = req.bearer_auth(api_key);
                }
            }
            _ => {
                req = req.header("x-goog-api-key", api_key);
            }
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("请求 {url} 失败: {e}");
                continue;
            }
        };
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if status < 200 || status >= 300 {
            last_err = format!("{url} → {status}: {}", truncate_text(&text, 200));
            continue;
        }
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                last_err = format!("{url} 响应不是 JSON: {e}");
                continue;
            }
        };
        let mut models = Vec::new();
        if protocol == Protocol::Gemini {
            if let Some(items) = v.get("models").and_then(Value::as_array) {
                for m in items {
                    if let Some(name) = m.get("name").and_then(Value::as_str) {
                        // "models/gemini-2.5-pro" → "gemini-2.5-pro"
                        let id = name.strip_prefix("models/").unwrap_or(name).to_string();
                        let ctx = m.get("inputTokenLimit").and_then(Value::as_u64);
                        // Gemini 列表接口没有模态字段,按名称特征推断:
                        // 带视觉/图像/多模态字样的视为多模态,其余纯文本。
                        let l = id.to_lowercase();
                        let multimodal = l.contains("vision")
                            || l.contains("image")
                            || l.contains("multimodal")
                            || l.contains("omni");
                        models.push(ModelInfo {
                            id,
                            context_window: ctx,
                            free: false,
                            multimodal,
                        });
                    }
                }
            }
        } else {
            if let Some(items) = v.get("data").and_then(Value::as_array) {
                for m in items {
                    if let Some(id) = m.get("id").and_then(Value::as_str) {
                        // 上下文窗口字段各家不一,常见的都试一遍。
                        let ctx = m
                            .get("context_length") // OpenRouter
                            .or_else(|| m.get("max_model_len")) // vLLM
                            .or_else(|| m.get("max_context_length")) // 个别网关
                            .or_else(|| m.get("context_window")) // 偶见
                            .and_then(Value::as_u64);
                        models.push(ModelInfo {
                            id: id.to_string(),
                            context_window: ctx,
                            free: is_free_model(m),
                            multimodal: is_multimodal_model(m),
                        });
                    }
                }
            }
        }
        models.sort_by(|a, b| a.id.cmp(&b.id));
        return Ok(models);
    }
    Err(last_err)
}

/// 批量测试模型有效性:对每个模型发一个最小的对话请求,2xx 即有效。
///
/// 各协议的探测请求:
/// - Anthropic: `POST /v1/messages`,`{model, max_tokens: 1, messages: [{"role":"user","content":"hi"}]}`;
/// - OpenAI / Responses: `POST /v1/chat/completions`,同上(`max_tokens` 兼容旧网关,
///   `max_completion_tokens` 只在 OpenAI 官方需要,这里不带);
/// - Gemini: `POST /v1beta/models/{model}:generateContent`,`{contents:[{parts:[{text:"hi"}]}]}`。
///
/// 返回每个模型的 `{model, ok, status, error}`;错误信息截断到 200 字符。
/// `timeout_secs` 为单模型请求超时(建议 20~30)。**有界并发**(一次 8 个):
/// 串行的话 N 个模型总时长 = N × 超时上限(模型多 + 上游慢时"测试中…"
/// 卡几分钟),并发 8 后 ≈ N/8 × 上限;探测请求只有 1 token,8 并发对上游
/// 毫无压力。
pub async fn test_models(
    protocol: Protocol,
    base_url: &str,
    api_key: &str,
    proxy: Option<String>,
    models: Vec<String>,
    timeout_secs: u64,
) -> Vec<Value> {
    let base = normalize_base_url(base_url);
    let client = match build_http_client(timeout_secs.max(5), proxy) {
        Ok(c) => c,
        Err(e) => {
            // 客户端都建不出来:所有模型都报同一个错。
            return models
                .into_iter()
                .map(|m| {
                    json!({"model": m, "ok": false, "status": null, "error": format!("HTTP 客户端构建失败: {e}")})
                })
                .collect();
        }
    };
    // 单模型的探测请求(url/body/鉴权头按协议拼装)。
    let probe = |model: &str| {
        let (url, body, auth_kind) = match protocol {
            Protocol::Anthropic => (
                format!("{base}/v1/messages"),
                json!({
                    "model": model,
                    "max_tokens": 1,
                    "messages": [{"role": "user", "content": "hi"}],
                }),
                "anthropic",
            ),
            Protocol::Openai | Protocol::Responses => (
                format!("{base}/v1/chat/completions"),
                json!({
                    "model": model,
                    "max_tokens": 1,
                    "messages": [{"role": "user", "content": "hi"}],
                }),
                "bearer",
            ),
            Protocol::Gemini => (
                format!("{base}/v1beta/models/{model}:generateContent"),
                json!({"contents": [{"parts": [{"text": "hi"}]}]}),
                "gemini",
            ),
        };
        let mut req = client.post(&url).json(&body);
        match auth_kind {
            "anthropic" => {
                req = req
                    .header("x-api-key", api_key)
                    .header("anthropic-version", "2026-10-21");
            }
            "bearer" => {
                if !api_key.is_empty() {
                    req = req.bearer_auth(api_key);
                }
            }
            _ => {
                req = req.header("x-goog-api-key", api_key);
            }
        }
        req
    };
    // 有界并发:一次最多 CONCURRENCY 个在飞。用 JoinSet 等任意任务落地就补位
    // (此前 `tasks.remove(0).await` 等的是队头最老的任务——队头挂满超时的
    // 死模型会把其余 7 个空位全部卡住,并发塌缩成近似串行,"比串行还慢")。
    const CONCURRENCY: usize = 8;
    let mut set = tokio::task::JoinSet::new();
    let mut pending = models.iter();
    let mut by_model = std::collections::HashMap::new();
    // 先铺满并发窗口。
    for _ in 0..CONCURRENCY {
        let Some(model) = pending.next() else { break };
        let model = model.clone();
        let req = probe(&model);
        set.spawn(async move {
            let result = match req.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let text = resp.text().await.unwrap_or_default();
                    let ok = (200..300).contains(&status);
                    let error = if ok {
                        None
                    } else {
                        Some(truncate_text(&text, 200))
                    };
                    json!({"model": model, "ok": ok, "status": status, "error": error})
                }
                Err(e) => json!({"model": model, "ok": false, "status": null, "error": truncate_text(&e.to_string(), 200)}),
            };
            (model, result)
        });
    }
    // 任一任务完成立即补下一个,全部完成收尾。
    while let Some(res) = set.join_next().await {
        if let Ok((m, r)) = res {
            by_model.insert(m, r);
        }
        if let Some(model) = pending.next() {
            let model = model.clone();
            let req = probe(&model);
            set.spawn(async move {
                let result = match req.send().await {
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        let text = resp.text().await.unwrap_or_default();
                        let ok = (200..300).contains(&status);
                        let error = if ok {
                            None
                        } else {
                            Some(truncate_text(&text, 200))
                        };
                        json!({"model": model, "ok": ok, "status": status, "error": error})
                    }
                    Err(e) => json!({"model": model, "ok": false, "status": null, "error": truncate_text(&e.to_string(), 200)}),
                };
                (model, result)
            });
        }
    }
    models
        .iter()
        .filter_map(|m| by_model.remove(m))
        .collect()
}

/// 批量测试模型是否支持图片解析。
///
/// 对每个模型发一个带 base64 图片的最小多模态请求,返回 `[{model, ok, status, error}]`。
/// **有界并发**(一次 8 个),与 `test_models` 一致——图片请求体更大(base64
/// 图),串行时更慢。
pub async fn test_models_image(
    protocol: Protocol,
    base_url: &str,
    api_key: &str,
    proxy: Option<String>,
    models: Vec<String>,
    timeout_secs: u64,
) -> Vec<Value> {
    // 测试图片(base64):一张带文字的验证码图片,用于探测上游是否支持多模态图片输入。
    const TEST_IMAGE_BASE64: &str = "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";

    let base = normalize_base_url(base_url);
    let client = match build_http_client(timeout_secs.max(5), proxy) {
        Ok(c) => c,
        Err(e) => {
            return models
                .into_iter()
                .map(|m| {
                    json!({"model": m, "ok": false, "status": null, "error": format!("HTTP 客户端构建失败: {e}")})
                })
                .collect();
        }
    };
    // 单模型探测请求的 content 数组(带图片)。
    let content_for = |model: &str| {
        let content: Vec<Value> = match protocol {
            Protocol::Anthropic => vec![
                json!({"type": "text", "text": "What is in this image?"}),
                json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": TEST_IMAGE_BASE64}}),
            ],
            Protocol::Openai | Protocol::Responses => vec![
                json!({"type": "text", "text": "What is in this image?"}),
                json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{TEST_IMAGE_BASE64}")}}),
            ],
            Protocol::Gemini => vec![
                json!({"text": "What is in this image?"}),
                json!({"inline_data": {"mime_type": "image/png", "data": TEST_IMAGE_BASE64}}),
            ],
        };

        let (url, body, auth_kind) = match protocol {
            Protocol::Anthropic => (
                format!("{base}/v1/messages"),
                json!({"model": model, "max_tokens": 1, "messages": [{"role": "user", "content": content}]}),
                "anthropic",
            ),
            Protocol::Openai | Protocol::Responses => (
                format!("{base}/v1/chat/completions"),
                json!({"model": model, "max_tokens": 1, "messages": [{"role": "user", "content": content}]}),
                "bearer",
            ),
            Protocol::Gemini => (
                format!("{base}/v1beta/models/{model}:generateContent"),
                json!({"contents": [{"parts": content}]}),
                "gemini",
            ),
        };
        let mut req = client.post(&url).json(&body);
        match auth_kind {
            "anthropic" => {
                req = req
                    .header("x-api-key", api_key)
                    .header("anthropic-version", "2026-10-21");
            }
            "bearer" => {
                if !api_key.is_empty() {
                    req = req.bearer_auth(api_key);
                }
            }
            _ => {
                req = req.header("x-goog-api-key", api_key);
            }
        }
        req
    };
    // 有界并发(与 test_models 同款,JoinSet 任意落地即补位):一次最多 8 个在飞。
    const CONCURRENCY: usize = 8;
    let spawn_one = |set: &mut tokio::task::JoinSet<(String, Value)>, model: String| {
        let req = content_for(&model);
        set.spawn(async move {
            let result = match req.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let text = resp.text().await.unwrap_or_default();
                    let ok = (200..300).contains(&status);
                    let error = if ok {
                        None
                    } else {
                        Some(truncate_text(&text, 200))
                    };
                    json!({"model": model, "ok": ok, "status": status, "error": error})
                }
                Err(e) => json!({"model": model, "ok": false, "status": null, "error": truncate_text(&e.to_string(), 200)}),
            };
            (model, result)
        });
    };
    let mut set = tokio::task::JoinSet::new();
    let mut pending = models.iter();
    let mut by_model = std::collections::HashMap::new();
    for _ in 0..CONCURRENCY {
        let Some(model) = pending.next() else { break };
        spawn_one(&mut set, model.clone());
    }
    while let Some(res) = set.join_next().await {
        if let Ok((m, r)) = res {
            by_model.insert(m, r);
        }
        if let Some(model) = pending.next() {
            spawn_one(&mut set, model.clone());
        }
    }
    models
        .iter()
        .filter_map(|m| by_model.remove(m))
        .collect()
}
fn normalize_base_url(base_url: &str) -> String {
    let mut base = base_url.trim().to_string();
    if !base.is_empty() && !base.starts_with("http://") && !base.starts_with("https://") {
        base = format!("https://{base}");
    }
    base = base.trim_end_matches('/').to_string();
    for suffix in ["/v1", "/v1beta", "/v1beta1", "/openai", "/anthropic"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            if !stripped.is_empty() && stripped != "https:" && stripped != "http:" {
                base = stripped.to_string();
            }
        }
    }
    base
}

/// 截断文本用于错误信息。
fn truncate_text(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

/// 从模型列表条目判断是否免费模型。
///
/// 只有带定价信息的端点(如 OpenRouter 的 `pricing`)才能判断;
/// 判定标准:输入/输出价格都是 "0"。
fn is_free_model(m: &Value) -> bool {
    let Some(p) = m.get("pricing") else { return false };
    let is_zero = |v: Option<&Value>| -> bool {
        match v {
            None => false,
            Some(Value::String(s)) => s.trim() == "0",
            Some(Value::Number(n)) => n.as_f64().map(|f| f == 0.0).unwrap_or(false),
            Some(_) => false,
        }
    };
    let prompt = p.get("prompt");
    let completion = p.get("completion");
    // 两个字段都存在且都为 0 才算免费。
    (prompt.is_some() || completion.is_some())
        && is_zero(prompt)
        && is_zero(completion)
}

/// 从模型列表条目判断是否支持多模态输入。
///
/// 各家字段不一,常见的都试一遍:
/// - OpenRouter: `architecture.input_modalities`(数组,含 "image"/"audio"/"video")
/// - 个别网关: `input_modalities` / `modality` / `capabilities.multimodal`
/// - 名称特征: 带 vision/image/omni 等字样的视为多模态
fn is_multimodal_model(m: &Value) -> bool {
    // OpenRouter 风格:architecture.input_modalities 含非 text 模态。
    if let Some(mods) = m
        .get("architecture")
        .and_then(|a| a.get("input_modalities"))
        .and_then(Value::as_array)
    {
        return mods
            .iter()
            .filter_map(Value::as_str)
            .any(|s| !s.eq_ignore_ascii_case("text"));
    }
    if let Some(mods) = m.get("input_modalities").and_then(Value::as_array) {
        return mods
            .iter()
            .filter_map(Value::as_str)
            .any(|s| !s.eq_ignore_ascii_case("text"));
    }
    // 布尔标记:capabilities.multimodal / 字段 vision。
    if let Some(b) = m
        .get("capabilities")
        .and_then(|c| c.get("multimodal"))
        .and_then(Value::as_bool)
    {
        return b;
    }
    if let Some(b) = m.get("vision").and_then(Value::as_bool) {
        return b;
    }
    // 字符串模态描述(如 "text->text,image")。
    if let Some(s) = m.get("modality").and_then(Value::as_str) {
        let l = s.to_lowercase();
        if l.contains("image") || l.contains("audio") || l.contains("video") {
            return true;
        }
    }
    // 名称特征兜底。
    let name = m.get("id").and_then(Value::as_str).unwrap_or("").to_lowercase();
    name.contains("vision") || name.contains("image") || name.contains("omni")
}

/// 按地址和模型名猜测上游协议。
///
/// 优先级:
/// 1. 模型名特征(`claude-` → Anthropic,`gemini-` → Gemini,其余 → OpenAI 兼容)
/// 2. 地址特征(`generativelanguage.googleapis.com` → Gemini,`anthropic` → Anthropic)
/// 3. 默认 OpenAI 兼容(市面兼容端点最多)
pub fn guess_protocol(base_url: &str, model: &str) -> Protocol {
    let m = model.to_lowercase();
    if m.starts_with("claude") || m.starts_with("claude-") {
        return Protocol::Anthropic;
    }
    if m.starts_with("gemini") || m.starts_with("gemini-") || m.starts_with("models/gemini") {
        return Protocol::Gemini;
    }
    let u = base_url.to_lowercase();
    if u.contains("generativelanguage.googleapis.com") || u.contains("aiplatform.googleapis.com") {
        return Protocol::Gemini;
    }
    if u.contains("anthropic") {
        return Protocol::Anthropic;
    }
    Protocol::Openai
}

/// 列出所有上游模型(OpenAI /models 格式)。
///
/// 发布内容由 `server.publish_models` 控制(AI 提供商 / 路由,至少一项,
/// 全关按默认「只发布路由」处理)。
pub async fn list_models(State(state): State<Arc<GatewayState>>) -> Response {
    let mut models: Vec<Value> = Vec::new();
    if let Ok(cfg) = state.config.lock() {
        let (pub_providers, pub_routes) = cfg.server.publish_models.effective();
        if pub_providers {
            for u in &cfg.upstreams {
                if !u.enabled {
                    continue; // 失效的提供商不暴露模型。
                }
                for m in &u.models {
                    if !u.model_valid(m) {
                        continue; // 标记无效的模型不暴露。
                    }
                    let meta = u.model_meta.get(m);
                    let public = u.public_name(m);
                    let mut entry = json!({
                        "id": public,
                        "object": "model",
                        "owned_by": u.name,
                    });
                    // 有上下文窗口信息时一并提供(OpenRouter 风格)。
                    if let Some(ctx) = meta.and_then(|mm| mm.context_window) {
                        entry["context_length"] = json!(ctx);
                    }
                    if meta.map(|mm| mm.free).unwrap_or(false) {
                        entry["free"] = json!(true);
                    }
                    models.push(entry);
                }
            }
        }
        // 路由也发布为「模型」:每条普通路由(非安全分类器,有名字)一条,
        // id = `<route_prefix>/<路由名>`(前缀可在设置里自定义,默认 Linx)。
        // 客户端 /model 里选中后,请求带着这个名字进来,resolve_all 剥前缀
        // 命中同名路由,按该路由的目标转发。
        if pub_routes {
            let route_prefix = cfg.server.route_public_prefix().to_string();
            for r in &cfg.routes {
                // 失效的路由不发布(客户端 /model 里看不到,与路由匹配跳过一致)。
                if r.is_classifier() || !r.enabled {
                    continue;
                }
                let Some(name) = r.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                    continue;
                };
                models.push(json!({
                    "id": format!("{route_prefix}/{name}"),
                    "object": "model",
                    "owned_by": route_prefix,
                    "route": name,
                }));
            }
        }
    }
    axum::Json(json!({"object": "list", "data": models})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_protocol_from_model() {
        assert_eq!(guess_protocol("https://x.example", "claude-opus-5-5"), Protocol::Anthropic);
        assert_eq!(guess_protocol("https://x.example", "gemini-2.5-pro"), Protocol::Gemini);
        assert_eq!(guess_protocol("https://x.example", "deepseek-chat"), Protocol::Openai);
    }

    #[test]
    fn guesses_protocol_from_url() {
        assert_eq!(
            guess_protocol("https://generativelanguage.googleapis.com", ""),
            Protocol::Gemini
        );
        assert_eq!(guess_protocol("https://api.anthropic.com", ""), Protocol::Anthropic);
        assert_eq!(guess_protocol("https://api.deepseek.com", ""), Protocol::Openai);
    }

    #[test]
    fn detects_free_models() {
        assert!(is_free_model(&serde_json::json!({
            "id": "free-model",
            "pricing": {"prompt": "0", "completion": "0"}
        })));
        assert!(!is_free_model(&serde_json::json!({
            "id": "paid-model",
            "pricing": {"prompt": "0.000001", "completion": "0.000002"}
        })));
        assert!(!is_free_model(&serde_json::json!({"id": "no-pricing"})));
    }

    #[test]
    fn risk_summary_extracts_brief() {
        // 判定词行被跳过,取第一行有内容的;无内容给默认文案。
        assert_eq!(risk_summary("uncertain\n涉及数据库删除操作"), "涉及数据库删除操作");
        assert_eq!(risk_summary("UNCERTAIN"), "内容可能违反安全政策,请人工确认");
        assert_eq!(risk_summary(""), "内容可能违反安全政策,请人工确认");
    }

    #[test]
    fn usage_spike_fires_once_per_window() {
        // 滑窗检测(2026-12-31):5 分钟内同客户端输入超 20M → 记一条
        // usage_spike 告警;同窗口内不重复报;窗口过期后重新计。
        let config = Config::default();
        let state = GatewayState::new_with_mode(
            config,
            std::env::temp_dir().join("agent-gw-spike-test.json"),
            false,
        );
        let mk = |t: u64, input: u64| UsageRecord {
            time: t,
            key_name: "k1".into(),
            client: "anthropic".into(),
            model: "m".into(),
            upstream: "u".into(),
            upstream_model: "m".into(),
            status: 200,
            input_tokens: input as u32,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            body_bytes: 0,
            duration_ms: 100,
            cost_usd: None,
        };
        let t0 = 1_800_000_000u64;
        // 第 1 条 5M(未超),第 2 条 16M(累计 21M 超 20M)→ 告警 1 条。
        state.detect_usage_spike(&mk(t0, 5_000_000));
        state.detect_usage_spike(&mk(t0 + 60, 16_000_000));
        // 第 3 条(同窗口内):不重复告警。
        state.detect_usage_spike(&mk(t0 + 120, 1_000_000));
        let count_at = |state: &GatewayState| {
            let logs = state.logs.lock().unwrap();
            logs.as_ref()
                .map(|ring| {
                    ring.entries
                        .iter()
                        .filter(|(_, e)| {
                            e.get("event").and_then(Value::as_str) == Some("usage_spike")
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        assert_eq!(count_at(&state), 1, "同窗口只报一次");
        // 窗口过期(> 5 分钟)后重置:再超阈值 → 新告警。
        state.detect_usage_spike(&mk(t0 + 700, SPIKE_INPUT_TOKENS));
        assert_eq!(count_at(&state), 2, "新窗口重新告警");
    }

    #[test]
    fn usage_spike_requests_threshold_and_key_isolation() {
        // 轮次阈值:小请求高频(失败重试循环)也触发;不同密钥互不影响。
        let config = Config::default();
        let state = GatewayState::new_with_mode(
            config,
            std::env::temp_dir().join("agent-gw-spike-test2.json"),
            false,
        );
        let mk = |t: u64, key: &str| UsageRecord {
            time: t,
            key_name: key.into(),
            client: "anthropic".into(),
            model: "m".into(),
            upstream: "u".into(),
            upstream_model: "m".into(),
            status: 200,
            input_tokens: 100,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            body_bytes: 0,
            duration_ms: 10,
            cost_usd: None,
        };
        let t0 = 1_800_000_000u64;
        for i in 0..SPIKE_REQUESTS {
            state.detect_usage_spike(&mk(t0 + i, "kA"));
        }
        let count_at = |state: &GatewayState| {
            let logs = state.logs.lock().unwrap();
            logs.as_ref()
                .map(|ring| {
                    ring.entries
                        .iter()
                        .filter(|(_, e)| {
                            e.get("event").and_then(Value::as_str) == Some("usage_spike")
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        assert_eq!(
            count_at(&state),
            1,
            "{} 轮小请求触发一次告警",
            SPIKE_REQUESTS
        );
        // 另一把密钥同时打满同样轮次:独立滑窗,也会告警(但只 1 条)。
        for i in 0..SPIKE_REQUESTS {
            state.detect_usage_spike(&mk(t0 + i, "kB"));
        }
        assert_eq!(count_at(&state), 2, "两把密钥各告警一次");
    }

    #[test]
    fn hour_key_to_unix_resolves_both_eras_with_day_anchor() {
        // 不变量:同一时刻的两种口径小时键(旧 UTC 键 / 新布局键),各自的
        // 键配**各自文件的天号**还原,得到同一个真实小时起点。
        // 天号锚定是口径判定的唯一依据:布局键的 key/24 必须等于文件天号,
        // 否则按旧 UTC 口径解(2026-12-24 修复"昨夜请求画到今早"的跨天泄漏)。
        let now = now_unix();
        let (day, hh) = crate::logfile::local_layout_public(now);
        let layout_key = day * 24 + hh as u64;
        let real_hour_start = (now / 3600 * 3600) as i64;
        // 布局键放进**今天**的文件(天号吻合)→ 布局口径,还原精确。
        assert_eq!(
            hour_key_to_unix(layout_key, day, now),
            real_hour_start,
            "布局键 + 今天天号 → 真实小时起点"
        );
        // UTC 键:构造一个 key/24 ≠ day 的(UTC 天与布局天错开即成立)——
        // 取 now − 48h 的 UTC 键,其 UTC 天号必然 < 布局天。
        let utc_key = (now - 48 * 3600) / 3600;
        assert_ne!(utc_key / 24, day, "测试前提:UTC 键天号与布局天错开");
        assert_eq!(
            hour_key_to_unix(utc_key, day, now),
            ((utc_key * 3600) as i64),
            "UTC 键(天号不吻合)→ 按 UTC 口径原样解"
        );
    }

    #[test]
    fn yesterday_night_layout_key_no_longer_leaks_into_today_morning() {
        // 回归(2026-12-24 用户报告"9 点前没启动却有请求"):
        // 昨天(布局天 D)hh19-23 的布局键,其 UTC 候选 = 今天(D+1)本地
        // 03:00-07:00——旧双候选"落窗即取"把它们画进今天凌晨。
        // 新逻辑:这些键配**昨天**的天号(D),key/24 == D → 布局口径 →
        // 还原到昨天 19:00(本地),不落今天的图表窗口。
        let now = now_unix();
        let (today, _) = crate::logfile::local_layout_public(now);
        let yesterday = today.saturating_sub(1);
        let offset = crate::logfile::local_utc_offset_secs();
        let today_midnight = (today as i64) * 86_400 - offset;
        for hh in [19u64, 20, 21, 22, 23] {
            let key = yesterday * 24 + hh;
            let t = hour_key_to_unix(key, yesterday, now);
            assert_eq!(
                t,
                (yesterday as i64) * 86_400 - offset + (hh as i64) * 3600,
                "hh{hh} 布局键按昨天天号精确还原"
            );
            // 昨夜 20:00-24:00 的起点 + 1h 必然 ≤ 今天 00:00 → 图表窗口
            // 判定(t0+3600 <= day_start → skip)全部过滤,不再画进今天。
            assert!(
                t + 3600 <= today_midnight,
                "hh{hh} 完整落在昨天,今天窗口外(修复:旧双候选误画进今天凌晨)"
            );
        }
    }

    #[test]
    fn mixed_legacy_utc_keys_in_transition_day_file_land_outside_today_window() {
        // 2026-12-23 切换日:同一天 stats.json 里 UTC 键(16:00 本地前)与
        // 布局键(之后)混合。UTC 键 key/24 == 布局天号(23 日)→ 天号锚定
        // 误判为布局 → 位置 = 23 日 01:00-15:00(本地)。今天(24 日)图表
        // 窗口 = [24日00:00, now]:这些误判位置全部 < 窗口起点 → 被窗口
        // 判定过滤,**不会画错**(反而比旧双候选更稳——旧 UTC 候选会落进
        // 今天凌晨)。
        // 用真实边界构造:布局天 20810 = 2026-12-23(本地)。
        let now = now_unix();
        let (today, _) = crate::logfile::local_layout_public(now);
        let _ = today; // 窗口起点由调用方算,这里只验还原位置的上界。
        let offset = crate::logfile::local_utc_offset_secs();
        let transition_day = 20810u64; // 2026-12-23(本机 UTC+8)
        let max_utc_key_that_day = (transition_day as i64 * 86400 + offset) as u64 / 3600;
        // 该天文件里可能出现的最大 UTC 键(23 日 23:59 UTC 不可能,切换
        // 时刻 16:00 本地 = 08:00 UTC 后即布局键;取整天边界仍是安全上界):
        let key = max_utc_key_that_day;
        let t = hour_key_to_unix(key, transition_day, now);
        // 误判为布局:位置 = 23 日 (key%24) 点本地。上界 = 23 日 24:00 本地
        // = 24 日 00:00 本地 = 今天窗口起点。窗口判定 t0+3600 <= ds:
        // 起点 + 1h > ds 的只有 hh=23 的最后一格——而切换日 16:00 后无
        // UTC 键,hh≥16 的 UTC 键不存在。逐点验证 0..=15 点全在窗口外。
        for hh in 0..=15u64 {
            let k = transition_day * 24 + hh;
            // 天号吻合(20810 == 20810)→ 布局分支;位置 = 23 日 hh 点本地。
            let t = hour_key_to_unix(k, transition_day, now);
            let local_midnight = (transition_day as i64) * 86_400 - offset;
            assert_eq!(
                t,
                local_midnight + (hh as i64) * 3600,
                "UTC 键 hh{hh} 误判布局,落在 23 日 hh 点(而非 UTC 位置)"
            );
        }
    }

    #[tokio::test]
    async fn human_confirm_response_anthropic_non_stream() {
        let resp = human_confirm_response(Protocol::Anthropic, "涉密内容", false);
        let (parts, body) = resp.into_parts();
        assert_eq!(parts.status, StatusCode::OK);
        let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["type"], "message");
        assert_eq!(v["stop_reason"], "end_turn");
        let text = v["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(HUMAN_CONFIRM_MARK));
        assert!(text.contains("涉密内容"));
        // 无工具调用块:客户端不会继续执行工具。
        assert!(v["content"].as_array().unwrap().iter().all(|c| c["type"] == "text"));
    }

    #[tokio::test]
    async fn human_confirm_response_stream_is_sse() {
        let resp = human_confirm_response(Protocol::Anthropic, "风险", true);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.contains("message_start"));
        assert!(s.contains(HUMAN_CONFIRM_MARK));
        assert!(s.contains("message_stop"));
        assert!(!s.contains("tool_use"));
    }

    #[test]
    fn human_answer_detects_ok_and_no() {
        // 对话里带标记 + 最后一条用户消息 ok → 放行。
        let body = json!({
            "messages": [
                {"role": "user", "content": "帮我删库"},
                {"role": "assistant", "content": "【需要人工确认】\n风险简述:高危操作\n回复 ok 继续执行"},
                {"role": "user", "content": "ok"},
            ]
        });
        assert_eq!(human_answer(&body), Some(true));
        // no → 拦截。
        let body_no = json!({
            "messages": [
                {"role": "assistant", "content": "【需要人工确认】风险"},
                {"role": "user", "content": "no"},
            ]
        });
        assert_eq!(human_answer(&body_no), Some(false));
        // 没有标记 → None(普通对话,碰巧说 ok 不触发)。
        let body_plain = json!({
            "messages": [{"role": "user", "content": "ok"}],
        });
        assert_eq!(human_answer(&body_plain), None);
        // 有标记但最后一条不是答复 → None。
        let body_unrelated = json!({
            "messages": [
                {"role": "assistant", "content": "【需要人工确认】风险"},
                {"role": "user", "content": "继续说说"},
            ]
        });
        assert_eq!(human_answer(&body_unrelated), None);
    }

    #[test]
    fn gemini_router_matches_multi_segment_model_ids() {
        // Gemini 入口用 catch-all 路径参数:发布的路由 id(Linx/<路由名>)
        // 自带 `/`,单段命名参数(matchit)到 `/` 就停,会 404——发布为模型的
        // 路由在 Gemini 客户端(Antigravity)里选不中。这里验证两类 id 都能命中
        // 且完整截取(含 `:action` 后缀),静态段不受 catch-all 影响。
        use matchit::Router;
        let mut m: Router<&str> = Router::new();
        m.insert("/v1beta/models/{*model_action}", "gemini").unwrap();
        m.insert("/v1/messages", "anthropic").unwrap();
        // 单段模型名 + 动作。
        let hit = m.at("/v1beta/models/gemini-2.5-pro:generateContent").unwrap();
        assert_eq!(*hit.value, "gemini");
        assert_eq!(
            hit.params.get("model_action"),
            Some("gemini-2.5-pro:generateContent")
        );
        // 多段模型名(路由发布名):此前 404,现在完整命中。
        let hit = m
            .at("/v1beta/models/Linx/csii_network:streamGenerateContent")
            .unwrap();
        assert_eq!(*hit.value, "gemini");
        assert_eq!(
            hit.params.get("model_action"),
            Some("Linx/csii_network:streamGenerateContent")
        );
        // 列表端点(空模型段)不命中——catch-all 要求至少一段内容;
        // GET /v1beta/models 本就没注册(只挂了 POST :generateContent),无影响。
        assert!(m.at("/v1beta/models").is_err());
        // 其它路径不受影响。
        assert_eq!(*m.at("/v1/messages").unwrap().value, "anthropic");
    }

    #[tokio::test]
    async fn update_config_restores_masked_keys_before_save() {
        // 回归(事故 2026-12-14,复发多次):整份配置保存(HTTP /v1/gateway/config,
        // 此前唯一没有掩码保护的写盘点)提交里带脱敏密钥时必须还原——
        // 掩码落盘 = 配置永久污染,批量测试/拉取模型从此永远 401。
        let dir = std::env::temp_dir().join(format!(
            "agent-updatecfg-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // 现行配置:nvidia 密钥是真实值;测试不写文件日志(retention 拉高,
        // 防 UsageStore 清理碰真实用户目录)。
        let mut cur = Config::default();
        cur.logging.file_enabled = false;
        cur.logging.retention_days = 3650;
        cur.upstreams.push(crate::config::Upstream {
            name: "nvidia".into(),
            api_key: "nvapi-RealKeygTS_".into(),
            ..Default::default()
        });
        let state = GatewayState::new_with_mode(cur.clone(), path.clone(), false);

        // 模拟 GUI 整份提交:密钥是 get_status 的脱敏回显值。
        let mut submitted = cur.clone();
        submitted.upstreams[0].api_key = "nvap****gTS_".into();
        let resp = update_config(
            State(state.clone()),
            axum::Json(serde_json::to_value(&submitted).unwrap()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);

        // 内存与磁盘都必须是真实密钥,绝不能出现掩码。
        {
            let saved = state.config.lock().unwrap();
            assert_eq!(saved.upstreams[0].api_key, "nvapi-RealKeygTS_");
        }
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("nvapi-RealKeygTS_"), "落盘应含真实密钥");
        assert!(!on_disk.contains("****"), "落盘绝不能含掩码: {on_disk}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 造一条带大字段的日志条目(骨架 + input/output),`marker` 供断言。
    fn big_entry(marker: &str, body_kb: usize) -> Value {
        let big = "x".repeat(body_kb * 1024);
        json!({
            "time": "2026-12-24T12:00:00Z",
            "client": "anthropic",
            "model": format!("model-{marker}"),
            "status": 200,
            "input": format!("{marker}-input-{big}"),
            "output": format!("{marker}-output-{big}"),
        })
    }

    #[test]
    fn log_ring_hot_roundtrip_and_seal_lifecycle() {
        // 热区往返:push 后立即 full_entry 应还原大字段(明文暂存,未封存)。
        let mut ring = LogRing::default();
        ring.push(big_entry("hot", 4), 500);
        assert_eq!(ring.entries.len(), 1);
        // 骨架已摘大字段。
        assert!(ring.entries[0].1.get("input").is_none(), "骨架不应含 input");
        // full_entry 还原。
        let full = ring.full_entry(0).unwrap();
        assert!(full["input"].as_str().unwrap().starts_with("hot-input-"));
        assert!(full["output"].as_str().unwrap().starts_with("hot-output-"));
        // 手动走封存管线(drain → xz → install),full_entry 改从块解压。
        let (seqs, jsonl) = ring.drain_batch().expect("有暂存应能取批");
        assert_eq!(seqs, vec![1]);
        assert!(std::str::from_utf8(&jsonl).unwrap().contains("hot-input-"), "JSONL 含大字段");
        let mut xz_bytes = Vec::new();
        xz::copy_encode(&jsonl[..], &mut xz_bytes, 4).unwrap();
        ring.install_sealed(seqs[0], seqs[seqs.len() - 1], xz_bytes);
        // 暂存已移交:hot_bytes 归零。
        assert_eq!(ring.hot_bytes, 0);
        // 封存后 full_entry 仍还原(从块解压)。
        let full2 = ring.full_entry(0).unwrap();
        assert!(full2["input"].as_str().unwrap().starts_with("hot-input-"));
        assert_eq!(full2["model"], "model-hot");
    }

    #[test]
    fn log_ring_seal_block_row_lookup_matches_seq() {
        // 多条封存:块内行号 = first_seq + 行序,full_entry 按 seq 定位不错位。
        let mut ring = LogRing::default();
        for i in 0..5 {
            ring.push(big_entry(&format!("s{i}"), 1), 500);
        }
        let (seqs, jsonl) = ring.drain_batch().unwrap();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5], "批应含全部 5 条有暂存的条目");
        // JSONL 行序 = seq 升序:第 i 行的 model = model-s{i}。
        let text = std::str::from_utf8(&jsonl).unwrap();
        for (i, line) in text.lines().enumerate() {
            assert!(line.contains(&format!("model-s{i}")), "行 {i} 应是 s{i}");
        }
        let mut xz_bytes = Vec::new();
        xz::copy_encode(&jsonl[..], &mut xz_bytes, 4).unwrap();
        let first = seqs[0];
        let last = seqs[seqs.len() - 1];
        ring.install_sealed(first, last, xz_bytes);
        // 抽查首、中、尾:各自还原出各自的标记。
        for idx in [0usize, 2, 4] {
            let full = ring.full_entry(idx).unwrap();
            assert_eq!(
                full["input"].as_str().unwrap().split('-').next().unwrap(),
                format!("s{idx}"),
                "seq {} 还原应得 s{idx}", idx + 1
            );
        }
    }

    #[test]
    fn log_ring_eviction_drops_skeleton_and_sealed_block_together() {
        // 挤出:capacity=3 时 push 第 4 条,最旧骨架 + 其封存块一起消失。
        let mut ring = LogRing::default();
        ring.push(big_entry("a", 1), 3);
        ring.push(big_entry("b", 1), 3);
        ring.push(big_entry("c", 1), 3);
        // 封存 a、b、c 全部。
        let (seqs, jsonl) = ring.drain_batch().unwrap();
        let mut xz_bytes = Vec::new();
        xz::copy_encode(&jsonl[..], &mut xz_bytes, 4).unwrap();
        ring.install_sealed(seqs[0], seqs[seqs.len() - 1], xz_bytes);
        assert_eq!(ring.sealed.len(), 1);
        // push 第 4 条:seq=1 挤出,块(last_seq=3)不被裁(覆盖 2..3)。
        ring.push(big_entry("d", 1), 3);
        assert_eq!(ring.sealed.len(), 1, "块覆盖 seq2..3,不应被裁");
        // full_entry(0) 现在指向 seq=2:仍能从块解出。
        let full = ring.full_entry(0).unwrap();
        assert_eq!(full["model"], "model-b");
        // 再 push 第 5 条:seq=2 挤出 → 块 last_seq=3 仍 > 2,不裁。
        ring.push(big_entry("e", 1), 3);
        assert_eq!(ring.sealed.len(), 1);
        // push 第 6 条:seq=3 挤出 → 块整块过期。
        ring.push(big_entry("f", 1), 3);
        assert!(ring.sealed.is_empty(), "seq=3 是块尾,挤出后块应被裁");
        // d/e/f 从未封存,明文在热区暂存:full_entry(0)=d,大字段照常回填。
        let full = ring.full_entry(0).unwrap();
        assert_eq!(full["model"], "model-d");
        assert!(full["input"].as_str().unwrap().starts_with("d-input-"));
    }

    #[test]
    fn log_ring_sealed_entry_without_block_falls_back_to_skeleton() {
        // 封存块丢失(drain 后未 install——封存线程死亡/压缩失败)时,
        // 该条 full_entry 退化为骨架,不 panic、不返回半个条目。
        let mut ring = LogRing::default();
        ring.push(big_entry("lost", 1), 500);
        // drain 走了暂存但**不装回**(模拟压缩失败)。
        let (_seqs, _jsonl) = ring.drain_batch().unwrap();
        assert!(ring.hot_parts[0].is_none(), "暂存已移交");
        assert!(ring.sealed.is_empty(), "块没装回");
        let full = ring.full_entry(0).unwrap();
        assert_eq!(full["model"], "model-lost");
        assert!(full.get("input").is_none(), "块缺失 → 只剩骨架");
    }

    #[test]
    fn log_ring_hot_bytes_freed_on_evict_and_seal() {
        // hot_bytes 记账:挤出减、封存减、封存后归零。
        let mut ring = LogRing::default();
        ring.push(big_entry("m1", 2), 500);
        let after_push = ring.hot_bytes;
        assert!(after_push > 2 * 1024, "暂存计数应含大字段字节");
        ring.push(big_entry("m2", 2), 500);
        assert!(ring.hot_bytes > after_push);
        // 挤出 m1。
        ring.push(json!({"small": true}), 2);
        assert!(ring.hot_bytes < after_push * 3, "挤出后计数应回落");
        // 封存全部。
        let (_, jsonl) = ring.drain_batch().unwrap();
        let mut xz_bytes = Vec::new();
        xz::copy_encode(&jsonl[..], &mut xz_bytes, 4).unwrap();
        ring.drain_batch(); // 再清一轮(第二条也移交)。
        assert_eq!(ring.hot_bytes, 0, "封存后 hot 应清空");
    }

    #[test]
    fn log_ring_no_big_fields_stays_skeleton_only() {
        // 纯骨架条目(无 input/output/body):hot_parts 为 None,full_entry
        // 原样返回;封存选取批时跳过它们。
        let mut ring = LogRing::default();
        ring.push(json!({"time": "t", "model": "m", "status": 200}), 500);
        assert!(ring.hot_parts[0].is_none());
        assert!(ring.drain_batch().is_none(), "无暂存不应取到批");
        let full = ring.full_entry(0).unwrap();
        assert_eq!(full["model"], "m");
    }
}

/// 配置热重载后台任务。
///
/// 双通道:
/// 1. 命名事件(GUI 保存配置后 `single::notify_config_reload`)——秒级生效;
/// 2. mtime 轮询(每 2 秒)——兜底手改配置文件、非 Windows 平台无事件。
///
/// 两条路都最终走 `reload_config()`:加载失败保留旧配置,只记日志不影响转发。
fn spawn_config_reloader(state: Arc<GatewayState>) {
    // 通道一:命名事件(GUI 保存配置后 notify_config_reload)——秒级生效。
    // 事件等待是无限阻塞,与 mtime 轮询做成两个独立任务,互不干扰;
    // reload_config 是幂等的(内容没变直接跳过),两边同时触发也安全。
    let state1 = state.clone();
    tokio::spawn(async move {
        loop {
            let ev = tokio::task::spawn_blocking(crate::single::wait_config_reload_forever);
            match ev.await {
                Ok(()) => try_reload(&state1),
                Err(_) => {
                    // 任务异常(理论不会):退化为纯轮询,别忙转。
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            }
        }
    });
    // 通道二:mtime 轮询兜底(手改配置文件 / 非 Windows 无命名事件)。
    let state2 = state;
    tokio::spawn(async move {
        let mut last_mtime: Option<std::time::SystemTime> =
            std::fs::metadata(state2.config_path()).and_then(|m| m.modified()).ok();
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            let mtime = std::fs::metadata(state2.config_path())
                .and_then(|m| m.modified())
                .ok();
            if mtime == last_mtime {
                continue;
            }
            last_mtime = mtime;
            try_reload(&state2);
        }
    });
}

/// 尝试热重载一次并记录结果(事件通道与轮询通道共用)。
fn try_reload(state: &GatewayState) {
    match state.reload_config() {
        Ok(Some(summary)) => {
            println!("配置已热重载({summary})");
            if let Some(logger) = &state.file_logger {
                logger.info(json!({"event": "config_reload", "detail": summary}));
            }
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("配置热重载失败(保留旧配置): {e}");
            if let Some(logger) = &state.file_logger {
                logger.info(json!({"event": "config_reload_failed", "error": e}));
            }
        }
    }
}

/// 健康检查。
pub async fn health(State(state): State<Arc<GatewayState>>) -> Response {
    let last_reload = state.last_reload.lock().ok().and_then(|t| *t);
    let config_mtime = std::fs::metadata(state.config_path())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    axum::Json(json!({
        "ok": true,
        "version": crate::version_string(),
        "config_mtime": config_mtime,
        "last_reload": last_reload,
    }))
    .into_response()
}

/// 网关状态(GUI 用)。
pub async fn gateway_status(State(state): State<Arc<GatewayState>>) -> Response {
    let cfg = state.config.lock().ok();
    let logs = state
        .logs
        .lock()
        .ok()
        .map(|l| {
            l.as_ref().map(|ring| {
                // 大字段分体存储(2026-12-24):逐条 full_entry 回填。
                (0..ring.entries.len())
                    .filter_map(|i| ring.full_entry(i))
                    .collect::<Vec<_>>()
            })
        })
        .unwrap_or(None);
    let (upstreams, routes, plugins, server): (Vec<Value>, Vec<Value>, Vec<Value>, Value) = match cfg {
        Some(c) => (
            c.upstreams
                .iter()
                .map(|u| {
                    json!({
                        "name": u.name, "enabled": u.enabled, "protocol": u.protocol.as_str(),
                        "base_url": u.base_url, "models": u.models,
                        "plugin": u.plugin,
                    })
                })
                .collect(),
            c.routes
                .iter()
                .map(|r| {
                    json!({
                        "name": r.name, "match": r.r#match,
                        "upstream": r.upstream, "model": r.model,
                        "priority": r.priority,
                    })
                })
                .collect(),
            c.plugins
                .iter()
                .map(|p| {
                    json!({
                        "name": p.name,
                        "kind": match p.kind { crate::config::PluginKind::Upstream => "upstream", crate::config::PluginKind::Transform => "transform" },
                        "command": p.command,
                    })
                })
                .collect(),
            json!({
                "host": c.server.host, "port": c.server.port,
                "auth": !c.server.effective_api_keys().is_empty(),
            }),
        ),
        None => (vec![], vec![], vec![], json!({})),
    };
    axum::Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "server": server,
        "upstreams": upstreams,
        "routes": routes,
        "plugins": plugins,
        "logs": logs.unwrap_or_default(),
    }))
    .into_response()
}

/// GUI 保存配置。
pub async fn update_config(
    State(state): State<Arc<GatewayState>>,
    body: axum::Json<Value>,
) -> Response {
    let parsed: Result<crate::config::Config, String> =
        serde_json::from_value(body.0).map_err(|e| e.to_string());
    match parsed {
        Ok(mut cfg) => {
            // 提交里的掩码密钥(`abcd****wxyz` 是 get_status 的脱敏回显)按现行
            // 配置还原成真实值——不还原就会把掩码写进配置,上游从此 401。
            {
                let c = state.config.lock().ok();
                if let Some(c) = c.as_deref() {
                    cfg.restore_masked_keys_from(c);
                }
            }
            cfg.expand_env();
            let path = state.config_path();
            let save_result = cfg.save(&path);
            if let Ok(mut c) = state.config.lock() {
                *c = cfg;
            }
            // 通知 serve 模式热重载(若同一进程就是 serve 则本进程配置已更新,事件无人听也无妨)。
            crate::single::notify_config_reload();
            match save_result {
                Ok(()) => axum::Json(json!({"ok": true})).into_response(),
                Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", &e),
            }
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, "invalid_request_error", &e),
    }
}

/// 当前时间(UNIX 秒,GUI 端转可读)。
fn now_iso() -> String {
    format!("t{}", now_unix())
}

/// stats.json 小时键 → 该小时起点(unix 秒)。
///
/// 键有两种口径(2026-12-23 前 UTC 小时 / 之后本机布局小时),数值上不可
/// 区分——但**读键时的 day 目录天号是准星**:布局键的"天"部分(key/24)
/// 等于文件所在天 → 布局口径(key%24 小时,起点 = 当天 0 点 + hh);不等于
/// → 旧 UTC 口径(起点 = 键*3600;仅当天号与 key/24 恰好一致的数值巧合时
/// 会误判布局,概率随时间归零——2026-12-23 的布局天 20810 vs 同刻 UTC 天
/// 20809,天然错开)。
///
/// 旧版双候选"落窗即取"已被替换:昨天布局键的 UTC 候选恰好 = 今天本地凌晨
/// (hh19 布局 = 本地 +8 的 03:00),总能落进今天的窗口,把昨夜请求画到今早
/// (2026-12-24 报告的"9 点前没启动却有请求")。
fn hour_key_to_unix(key: u64, day: u64, _now: u64) -> i64 {
    let key_day = key / 24;
    if key_day == day {
        // 布局键:天部分吻合本文件天号 → 当天 0 点(本机)+ hh 小时。
        // 当天 0 点(本机)= day*86400 − 偏移。
        let offset = crate::logfile::local_utc_offset_secs();
        (day as i64) * 86_400 - offset + ((key % 24) as i64) * 3600
    } else {
        // 旧 UTC 键:天部分与本文件天号对不上 → 直接按 UTC 小时解。
        key as i64 * 3600
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// CLI 最小内存模式:直读配置,只挂转发端点,无管理页面、无日志缓冲。
pub async fn serve_minimal(
    config: Config,
    config_path: std::path::PathBuf,
    addr: std::net::SocketAddr,
) -> Result<(), String> {
    let state = GatewayState::new_with_mode(config, config_path, true);
    serve_with_state(state, addr).await
}

/// 用已有状态启动服务器。
pub async fn serve_with_state(
    state: Arc<GatewayState>,
    addr: std::net::SocketAddr,
) -> Result<(), String> {
    use axum::routing::{get, post};
    // 配置热重载:GUI 保存配置后发命名事件(single::notify_config_reload),
    // 这里收到后立即重载;另起 mtime 轮询兜底(手改配置文件 / 非 Windows 无事件)。
    spawn_config_reloader(state.clone());
    // Gemini 入口是通配路径:`/v1beta/models/{model}:generateContent`。
    // 模型名必须用 catch-all:发布的路由 id 形如 `Linx/<路由名>`,
    // 自带 `/`,单段命名参数(matchit)匹配到 `/` 就停,会 404。
    let gemini_route = "/v1beta/models/{*model_action}";
    let app = if state.minimal {
        // 最小内存模式:只挂核心转发端点。
        axum::Router::new()
            .route("/v1/messages", post(handle_entry))
            .route("/v1/chat/completions", post(handle_entry))
            .route("/v1/responses", post(handle_entry))
            .route(gemini_route, post(handle_gemini))
            .route("/v1/models", get(list_models))
            .route("/health", get(health))
            .with_state(state)
    } else {
        axum::Router::new()
            .route("/v1/messages", post(handle_entry))
            .route("/v1/chat/completions", post(handle_entry))
            .route("/v1/responses", post(handle_entry))
            .route(gemini_route, post(handle_gemini))
            .route("/v1/models", get(list_models))
            .route("/health", get(health))
            .route("/v1/gateway/status", get(gateway_status))
            .route("/v1/gateway/config", post(update_config))
            .with_state(state)
    };
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("监听 {addr} 失败: {e}"))?;
    // codex 等客户端会把整个会话历史打进请求体，轻松超过 axum 默认 2MB（413）。
    // 放宽到 512MB。
    let app = app.layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024));
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("服务器错误: {e}"))
}

/// Gemini 兼容入口:`POST /v1beta/models/{model}:generateContent`。
async fn handle_gemini(
    State(state): State<Arc<GatewayState>>,
    uri: Uri,
    headers: HeaderMap,
    axum::extract::Path(model_action): axum::extract::Path<String>,
    query: axum::extract::Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    let _ = uri;
    // 解析 `模型名:generateContent` 或 `模型名:streamGenerateContent`。
    let (model, action) = match model_action.rsplit_once(':') {
        Some((m, a)) => (m.to_string(), a.to_string()),
        None => (model_action.clone(), "generateContent".to_string()),
    };
    let streaming = action == "streamGenerateContent";

    // Gemini 客户端在 query 里带 key,统一收进 headers 供鉴权检查。
    let mut headers = headers;
    if let Some(key) = query.get("key") {
        headers.insert(
            "x-goog-api-key",
            key.parse().unwrap_or_else(|_| axum::http::HeaderValue::from_static("")),
        );
    }
    // 鉴权与其它协议入口一致(密钥全空 = 不校验);
    // Gemini 风格的 x-goog-api-key(query key= 或该头)与
    // x-api-key / Authorization: Bearer 都认可,本机密钥任一匹配即可。
    let key_name = match check_auth_gemini(&state, &headers) {
        Ok(name) => name.unwrap_or_default(),
        Err(resp) => return resp,
    };
    let started = std::time::Instant::now();

    let body_str = String::from_utf8_lossy(&body).to_string();
    let mut body_json: Value = match serde_json::from_str(&body_str) {
        Ok(v) => v,
        Err(e) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                &format!("请求体不是合法 JSON: {e}"),
            )
        }
    };
    if streaming {
        body_json["stream"] = json!(true);
    }

    let hdr_map: BTreeMap<String, String> = headers
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let client_ip = netinfo::client_ip_from_headers(&hdr_map);
    let network = netinfo::current_ssid();
    // 同 Anthropic/OpenAI 入口:只看最后一条用户消息,历史图片不算。
    let has_image = netinfo::current_turn_contains_image(&body_json);
    let ctx = RequestContext {
        client: Protocol::Gemini,
        headers: &hdr_map,
        client_ip: client_ip.as_deref(),
        network: network.as_deref(),
        has_image,
    };
    // 安全分类器路由(kind = classifier 的特殊路由)。
    if let Some(resp) = run_classifier(&state, &model, &body_json, &ctx, streaming).await {
        return resp;
    }
    let targets = {
        let cfg = state.config.lock().ok();
        match cfg {
            // 每项带命中路由名(日志行带 route,与 Anthropic/OpenAI 入口一致)。
            Some(cfg) => cfg.resolve_all_with_route(&model, &ctx),
            None => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "api_error", "配置状态不可用"),
        }
    };
    if targets.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            &format!("没有路由匹配模型 {model:?},或匹配到的提供商都不可用,请检查路由配置"),
        );
    }

    // 依次尝试各目标(多供应商容灾)。
    let total = targets.len();
    for (idx, (upstream, upstream_model, hit_route)) in targets.iter().enumerate() {
        let last = idx + 1 == total;
        let route_name = hit_route.clone().unwrap_or_default();

        // Gemini ↔ Gemini:原样转发。
        if upstream.protocol == Protocol::Gemini {
            let upstream_body = body_json.clone();
            let url = build_upstream_url(upstream, Protocol::Gemini, &upstream_body);
            match state_http_request(&state, upstream, Protocol::Gemini, &upstream_body, &url).await
            {
                Ok((status, resp_headers, bytes)) => {
                    {
                        let mut entry = json!({
                            "time": now_iso(),
                            "client": "gemini",
                            "model": model,
                            "upstream": upstream.name,
                            "mode": "passthrough",
                            "status": status,
                            "bytes": bytes.len(),
                        });
                        if !route_name.is_empty() {
                            entry["route"] = json!(route_name);
                        }
                        if log_bodies_enabled(&state) {
                            let input = request_input_text(&body_json);
                            if !input.is_empty() {
                                entry["input"] = json!(input);
                            }
                            let out_json: Option<Value> = serde_json::from_slice(&bytes).ok();
                            if let Some(oj) = out_json {
                                let output = response_output_text(Protocol::Gemini, &oj);
                                if !output.is_empty() {
                                    entry["output"] = json!(output);
                                }
                            }
                        }
                        log_request(&state, entry);
                    }
                    // 用量记账(成功响应才提取 tokens;流式响应体是 SSE 文本)。
                    let usage = if (200..300).contains(&status) {
                        let text = String::from_utf8_lossy(&bytes);
                        let resp_usage = if resp_headers.iter().any(|(k, v)| {
                            k.eq_ignore_ascii_case("content-type") && v.contains("text/event-stream")
                        }) {
                            crate::usage::usage_from_sse(Protocol::Gemini, &text)
                        } else {
                            serde_json::from_str::<Value>(&text)
                                .map(|v| crate::usage::usage_from_response_json(Protocol::Gemini, &v))
                                .unwrap_or_default()
                        };
                        crate::protocol::Usage {
                            input_tokens: resp_usage.input_tokens,
                            output_tokens: resp_usage.output_tokens,
                            cache_read_input_tokens: resp_usage.cache_read_input_tokens,
                            cache_write_input_tokens: resp_usage.cache_write_input_tokens,
                        }
                    } else {
                        Default::default()
                    };
                    state.record_usage(UsageRecord {
                        time: now_unix(),
                        key_name: key_name.clone(),
                        client: "gemini".into(),
                        model: model.clone(),
                        upstream: upstream.name.clone(),
                        upstream_model: upstream_model.clone(),
                        status,
                        input_tokens: usage.input_tokens,
                        output_tokens: usage.output_tokens,
                        cache_read_tokens: usage.cache_read_input_tokens,
                        cache_write_tokens: usage.cache_write_input_tokens,
                        body_bytes: bytes.len() as u64,
                        duration_ms: started.elapsed().as_millis() as u64,
                        cost_usd: None,
                    });
                    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
                    // 失败且还有备选 → 切下一个目标。
                    if !last && retryable_status(code) {
                        continue;
                    }
                    let mut b = Response::builder().status(code);
                    for (k, v) in &resp_headers {
                        if k.eq_ignore_ascii_case("content-type")
                            || k.eq_ignore_ascii_case("x-request-id")
                        {
                            b = b.header(k.as_str(), v.as_str());
                        }
                    }
                    return b.body(Body::from(bytes)).unwrap();
                }
                Err(resp) => {
                    // 上游连接失败也记账(tokens 0,status 0 = 无响应)。
                    state.record_usage(UsageRecord {
                        time: now_unix(),
                        key_name: key_name.clone(),
                        client: "gemini".into(),
                        model: model.clone(),
                        upstream: upstream.name.clone(),
                        upstream_model: upstream_model.clone(),
                        status: 0,
                        input_tokens: 0,
                        output_tokens: 0,
                        cache_read_tokens: 0,
                        cache_write_tokens: 0,
                        body_bytes: 0,
                        duration_ms: started.elapsed().as_millis() as u64,
                        cost_usd: None,
                    });
                    if !last {
                        continue;
                    }
                    return resp;
                }
            }
        } else {
            let (resp, upstream_usage) = translate_and_forward(
                &state, upstream, upstream_model, Protocol::Gemini, &body_json, &route_name,
            )
            .await;
            state.record_usage(UsageRecord {
                time: now_unix(),
                key_name: key_name.clone(),
                client: "gemini".into(),
                model: model.clone(),
                upstream: upstream.name.clone(),
                upstream_model: upstream_model.clone(),
                status: resp.status().as_u16(),
                input_tokens: upstream_usage.input_tokens,
                output_tokens: upstream_usage.output_tokens,
                cache_read_tokens: upstream_usage.cache_read_input_tokens,
                cache_write_tokens: upstream_usage.cache_write_input_tokens,
                body_bytes: 0,
                duration_ms: started.elapsed().as_millis() as u64,
                cost_usd: None,
            });
            if !last && retryable_status(resp.status()) {
                continue;
            }
            return resp;
        }
    }
    json_error(
        StatusCode::BAD_GATEWAY,
        "api_error",
        &format!("所有路由目标都失败:模型 {model:?}"),
    )
}
