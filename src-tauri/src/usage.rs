//! 用量记账(路线图 1.3):每个完成的请求落一条轻量记录。
//!
//! - 记录字段:时间 / 密钥名 / 客户端协议 / 模型 / 上游 / 上游真实模型 /
//!   状态码 / tokens(输入、输出、缓存读、缓存写)/ 请求体字节 / 耗时 / 成本。
//! - 存储:内存环形缓冲(GUI 统计面板用,两种模式都分配——CLI 也要记账)
//!   + JSON Lines 落盘(`~/.linx-agent/usage/usage-YYYY-MM-DD.jsonl`,
//!   按天切分,保留期与日志一致,默认 10 天)。
//! - 成本:按模型元数据里的单价(`ModelMeta::resolve_price`,每百万 token
//!   美元)× tokens 计算;免费模型 0;查不到单价记 None(统计面板显示 —)。
//! - usage 提取:非流式直接解析响应 JSON;流式从 SSE 文本末尾的 usage 帧
//!   提取(1.1 已保证 OpenAI 兼容上游流末尾必带 usage chunk)。

use crate::config::builtin_price;
use crate::logfile::{date_to_days, days_to_date};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 默认环形缓冲容量(约 2 万条,内存 ~10MB;统计面板只看聚合,足够)。
pub const USAGE_RING_CAP: usize = 20_000;

/// 一条用量记录。
#[derive(Debug, Clone)]
pub struct UsageRecord {
    /// UNIX 秒。
    pub time: u64,
    /// 命中的本机密钥名(旧 `api_keys` 数组里的记 "api",未启用鉴权记 "")。
    pub key_name: String,
    /// 客户端协议(anthropic/openai/responses/gemini)。
    pub client: String,
    /// 请求进来的模型名(可能是别名/路由发布名)。
    pub model: String,
    /// 实际服务的 AI 提供商名。
    pub upstream: String,
    /// 上游真实模型名。
    pub upstream_model: String,
    /// 上游响应状态码(200/500/…)。
    pub status: u16,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_read_tokens: u32,
    pub cache_write_tokens: u32,
    /// 请求体字节数(上下文占用的粗粒度度量)。
    pub body_bytes: u64,
    /// 耗时(毫秒)。
    pub duration_ms: u64,
    /// 成本(美元)。None = 无单价可算。
    pub cost_usd: Option<f64>,
}

impl UsageRecord {
    /// 计算成本:tokens/1e6 × 单价(缓存读按输入价 1/10、缓存写按输入价
    /// 1.25 计,与 Anthropic 官方计费口径一致;OpenAI 等无缓存区分时
    /// cache_* 为 0,不受影响)。
    pub fn compute_cost(
        model: &str,
        meta_price: Option<(f64, f64)>,
        input: u32,
        output: u32,
        cache_read: u32,
        cache_write: u32,
    ) -> Option<f64> {
        let (pin, pout) = meta_price.or_else(|| builtin_price(model))?;
        let cost = input as f64 / 1e6 * pin
            + output as f64 / 1e6 * pout
            + cache_read as f64 / 1e6 * pin * 0.1
            + cache_write as f64 / 1e6 * pin * 1.25;
        Some((cost * 1e6).round() / 1e6) // 保留 6 位小数,防浮点尾差累积
    }

    pub fn to_json(&self) -> Value {
        json!({
            "time": self.time,
            "key": self.key_name,
            "client": self.client,
            "model": self.model,
            "upstream": self.upstream,
            "upstream_model": self.upstream_model,
            "status": self.status,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cache_read_tokens": self.cache_read_tokens,
            "cache_write_tokens": self.cache_write_tokens,
            "body_bytes": self.body_bytes,
            "duration_ms": self.duration_ms,
            "cost_usd": self.cost_usd,
        })
    }

    /// 从 JSON 行还原(落盘文件回读——`stats_since` 文件优先的数据源)。
    pub fn from_json(v: &Value) -> Option<UsageRecord> {
        Some(UsageRecord {
            time: v.get("time")?.as_u64()?,
            key_name: v.get("key").and_then(Value::as_str).unwrap_or("").into(),
            client: v.get("client").and_then(Value::as_str).unwrap_or("").into(),
            model: v.get("model").and_then(Value::as_str).unwrap_or("").into(),
            upstream: v.get("upstream").and_then(Value::as_str).unwrap_or("").into(),
            upstream_model: v
                .get("upstream_model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .into(),
            status: v.get("status").and_then(Value::as_u64).unwrap_or(0) as u16,
            input_tokens: v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
            output_tokens: v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
            cache_read_tokens: v.get("cache_read_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
            cache_write_tokens: v
                .get("cache_write_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            body_bytes: v.get("body_bytes").and_then(Value::as_u64).unwrap_or(0),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
            cost_usd: v.get("cost_usd").and_then(Value::as_f64),
        })
    }
}

/// 用量存储:内存环形 + 按天 JSON Lines 落盘。
///
/// 两种模式(CLI/GUI)都分配内存环与落盘器——CLI 也要记账(CLAUDE.md 需求 6);
/// 查询端点只挂完整模式,CLI 靠落盘文件留痕。
pub struct UsageStore {
    ring: std::sync::Mutex<VecDeque<UsageRecord>>,
    file: Option<UsageFile>,
}

struct UsageFile {
    dir: PathBuf,
    retention_days: u32,
    inner: std::sync::Mutex<(u64, Option<File>)>, // (day, file)
}

impl UsageStore {
    /// 创建存储。`dir = None` 时不落盘(只记内存,测试用)。
    pub fn new(dir: Option<PathBuf>, retention_days: u32) -> UsageStore {
        let file = dir.map(|d| {
            let _ = std::fs::create_dir_all(&d);
            let uf = UsageFile {
                dir: d,
                retention_days: retention_days.max(1),
                inner: std::sync::Mutex::new((0, None)),
            };
            uf.cleanup_expired();
            uf
        });
        UsageStore {
            ring: std::sync::Mutex::new(VecDeque::new()),
            file,
        }
    }

    /// 记一条。环形满了丢最旧的;落盘失败静默(记账不影响转发)。
    pub fn record(&self, rec: UsageRecord) {
        if let Some(f) = &self.file {
            f.append(rec.to_json());
        }
        if let Ok(mut ring) = self.ring.lock() {
            ring.push_back(rec);
            while ring.len() > USAGE_RING_CAP {
                ring.pop_front();
            }
        }
    }

    /// 内存环快照(旧的在前)。统计面板读这里;落盘文件不回读(统计只看近期)。
    pub fn snapshot(&self) -> Vec<UsageRecord> {
        self.ring
            .lock()
            .map(|r| r.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// 统计聚合:按天 / 按密钥 / 按模型三张表 + 总量,供统计面板直接渲染。
    pub fn stats(&self) -> Value {
        let recs = self.snapshot();
        let mut by_day: Vec<(String, Agg)> = Vec::new();
        let mut by_key: Vec<(String, Agg)> = Vec::new();
        let mut by_model: Vec<(String, Agg)> = Vec::new();
        let mut total = Agg::default();
        for r in &recs {
            let day = days_to_date(r.time / 86400);
            push_agg(&mut by_day, &day, r);
            let key = if r.key_name.is_empty() { "-" } else { &r.key_name };
            push_agg(&mut by_key, key, r);
            let model = if r.model.is_empty() { "-" } else { &r.model };
            push_agg(&mut by_model, model, r);
            total.add(r);
        }
        json!({
            "total": total.to_json(json!("total")),
            "by_day": by_day.into_iter().map(|(n, a)| a.to_json(json!(n))).collect::<Vec<_>>(),
            "by_key": by_key.into_iter().map(|(n, a)| a.to_json(json!(n))).collect::<Vec<_>>(),
            "by_model": by_model.into_iter().map(|(n, a)| a.to_json(json!(n))).collect::<Vec<_>>(),
        })
    }

    /// 汇总 `since`(unix 秒,含)之后的记录,供托盘悬浮卡片等轻量消费端取数。
    ///
    /// `since` 由前端给(本地「今天 00:00」)——本机进程,前端时钟即本机时区,
    /// 不用后端再猜时区。返回与 [`UsageStore::stats`] 的 `total` 同构的 JSON。
    ///
    /// **数据源 = 落盘文件优先**(2026-12-23):`record` 先落盘再进内存环,
    /// 文件是超集——直接读 [since, now] 覆盖的 UTC 天文件逐条过滤,重启后
    /// 托盘卡仍显示重启前的累计(此前只读内存环,重启清零,表现为"重启后
    /// 今天的量从 0 重新开始");文件不可用(dir=None 的测试场景)回退内存环。
    pub fn stats_since(&self, since: u64) -> Value {
        let mut total = Agg::default();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(since);
        let mut used_file = false;
        if let Some(file) = &self.file {
            used_file = true;
            let first_day = since / 86400;
            let last_day = now / 86400;
            for day in first_day..=last_day {
                let path = file.dir.join(format!("usage-{}.jsonl", days_to_date(day)));
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for line in text.lines() {
                    let Ok(v) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    let t = v.get("time").and_then(Value::as_u64).unwrap_or(0);
                    if t < since || t > now {
                        continue;
                    }
                    if let Some(r) = UsageRecord::from_json(&v) {
                        total.add(&r);
                    }
                }
            }
        }
        if !used_file {
            for r in self.snapshot().iter().filter(|r| r.time >= since) {
                total.add(r);
            }
        }
        let mut out = total.to_json(json!("since"));
        // 失败明细(status 0 = 连接失败;按条数降序,最多 4 组防长尾)。
        let mut detail: Vec<(&String, &u64)> = total.error_detail.iter().collect();
        detail.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        out["error_detail"] = json!(detail
            .into_iter()
            .take(4)
            .map(|(k, n)| json!({"key": k, "count": n}))
            .collect::<Vec<_>>());
        out
    }

    /// 逐小时 token 聚合(「每小时用量」图表的 token 统计)。
    ///
    /// 数据源 = usage 落盘文件(`usage-YYYY-MM-DD.jsonl`,按 UTC 天切分):
    /// 重启不丢,与图表请求数(文件日志聚合)同等的持久性——内存环只有近期
    /// 2 万条,上午的量重启就没了,不能用。本地今天 00:00 可能落在昨天那份
    /// 文件里(UTC+X 时区),所以从 `day_start` 到 `now` 覆盖的 UTC 天逐个读,
    /// 按条目时间过滤到 [day_start, now] 再分桶。失败请求也记 usage(tokens
    /// 为 0),不影响累计。
    ///
    /// `hours` = 请求数桶的长度,由调用方传入,保证与请求柱一一对齐。
    /// 返回 `{"hours": [{"input": n, "output": n}, ...],
    /// "input"/"output"/"cache_read"/"cache_write": 全窗口总量}`。
    pub fn hourly_tokens(&self, day_start: u64, now: u64, hours: usize) -> Value {
        let mut in_b = vec![0u64; hours];
        let mut out_b = vec![0u64; hours];
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut total_cr = 0u64;
        let mut total_cw = 0u64;
        if let Some(file) = &self.file {
            let first_day = day_start / 86400;
            let last_day = now / 86400;
            for day in first_day..=last_day {
                let path = file.dir.join(format!("usage-{}.jsonl", days_to_date(day)));
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for line in text.lines() {
                    let Ok(v) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    let t = v.get("time").and_then(Value::as_u64).unwrap_or(0);
                    if t < day_start || t > now {
                        continue;
                    }
                    let idx = ((t - day_start) / 3600) as usize;
                    if idx >= hours {
                        continue;
                    }
                    let i = v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let o = v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    in_b[idx] += i;
                    out_b[idx] += o;
                    total_in += i;
                    total_out += o;
                    total_cr += v.get("cache_read_tokens").and_then(Value::as_u64).unwrap_or(0);
                    total_cw += v.get("cache_write_tokens").and_then(Value::as_u64).unwrap_or(0);
                }
            }
        }
        json!({
            "hours": in_b
                .iter()
                .zip(out_b.iter())
                .map(|(i, o)| json!({"input": i, "output": o}))
                .collect::<Vec<_>>(),
            "input": total_in,
            "output": total_out,
            "cache_read": total_cr,
            "cache_write": total_cw,
        })
    }
}

/// 聚合桶(按天/密钥/模型各一份)。
#[derive(Default)]
struct Agg {
    requests: u64,
    errors: u64,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    body_bytes: u64,
    duration_ms: u64,
    cost: f64,
    priced: u64,
    /// 失败明细(仅 stats_since 聚合):`"<status> <upstream>"` → 条数,
    /// 供托盘卡片「N 失败」悬停展示。口径与 errors 一致(只算 status >= 400;
    /// status 0 = 连接失败,历史口径不计失败,这里也不计)。
    error_detail: std::collections::BTreeMap<String, u64>,
}

impl Agg {
    fn add(&mut self, r: &UsageRecord) {
        self.requests += 1;
        if r.status >= 400 {
            self.errors += 1;
            *self
                .error_detail
                .entry(format!("{} {}", r.status, r.upstream))
                .or_insert(0) += 1;
        }
        self.input += r.input_tokens as u64;
        self.output += r.output_tokens as u64;
        self.cache_read += r.cache_read_tokens as u64;
        self.cache_write += r.cache_write_tokens as u64;
        self.body_bytes += r.body_bytes;
        self.duration_ms += r.duration_ms;
        if let Some(c) = r.cost_usd {
            self.cost += c;
            self.priced += 1;
        }
    }

    fn to_json(&self, name: Value) -> Value {
        // 缓存命中率:缓存命中(prompt cache 读)占全部输入口径的比例。
        // 分母 = input + cache_read + cache_write(上游若支持缓存,重复前缀
        // 走 cache_read,新前缀走 cache_write,裸 input 是首次/无缓存部分)。
        // 恒 0(如 csii vLLM 不回填计量)= 该上游没吃到缓存价,一眼可见。
        let prompt_total = self.input + self.cache_read + self.cache_write;
        json!({
            "name": name,
            "requests": self.requests,
            "errors": self.errors,
            "input_tokens": self.input,
            "output_tokens": self.output,
            "cache_read_tokens": self.cache_read,
            "cache_write_tokens": self.cache_write,
            "cache_hit_rate": if prompt_total > 0 {
                ((self.cache_read as f64 / prompt_total as f64) * 1e4).round() / 1e4
            } else {
                0.0
            },
            "body_bytes": self.body_bytes,
            "duration_ms": self.duration_ms,
            "cost_usd": (self.cost * 1e6).round() / 1e6,
            "priced": self.priced,
        })
    }
}

fn push_agg(list: &mut Vec<(String, Agg)>, name: &str, r: &UsageRecord) {
    if let Some((_, agg)) = list.iter_mut().find(|(n, _)| n == name) {
        agg.add(r);
    } else {
        let mut agg = Agg::default();
        agg.add(r);
        list.push((name.to_string(), agg));
    }
}

/// 从 SSE 文本流里提取该协议的 usage(统计用,宽容解析:拿不到就全 0)。
///
/// 流式响应里 usage 出现在末尾:OpenAI Chat 最后一个 `choices:[]` 的
/// `usage` 帧 Responses 的 `response.completed` 事件、Anthropic 的
/// `message_delta`(output)+ `message_start`(input)、Gemini 的
/// `usageMetadata`(每帧都有,取最后一帧累计)。
pub fn usage_from_sse(protocol: crate::protocol::Protocol, sse: &str) -> crate::protocol::Usage {
    use crate::protocol::Usage;
    let mut usage = Usage::default();
    for frame in crate::server::parse_sse_frames(sse) {
        let Ok(v) = serde_json::from_str::<Value>(&frame) else {
            continue;
        };
        match protocol {
            crate::protocol::Protocol::Anthropic => {
                // message_start: {message:{usage:{input_tokens, cache_*}}};
                // message_delta: {usage:{output_tokens}}(累计值)。
                if let Some(mu) = v.pointer("/message/usage") {
                    usage.input_tokens = mu.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                    usage.cache_read_input_tokens = mu
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32;
                    usage.cache_write_input_tokens = mu
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32;
                }
                if let Some(du) = v.get("usage") {
                    if let Some(o) = du.get("output_tokens").and_then(Value::as_u64) {
                        usage.output_tokens = o as u32;
                    }
                }
            }
            crate::protocol::Protocol::Openai => {
                // 最后一个 usage 帧是终值(choices 为空数组)。
                if let Some(u) = v.get("usage").filter(|_| v.get("choices").and_then(Value::as_array).map(|c| c.is_empty()).unwrap_or(false)) {
                    usage.input_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                    usage.output_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                }
            }
            crate::protocol::Protocol::Responses => {
                // response.completed 事件: {response:{usage:{input_tokens,...}}}(累计)。
                if let Some(u) = v.pointer("/response/usage") {
                    usage.input_tokens = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                    usage.output_tokens = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
                }
            }
            crate::protocol::Protocol::Gemini => {
                // usageMetadata 每帧带累计值(promptTokenCount/candidatesTokenCount)。
                if let Some(u) = v.get("usageMetadata") {
                    usage.input_tokens = u.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0) as u32;
                    usage.output_tokens = u.get("candidatesTokenCount").and_then(Value::as_u64).unwrap_or(0) as u32;
                }
            }
        }
    }
    usage
}

/// 非流式响应 JSON 里的 usage(宽容解析)。
pub fn usage_from_response_json(
    protocol: crate::protocol::Protocol,
    body: &Value,
) -> crate::protocol::Usage {
    use crate::protocol::Usage;
    let get_u = |v: &Value, keys: &[&str]| -> u32 {
        keys.iter()
            .find_map(|k| v.get(*k).and_then(Value::as_u64))
            .unwrap_or(0) as u32
    };
    match protocol {
        crate::protocol::Protocol::Anthropic => {
            let u = body.get("usage").cloned().unwrap_or(Value::Null);
            Usage {
                input_tokens: get_u(&u, &["input_tokens"]),
                output_tokens: get_u(&u, &["output_tokens"]),
                cache_read_input_tokens: get_u(&u, &["cache_read_input_tokens"]),
                cache_write_input_tokens: get_u(&u, &["cache_creation_input_tokens"]),
            }
        }
        crate::protocol::Protocol::Openai => {
            let u = body.get("usage").cloned().unwrap_or(Value::Null);
            Usage {
                input_tokens: get_u(&u, &["prompt_tokens"]),
                output_tokens: get_u(&u, &["completion_tokens"]),
                ..Default::default()
            }
        }
        crate::protocol::Protocol::Responses => {
            let u = body.get("usage").cloned().unwrap_or(Value::Null);
            Usage {
                input_tokens: get_u(&u, &["input_tokens"]),
                output_tokens: get_u(&u, &["output_tokens"]),
                ..Default::default()
            }
        }
        crate::protocol::Protocol::Gemini => Usage {
            input_tokens: get_u(body, &["promptTokenCount"]),
            output_tokens: get_u(body, &["candidatesTokenCount"]),
            ..Default::default()
        },
    }
}

impl UsageFile {
    fn append(&self, line: Value) {
        let day = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 86400)
            .unwrap_or(0);
        let need_roll = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.0 != day || inner.1.is_none()
        };
        if need_roll {
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.0 != day || inner.1.is_none() {
                    inner.1 = None;
                    let path = self.dir.join(format!("usage-{}.jsonl", days_to_date(day)));
                    match OpenOptions::new().create(true).append(true).open(&path) {
                        Ok(f) => {
                            inner.0 = day;
                            inner.1 = Some(f);
                        }
                        Err(_) => return,
                    }
                }
            }
            self.cleanup_expired();
        }
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(f) = inner.1.as_mut() {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    fn cleanup_expired(&self) {
        let today = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 86400)
            .unwrap_or(0);
        let cutoff = today.saturating_sub(self.retention_days as u64);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(date) = name
                .strip_prefix("usage-")
                .and_then(|s| s.strip_suffix(".jsonl"))
            {
                if let Some(day) = date_to_days(date) {
                    if day < cutoff {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
    }
}

/// 用量文件目录:`~/.linx-agent/usage/`。
pub fn default_usage_dir() -> PathBuf {
    crate::config::data_home_dir().join("usage")
}

/// 目录里保留期内的用量文件(调试用)。
#[allow(dead_code)]
pub fn list_usage_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(n) = name.to_str() {
                if n.starts_with("usage-") && n.ends_with(".jsonl") {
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

    fn rec(model: &str, status: u16, input: u32, output: u32) -> UsageRecord {
        UsageRecord {
            time: 1_765_000_000,
            key_name: "dev".into(),
            client: "anthropic".into(),
            model: model.into(),
            upstream: "test-up".into(),
            upstream_model: model.into(),
            status,
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            body_bytes: 100,
            duration_ms: 500,
            cost_usd: UsageRecord::compute_cost(model, None, input, output, 0, 0),
        }
    }

    #[test]
    fn cost_uses_builtin_price() {
        // claude-sonnet-5-5:$2/M 输入,10k in + 1k out ≈ $0.03。
        let c = UsageRecord::compute_cost("claude-sonnet-5-5", None, 10_000, 1_000, 0, 0).unwrap();
        assert!((c - 0.03).abs() < 1e-9, "got {c}");
        // 免费模型显式 (0,0) → 0。
        let c = UsageRecord::compute_cost("x", Some((0.0, 0.0)), 1000, 1000, 0, 0).unwrap();
        assert_eq!(c, 0.0);
        // 无价可查 → None。
        assert_eq!(UsageRecord::compute_cost("unknown-model-xyz", None, 10, 10, 0, 0), None);
        // 缓存读 1/10 价、缓存写 1.25 价(Anthropic 口径)。
        let c = UsageRecord::compute_cost("claude-opus-5-5", None, 0, 0, 1_000_000, 0).unwrap();
        assert!((c - 0.4).abs() < 1e-9, "got {c}"); // $4 × 0.1
        let c = UsageRecord::compute_cost("claude-opus-5-5", None, 0, 0, 0, 1_000_000).unwrap();
        assert!((c - 5.0).abs() < 1e-9, "got {c}"); // $4 × 1.25
    }

    #[test]
    fn ring_and_stats_aggregate() {
        let store = UsageStore::new(None, 10);
        store.record(rec("claude-sonnet-5-5", 200, 10_000, 1_000));
        store.record(rec("claude-sonnet-5-5", 200, 20_000, 2_000));
        store.record(rec("gpt-4o", 500, 5_000, 0));
        let s = store.stats();
        assert_eq!(s["total"]["requests"], 3);
        assert_eq!(s["total"]["errors"], 1);
        assert_eq!(s["total"]["input_tokens"], 35_000);
        // by_model 两行:claude-sonnet-5-5 与 gpt-4o。
        let models: Vec<&str> = s["by_model"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(models.contains(&"claude-sonnet-5-5"));
        assert!(models.contains(&"gpt-4o"));
        // 成本有价可查(priced == 请求数;gpt-4o 在内置表里)。
        assert_eq!(s["total"]["priced"], 3);
    }

    #[test]
    fn stats_since_filters_by_time() {
        let store = UsageStore::new(None, 10);
        let mut old = rec("claude-sonnet-5-5", 200, 10_000, 1_000);
        old.time = 1_000_000_000; // 远早于 since。
        let mut new = rec("claude-sonnet-5-5", 200, 20_000, 2_000);
        new.time = 2_000_000_000;
        store.record(old);
        store.record(new);
        let s = store.stats_since(1_500_000_000);
        assert_eq!(s["requests"], 1);
        assert_eq!(s["input_tokens"], 20_000);
        assert_eq!(s["output_tokens"], 2_000);
        // since=0 = 全量。
        assert_eq!(store.stats_since(0)["requests"], 2);
    }

    #[test]
    fn stats_since_error_detail_groups_by_status_and_upstream() {
        // 失败明细:同 status+upstream 合并计数,成功不计,status 0(连接
        // 失败,历史口径)不计,最多返回 4 组。
        let store = UsageStore::new(None, 10);
        let mut e1 = rec("m", 500, 0, 0);
        e1.upstream = "csii".into();
        let mut e2 = rec("m", 500, 0, 0);
        e2.upstream = "csii".into();
        let mut e3 = rec("m", 429, 0, 0);
        e3.upstream = "nvidia".into();
        let mut e0 = rec("m", 0, 0, 0);
        e0.upstream = "dead-up".into();
        let ok = rec("m", 200, 10, 10);
        for r in [e1, e2, e3, e0, ok] {
            store.record(r);
        }
        let s = store.stats_since(0);
        assert_eq!(s["errors"], 3); // 500×2 + 429×1;status 0 不算失败
        let detail = s["error_detail"].as_array().unwrap();
        let keys: Vec<(&str, u64)> = detail
            .iter()
            .map(|d| (d["key"].as_str().unwrap(), d["count"].as_u64().unwrap()))
            .collect();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&("500 csii", 2)), "got {keys:?}");
        assert!(keys.contains(&("429 nvidia", 1)), "got {keys:?}");
        // 全成功:errors=0,明细为空数组。
        let store2 = UsageStore::new(None, 10);
        store2.record(rec("m", 200, 10, 10));
        let s2 = store2.stats_since(0);
        assert_eq!(s2["errors"], 0);
        assert!(s2["error_detail"].as_array().unwrap().is_empty());
    }

    #[test]
    fn stats_since_reads_disk_after_restart() {
        // 托盘卡"今天"重启不丢:record 先落盘再进环,stats_since 读文件——
        // 新 store(内存环空,模拟刚重启)也能看到已落盘的量。
        let dir = std::env::temp_dir().join(format!("agent-usage-since-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        {
            let store = UsageStore::new(Some(dir.clone()), 10);
            let mut a = rec("gpt-4o", 200, 100, 50);
            a.time = now - 600;
            store.record(a);
        } // store 释放 = 模拟重启(内存环没了,文件还在)。
        let fresh = UsageStore::new(Some(dir.clone()), 10);
        let s = fresh.stats_since(now - 3600);
        assert_eq!(s["requests"], 1, "重启后应从落盘文件看到重启前的记录");
        assert_eq!(s["input_tokens"], 100);
        assert_eq!(s["output_tokens"], 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hourly_tokens_buckets_from_disk() {
        let dir = std::env::temp_dir().join(format!("agent-usage-hourly-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = UsageStore::new(Some(dir.clone()), 10);
        // 窗口取「now 前 2 小时」起(3 个桶)。**不能用历史日期**:append 按
        // 墙钟把记录写进「今天」的文件,记录 time 若是过去日期,读的文件对不上。
        // 跨 UTC 零点时 first_day..=last_day 两天都读,同样覆盖。
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let day_start = now.saturating_sub(2 * 3600);
        let mut a = rec("gpt-4o", 200, 100, 50);
        a.time = day_start + 600; // 第 0 小时。
        let mut b = rec("gpt-4o", 200, 300, 70);
        b.time = now; // 第 2 小时(当前)。
        let mut old = rec("gpt-4o", 200, 999, 999);
        old.time = day_start.saturating_sub(86400); // 窗口外不计。
        store.record(a);
        store.record(b);
        store.record(old);
        let agg = store.hourly_tokens(day_start, now, 3);
        let hours = agg["hours"].as_array().unwrap();
        assert_eq!(hours.len(), 3);
        assert_eq!(hours[0]["input"], 100);
        assert_eq!(hours[0]["output"], 50);
        assert_eq!(hours[2]["input"], 300);
        assert_eq!(hours[2]["output"], 70);
        assert_eq!(agg["input"], 400);
        assert_eq!(agg["output"], 120);
        // 缓存列:默认记录 cache_* 为 0。
        assert_eq!(agg["cache_read"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_roundtrip() {
        let dir = std::env::temp_dir().join(format!("agent-usage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = UsageStore::new(Some(dir.clone()), 10);
        store.record(rec("gpt-4o", 200, 100, 50));
        let files = list_usage_files(&dir);
        assert_eq!(files.len(), 1, "应落一个 usage-*.jsonl");
        let text = std::fs::read_to_string(dir.join(&files[0])).unwrap();
        let parsed = UsageRecord::from_json(
            &serde_json::from_str::<Value>(text.lines().next().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(parsed.model, "gpt-4o");
        assert_eq!(parsed.input_tokens, 100);
        assert_eq!(parsed.cost_usd, rec("gpt-4o", 200, 100, 50).cost_usd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sse_usage_extraction() {
        use crate::protocol::Protocol;
        // Anthropic:message_start 带 input,message_delta 带累计 output。
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":120,\"cache_read_input_tokens\":30,\"cache_creation_input_tokens\":5}}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":77}}\n\n",
        );
        let u = usage_from_sse(Protocol::Anthropic, sse);
        assert_eq!(u.input_tokens, 120);
        assert_eq!(u.output_tokens, 77);
        assert_eq!(u.cache_read_input_tokens, 30);
        assert_eq!(u.cache_write_input_tokens, 5);
        // OpenAI:末尾 choices:[] 的 usage 帧。
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":22}}\n\n",
            "data: [DONE]\n\n",
        );
        let u = usage_from_sse(Protocol::Openai, sse);
        assert_eq!(u.input_tokens, 11);
        assert_eq!(u.output_tokens, 22);
        // Responses: response.completed 事件。
        let sse = concat!(
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":6}}}\n\n",
        );
        let u = usage_from_sse(Protocol::Responses, sse);
        assert_eq!(u.input_tokens, 5);
        assert_eq!(u.output_tokens, 6);
        // Gemini:usageMetadata 每帧累计,取最后一帧。
        let sse = concat!(
            "data: {\"candidates\":[],\"usageMetadata\":{\"promptTokenCount\":9,\"candidatesTokenCount\":2}}\n\n",
            "data: {\"candidates\":[],\"usageMetadata\":{\"promptTokenCount\":9,\"candidatesTokenCount\":8}}\n\n",
        );
        let u = usage_from_sse(Protocol::Gemini, sse);
        assert_eq!(u.input_tokens, 9);
        assert_eq!(u.output_tokens, 8);
    }

    #[test]
    fn response_json_usage_extraction() {
        use crate::protocol::Protocol;
        let v = serde_json::json!({"usage": {"input_tokens": 3, "output_tokens": 4,
            "cache_read_input_tokens": 7, "cache_creation_input_tokens": 8}});
        let u = usage_from_response_json(Protocol::Anthropic, &v);
        assert_eq!(u.input_tokens, 3);
        assert_eq!(u.cache_write_input_tokens, 8);
        let v = serde_json::json!({"usage": {"prompt_tokens": 10, "completion_tokens": 20}});
        let u = usage_from_response_json(Protocol::Openai, &v);
        assert_eq!(u.input_tokens, 10);
        assert_eq!(u.output_tokens, 20);
        let v = serde_json::json!({"promptTokenCount": 15, "candidatesTokenCount": 25});
        let u = usage_from_response_json(Protocol::Gemini, &v);
        assert_eq!(u.input_tokens, 15);
        assert_eq!(u.output_tokens, 25);
    }
}
