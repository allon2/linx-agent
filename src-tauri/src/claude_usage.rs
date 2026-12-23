//! Claude Code 本机会话用量统计(Magpie 风格)。
//!
//! 数据源 = Claude Code 的会话转录文件:`~/.claude/projects/<编码路径>/*.jsonl`。
//! 每行一条 JSON:`type=assistant` 的行带 `message.usage`(input/output/
//! cache_creation/cache_read/output_tokens_details.thinking_tokens),行内
//! `cwd` 标明会话所在项目目录。**项目归属是事后从本机转录解析出来的**,
//! 与网关转发无关——网关侧看不到客户端的项目目录。
//!
//! 口径(对齐参考产品):
//! - 输入 = input_tokens;输出 = output_tokens;缓存 = cache_creation +
//!   cache_read;推理 = thinking_tokens(未单列的推理已在输出里)。
//! - 对话 = 用户发言条数(`type=user` 且消息文本为真实发言——tool_result
//!   与纯图片行不算)。
//! - 费用估算 = 各 token 类别 × 内置单价表(按转录里的模型名;查不到价
//!   的模型不计入,费用显示为「—」)。
//!
//! **落盘缓存**(2026-12-23):扫描结果按「项目 × 本地天」分桶存到数据目录
//! `claude-usage-days.json`。重启后先读缓存立即显示(转录扫一遍是秒级,
//! 但转录可能被 Claude Code 清理/会话太多变慢,缓存让历史不丢、秒开)。
//! 扫描覆盖合并:本次扫到的 (项目,天) 覆盖缓存对应桶,转录里已清掉的天
//! 保留缓存值——历史累计不缩水。天键 = **本地日期**(前端传运行时 tz 偏移,
//! 后端不猜时区,与图表 day_start 同一模式)。

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

/// 单个项目的用量聚合(范围求和后的展示行)。
#[derive(Default, Clone, serde::Serialize)]
pub struct ProjectUsage {
    /// 项目显示名 = cwd 最后一段(如 `notes-web`);cwd 缺失时回退目录名。
    pub project: String,
    /// 项目根目录(完整路径,用于展示与区分同名)。
    pub cwd: String,
    /// 会话数(转录文件数,按范围过滤)。
    pub sessions: u64,
    /// 用户发言条数。
    pub user_turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// 推理(thinking)token——**已包含在 output 内**,单列供展示。
    pub thinking_tokens: u64,
    /// 估算费用(美元;有模型查不到价时为 None,费用列显示「—」)。
    pub cost_usd: Option<f64>,
}

/// 单天聚合(缓存分桶的最小单位)。
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct DayAgg {
    pub sessions: u64,
    pub user_turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub thinking_tokens: u64,
    /// None = 该天所有行都查不到单价(展示「—」);部分查得到 = 已计的部分和。
    pub cost_usd: Option<f64>,
    /// 该天「查不到单价」的 assistant 行数:> 0 表示费用可能低估
    /// (缓存读 +1 的行覆盖合并时用于决定是否回退 None)。
    pub unpriced_rows: u64,
}

/// 单项目的按天分桶(缓存条目)。
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectDays {
    pub project: String,
    pub cwd: String,
    /// 本地日期("yyyy-mm-dd")→ 当天聚合。
    pub days: BTreeMap<String, DayAgg>,
}

/// 缓存文件根:{"updated": unix秒, "tz_offset": 秒, "projects": {key: ProjectDays}}
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct UsageCache {
    pub updated: u64,
    #[serde(default)]
    pub tz_offset: i64,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectDays>,
}

/// 缓存更新时间(unix 秒;无缓存 = 0)。
pub fn cache_updated() -> u64 {
    load_cache().map(|c| c.updated).unwrap_or(0)
}

/// 用户主目录(USERPROFILE / HOME;**不是** legacy_home_dir——那返回的是
/// `~/.linx-agent` 数据目录,拼出来的 `.claude` 路径不存在)。
fn user_home() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .ok()
        .filter(|p| p.is_dir())
}

/// 转录目录:`~/.claude/projects/`。找不到(未装 Claude Code)返回 None。
fn projects_root() -> Option<PathBuf> {
    let home = user_home()?;
    let p = home.join(".claude").join("projects");
    p.is_dir().then_some(p)
}

/// 缓存文件路径:数据目录下 `claude-usage-days.json`。
fn cache_path() -> PathBuf {
    crate::config::data_home_dir().join("claude-usage-days.json")
}

/// 项目显示名:cwd 最后一段;空回退目录名。
fn project_display(cwd: &str, fallback_dir: &str) -> (String, String) {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    let last = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_string();
    if last.is_empty() {
        (fallback_dir.to_string(), cwd.to_string())
    } else {
        (last, cwd.to_string())
    }
}

/// ISO8601 时间戳(`2026-11-26T04:53:15.319Z`)→ UNIX 秒(忽略亚秒)。
fn iso_to_unix(ts: &str) -> Option<u64> {
    // 手写解析:YYYY-MM-DDTHH:MM:SS(.fff)?(Z|±HH:MM)?
    let b = ts.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> {
        ts.get(from..from + len)?.parse::<i64>().ok()
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi, s) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    // days_from_civil(Howard Hinnant 算法)转 UNIX 天。
    let y = if mo <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut secs = days * 86400 + h * 3600 + mi * 60 + s;
    // 时区偏移:Z = 0;±HH:MM 减去偏移得 UTC。
    let rest = &ts[19..];
    let rest_t = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(stripped) = rest_t.strip_prefix(['+', '-']) {
        let sign: i64 = if rest_t.starts_with('-') { 1 } else { -1 };
        let mut it = stripped.split(':');
        let oh: i64 = it.next()?.parse().ok()?;
        let om: i64 = it.next().unwrap_or("0").parse().ok()?;
        secs += sign * (oh * 3600 + om * 60);
    }
    u64::try_from(secs).ok()
}

/// UNIX 秒 → 本地日期串("yyyy-mm-dd")。`tz_offset` = 本地比 UTC 快的秒数
/// (前端 `-(new Date().getTimezoneOffset()) * 60` 传入,后端不猜时区)。
fn local_day_key(unix_secs: u64, tz_offset: i64) -> String {
    let local = unix_secs as i64 + tz_offset;
    let days = local.div_euclid(86400);
    // 反推 y-m-d(days_from_civil 的逆:civil_from_days)。
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// 单条转录行的用量抽取结果(内部累加用)。
struct LineUse {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    thinking: u64,
    /// 该 assistant 行的模型名(费用估算用)。
    model: String,
}

fn extract_usage(u: &Value) -> Option<LineUse> {
    let get = |k: &str| u.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
    let input = get("input_tokens");
    let output = get("output_tokens");
    if input == 0 && output == 0 {
        return None; // 空 usage 行(中间轮/缓存命中占位)不计
    }
    let thinking = u
        .get("output_tokens_details")
        .and_then(|d| d.get("thinking_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Some(LineUse {
        input,
        output,
        cache_read: get("cache_read_input_tokens"),
        cache_write: get("cache_creation_input_tokens"),
        thinking,
        model: String::new(),
    })
}

/// 用户真实发言判定:`type=user` 且 content 是字符串或 text 块;
/// tool_result / 图片附件不算。
fn is_user_turn(m: &Value) -> bool {
    match m.get("message").and_then(|mm| mm.get("content")) {
        Some(Value::String(_)) => true,
        Some(Value::Array(items)) => items
            .iter()
            .any(|it| it.get("type").and_then(|t| t.as_str()) == Some("text")),
        _ => false,
    }
}

/// 估算单行费用。单价口径与 UsageRecord::compute_cost 一致(缓存读按输入
/// 价 1/10、写按 1.25);thinking 已含在 output 内不另计。
/// 返回 (费用, 是否计价成功)——失败(模型无单价)由调用方记 unpriced_rows。
fn estimate_cost(u: &LineUse) -> (f64, bool) {
    match crate::config::builtin_price(&u.model) {
        Some((pin, pout)) => (
            u.input as f64 / 1e6 * pin
                + u.output as f64 / 1e6 * pout
                + u.cache_read as f64 / 1e6 * pin * 0.1
                + u.cache_write as f64 / 1e6 * pin * 1.25,
            true,
        ),
        None => (0.0, false),
    }
}

/// 扫描转录目录 → 「项目 × 本地天」分桶(tz_offset = 前端传的本地偏移秒)。
/// **一个 .jsonl 文件 = 一个会话**(会话数在文件首次有计入行的天 +1——
/// 跨零点的长会话会算进多天?不:会话数记在**该文件最早有数据的本地天**,
/// 天级求和时不会重复计)。
pub fn scan_days(tz_offset: i64) -> BTreeMap<String, ProjectDays> {
    let Some(root) = projects_root() else {
        return BTreeMap::new();
    };
    let mut acc: BTreeMap<String, ProjectDays> = BTreeMap::new();
    let Ok(dirs) = std::fs::read_dir(&root) else {
        return acc;
    };
    for dir in dirs.flatten() {
        let dir_path = dir.path();
        if !dir_path.is_dir() {
            continue;
        }
        let dir_name = dir.file_name().to_string_lossy().to_string();
        let Ok(files) = std::fs::read_dir(&dir_path) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue; // <sessionId>/ 会话附属子目录跳过
            }
            let Ok(reader) = std::fs::File::open(&path).map(BufReader::new) else {
                continue;
            };
            let mut file_cwd = String::new();
            let mut first_day: Option<String> = None;
            // 天桶:文件内逐行归日(跨零点的长会话各天的 token 各归各天;
            // 会话数只记第一天)。
            let mut per_day: BTreeMap<String, DayAgg> = BTreeMap::new();
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if file_cwd.is_empty() {
                    if let Some(cwd) = v.get("cwd").and_then(|c| c.as_str()) {
                        if !cwd.is_empty() {
                            file_cwd = cwd.to_string();
                        }
                    }
                }
                // 行时间戳缺失/解析失败:归到"未知"桶键 ""(不参与日期过滤,
                // 只进「全部」范围)。
                let day = v
                    .get("timestamp")
                    .and_then(|t| t.as_str())
                    .and_then(iso_to_unix)
                    .map(|sec| local_day_key(sec, tz_offset))
                    .unwrap_or_default();
                if first_day.is_none() && !day.is_empty() {
                    first_day = Some(day.clone());
                }
                let typ = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match typ {
                    "user" => {
                        let e = per_day.entry(day).or_default();
                        if is_user_turn(&v) {
                            e.user_turns += 1;
                        }
                    }
                    "assistant" => {
                        let Some(msg) = v.get("message") else { continue };
                        let Some(mut u) = msg.get("usage").and_then(extract_usage) else {
                            continue;
                        };
                        u.model = msg
                            .get("model")
                            .and_then(|m| m.as_str())
                            .unwrap_or("")
                            .to_string();
                        let e = per_day.entry(day).or_default();
                        e.input_tokens += u.input;
                        e.output_tokens += u.output;
                        e.cache_read_tokens += u.cache_read;
                        e.cache_write_tokens += u.cache_write;
                        e.thinking_tokens += u.thinking;
                        let (cost, priced) = estimate_cost(&u);
                        if priced {
                            e.cost_usd = Some(e.cost_usd.unwrap_or(0.0) + cost);
                        } else {
                            e.unpriced_rows += 1;
                        }
                    }
                    _ => {}
                }
            }
            if per_day.is_empty() {
                continue;
            }
            // 项目键:文件内 cwd 优先,缺失回退目录名。
            let key = if file_cwd.is_empty() { dir_name.clone() } else { file_cwd.clone() };
            let e = acc.entry(key).or_insert_with(|| {
                let (project, cwd) = project_display(&file_cwd, &dir_name);
                ProjectDays { project, cwd, days: BTreeMap::new() }
            });
            // 会话数:记在该文件最早有数据的本地天(跨天会话不重复计)。
            let first_key = first_day
                .or_else(|| per_day.keys().next().cloned())
                .unwrap_or_default();
            e.days.entry(first_key).or_default().sessions += 1;
            for (day, agg) in per_day {
                let dst = e.days.entry(day).or_default();
                dst.user_turns += agg.user_turns;
                dst.input_tokens += agg.input_tokens;
                dst.output_tokens += agg.output_tokens;
                dst.cache_read_tokens += agg.cache_read_tokens;
                dst.cache_write_tokens += agg.cache_write_tokens;
                dst.thinking_tokens += agg.thinking_tokens;
                dst.unpriced_rows += agg.unpriced_rows;
                if let Some(c) = agg.cost_usd {
                    dst.cost_usd = Some(dst.cost_usd.unwrap_or(0.0) + c);
                }
            }
        }
    }
    acc
}

/// 读缓存文件(不存在/坏 JSON = None)。
pub fn load_cache() -> Option<UsageCache> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    serde_json::from_str(&text).ok()
}

/// 扫描 + 覆盖合并落盘:本次扫到的 (项目,天) 覆盖缓存对应桶;缓存里本次
/// 没扫到的天保留(转录被清理后历史不缩水)。返回合并后的缓存。
pub fn scan_and_save(tz_offset: i64) -> UsageCache {
    let fresh = scan_days(tz_offset);
    let mut cache = load_cache().unwrap_or(UsageCache {
        updated: 0,
        tz_offset,
        projects: BTreeMap::new(),
    });
    cache.tz_offset = tz_offset;
    for (key, pd) in fresh {
        let entry = cache.projects.entry(key).or_insert_with(|| ProjectDays {
            project: pd.project.clone(),
            cwd: pd.cwd.clone(),
            days: BTreeMap::new(),
        });
        entry.project = pd.project.clone();
        entry.cwd = pd.cwd.clone();
        for (day, agg) in pd.days {
            // 覆盖语义:该天直接以本次扫描为准(费用重新计价,内置价表更新
            // 时旧天也会修正);缓存独有的天原样保留(转录被清理不缩水)。
            entry.days.insert(day, agg);
        }
    }
    cache.updated = now_unix();
    if let Ok(json) = serde_json::to_string_pretty(&cache) {
        let p = cache_path();
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, &json).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
    cache
}

/// 读取缓存并按范围求和:[since, until](unix 秒,天键 = 本地日期比较;
/// None = 不限)。**只读缓存不扫盘**(重启后秒开;重扫由命令触发)。
pub fn cached_usage(since: Option<u64>, until: Option<u64>, tz_offset: i64) -> Vec<ProjectUsage> {
    let cache = load_cache().unwrap_or(UsageCache::default());
    let since_day = since.map(|s| local_day_key(s, tz_offset));
    let until_day = until.map(|u| local_day_key(u, tz_offset));
    let mut list: Vec<ProjectUsage> = Vec::new();
    for pd in cache.projects.values() {
        let mut row = ProjectUsage {
            project: pd.project.clone(),
            cwd: pd.cwd.clone(),
            ..Default::default()
        };
        for (day, agg) in &pd.days {
            if let Some(sd) = &since_day {
                if day.is_empty() || day < sd {
                    continue;
                }
            }
            if let Some(ud) = &until_day {
                if day.is_empty() || day > ud {
                    continue;
                }
            }
            row.sessions += agg.sessions;
            row.user_turns += agg.user_turns;
            row.input_tokens += agg.input_tokens;
            row.output_tokens += agg.output_tokens;
            row.cache_read_tokens += agg.cache_read_tokens;
            row.cache_write_tokens += agg.cache_write_tokens;
            row.thinking_tokens += agg.thinking_tokens;
            if let Some(c) = agg.cost_usd {
                row.cost_usd = Some(row.cost_usd.unwrap_or(0.0) + c);
            }
        }
        if row.sessions + row.user_turns + row.input_tokens + row.output_tokens > 0 {
            list.push(row);
        }
    }
    list.sort_by(|a, b| {
        let ta = a.input_tokens + a.output_tokens + a.cache_read_tokens + a.cache_write_tokens;
        let tb = b.input_tokens + b.output_tokens + b.cache_read_tokens + b.cache_write_tokens;
        tb.cmp(&ta)
    });
    list
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_to_unix_utc_and_offsets() {
        assert_eq!(iso_to_unix("2026-11-26T04:53:15.319Z"), Some(1795668795));
        // +08:00 的同一时刻 = UTC 前一天 20:53:15。
        assert_eq!(iso_to_unix("2026-11-26T12:53:15.000+08:00"), Some(1795668795));
        assert_eq!(iso_to_unix("garbage"), None);
    }

    #[test]
    fn local_day_key_roundtrip() {
        // UTC 2026-11-26T20:53:15 在 +08:00 本地 = 11-27。
        assert_eq!(local_day_key(1795668795 + 8 * 3600 - 8 * 3600, 0), "2026-11-26");
        assert_eq!(local_day_key(1795668795, 8 * 3600), "2026-11-26"); // 12:53 本地
        // UTC 22:00 在 +08:00 = 次日 06:00。
        let late = 1795668795 + (22 - 4) * 3600; // UTC 22:53:15
        assert_eq!(local_day_key(late, 8 * 3600), "2026-11-27");
    }

    #[test]
    fn user_turn_classification() {
        let ok: Value = serde_json::from_str(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}"#,
        )
        .unwrap();
        assert!(is_user_turn(&ok));
        let tool_result: Value = serde_json::from_str(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"x"}]}}"#,
        )
        .unwrap();
        assert!(!is_user_turn(&tool_result));
        let plain: Value = serde_json::from_str(
            r#"{"type":"user","message":{"role":"user","content":"plain string"}}"#,
        )
        .unwrap();
        assert!(is_user_turn(&plain));
    }

    #[test]
    fn extract_usage_counts() {
        let u: Value = serde_json::from_str(
            r#"{"input_tokens":100,"output_tokens":50,"cache_read_input_tokens":7,
                "cache_creation_input_tokens":3,"output_tokens_details":{"thinking_tokens":9}}"#,
        )
        .unwrap();
        let lu = extract_usage(&u).unwrap();
        assert_eq!(lu.input, 100);
        assert_eq!(lu.output, 50);
        assert_eq!(lu.cache_read, 7);
        assert_eq!(lu.cache_write, 3);
        assert_eq!(lu.thinking, 9);
        // 全 0 行不计。
        let zero: Value =
            serde_json::from_str(r#"{"input_tokens":0,"output_tokens":0}"#).unwrap();
        assert!(extract_usage(&zero).is_none());
    }

    #[test]
    fn project_display_picks_last_segment() {
        let (name, cwd) = project_display("E:\\OpenSource\\books\\czsc_all\\chan.py", "dir");
        assert_eq!(name, "chan.py");
        assert_eq!(cwd, "E:\\OpenSource\\books\\czsc_all\\chan.py");
        let (n2, _) = project_display("", "F--tmp-x");
        assert_eq!(n2, "F--tmp-x");
    }
}

/// 真机冒烟(ignored,本地跑):本机 ~/.claude/projects 存在时,扫描应有输出。
/// CI 无转录目录,自动跳过(projects_root()=None → 断言通过)。
#[test]
#[ignore = "本地真机验证:cargo test -- --ignored scan_real_machine"]
fn scan_real_machine() {
    if projects_root().is_none() {
        return;
    }
    let all = scan_days(8 * 3600);
    assert!(!all.is_empty(), "真实转录目录扫描结果为空!");
    let total: u64 = all.values().map(|p| p.days.values().map(|d| d.input_tokens + d.output_tokens).sum::<u64>()).sum();
    assert!(total > 0, "真实转录总 token 为 0!");
}
