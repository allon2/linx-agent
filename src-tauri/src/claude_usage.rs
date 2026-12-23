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

use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

/// 单个项目的用量聚合。
#[derive(Default, Clone, serde::Serialize)]
pub struct ProjectUsage {
    /// 项目显示名 = cwd 最后一段(如 `notes-web`);cwd 缺失时回退目录名。
    pub project: String,
    /// 项目根目录(完整路径,用于展示与区分同名)。
    pub cwd: String,
    /// 会话数(去重 sessionId)。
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

/// 转录目录:`~/.claude/projects/`。找不到(未装 Claude Code)返回 None。
fn projects_root() -> Option<PathBuf> {
    let home = crate::config::legacy_home_dir();
    let p = home.join(".claude").join("projects");
    p.is_dir().then_some(p)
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
/// 解析失败返回 None(该行跳过时间过滤……不,无时间的行按"在范围内"处理,
/// 避免历史格式变化丢数据)。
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

/// 扫描转录目录,聚合时间范围 [since, until](unix 秒;None = 不限)内的
/// 按项目用量。按总 token 降序。**一个 .jsonl 文件 = 一个会话**(文件级计
/// 会话数;行级 sessionId 全程不变,不必去重)。
pub fn scan_project_usage(since: Option<u64>, until: Option<u64>) -> Vec<ProjectUsage> {
    let Some(root) = projects_root() else {
        return Vec::new();
    };
    let mut acc: HashMap<String, ProjectUsage> = HashMap::new();
    let Ok(dirs) = std::fs::read_dir(&root) else {
        return Vec::new();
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
            // 该文件聚合:项目键(取首个 cwd,缺失回退目录名)+ 会话计数 +
            // 各类 token + 费用。文件读完一次性并入 acc(避免逐行查表)。
            let mut file_cwd = String::new();
            let mut local = ProjectUsage::default();
            let mut counted_session = false;
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(ts) = v.get("timestamp").and_then(|t| t.as_str()) {
                    if let Some(sec) = iso_to_unix(ts) {
                        if since.map(|s| sec < s).unwrap_or(false)
                            || until.map(|u| sec > u).unwrap_or(false)
                        {
                            continue;
                        }
                    }
                }
                if file_cwd.is_empty() {
                    if let Some(cwd) = v.get("cwd").and_then(|c| c.as_str()) {
                        if !cwd.is_empty() {
                            file_cwd = cwd.to_string();
                        }
                    }
                }
                let typ = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match typ {
                    "user" => {
                        if !counted_session {
                            counted_session = true;
                            local.sessions += 1;
                        }
                        if is_user_turn(&v) {
                            local.user_turns += 1;
                        }
                    }
                    "assistant" => {
                        if !counted_session {
                            counted_session = true;
                            local.sessions += 1;
                        }
                        let Some(msg) = v.get("message") else { continue };
                        let Some(mut u) = msg.get("usage").and_then(extract_usage) else {
                            continue;
                        };
                        u.model = msg
                            .get("model")
                            .and_then(|m| m.as_str())
                            .unwrap_or("")
                            .to_string();
                        local.input_tokens += u.input;
                        local.output_tokens += u.output;
                        local.cache_read_tokens += u.cache_read;
                        local.cache_write_tokens += u.cache_write;
                        local.thinking_tokens += u.thinking;
                        if let Some(cost) = estimate_cost(&u) {
                            local.cost_usd = Some(local.cost_usd.unwrap_or(0.0) + cost);
                        }
                    }
                    _ => {}
                }
            }
            // 项目键:文件内 cwd 优先,缺失回退目录名。同键并入 acc。
            let key = if file_cwd.is_empty() { dir_name.clone() } else { file_cwd.clone() };
            let e = acc.entry(key).or_insert_with(|| {
                let (project, cwd) = project_display(&file_cwd, &dir_name);
                ProjectUsage { project, cwd, ..Default::default() }
            });
            e.sessions += local.sessions;
            e.user_turns += local.user_turns;
            e.input_tokens += local.input_tokens;
            e.output_tokens += local.output_tokens;
            e.cache_read_tokens += local.cache_read_tokens;
            e.cache_write_tokens += local.cache_write_tokens;
            e.thinking_tokens += local.thinking_tokens;
            if let Some(c) = local.cost_usd {
                e.cost_usd = Some(e.cost_usd.unwrap_or(0.0) + c);
            }
        }
    }
    let mut list: Vec<ProjectUsage> = acc.into_values().collect();
    list.sort_by(|a, b| {
        let ta = a.input_tokens + a.output_tokens + a.cache_read_tokens + a.cache_write_tokens;
        let tb = b.input_tokens + b.output_tokens + b.cache_read_tokens + b.cache_write_tokens;
        tb.cmp(&ta)
    });
    list
}

/// 估算单行费用。单价口径与 UsageRecord::compute_cost 一致(缓存读按输入
/// 价 1/10、写按 1.25);thinking 已含在 output 内不另计。
fn estimate_cost(u: &LineUse) -> Option<f64> {
    let meta = crate::config::builtin_price(&u.model)?;
    let (pin, pout) = meta;
    Some(
        u.input as f64 / 1e6 * pin
            + u.output as f64 / 1e6 * pout
            + u.cache_read as f64 / 1e6 * pin * 0.1
            + u.cache_write as f64 / 1e6 * pin * 1.25,
    )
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
