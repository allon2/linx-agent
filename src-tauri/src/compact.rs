//! 上下文压缩:请求转发前自动截断过长的对话历史。
//!
//! 对归一化请求(`NormalRequest`)操作,协议无关——四种协议都在入站归一化
//! 之后、出站渲染之前压缩。策略:
//!
//! 1. 估算请求 token 数(粗略:中文约 1 字/token,英文约 4 字符/token);
//! 2. 超过模型上下文窗口的 `threshold`(默认 85%)时触发压缩;
//! 3. 保留 system、第一条用户消息(任务起点)与**最近的消息**;
//! 4. 被截掉的中间消息合并成一条摘要占位(带原消息条数与近似 token 数),
//!    让模型知道中间有内容被压缩;
//! 5. 工具调用/工具结果不单独成摘要——它们随所在消息一起被截掉,
//!    避免出现「tool_use 没有配对 tool_result」导致上游 400。
//!
//! 截断按「消息」为单位:宁少勿错,保证发出的消息序列结构合法
//! (assistant 的 tool_use 与 user 的 tool_result 成对保留或成对丢弃)。

use crate::protocol::{ContentPart, NormalMessage, NormalRequest, Role};

/// 压缩参数。
#[derive(Debug, Clone)]
pub struct CompactOptions {
    /// 触发阈值:估算 token 达到上下文窗口的该比例时压缩(0.0-1.0)。
    pub threshold: f64,
    /// 压缩后最新消息保留的 token 预算占比(相对上下文窗口)。
    pub keep_recent_ratio: f64,
    /// 至少保留最近几条消息(不含第一条用户消息与摘要)。
    pub min_recent: usize,
}

impl Default for CompactOptions {
    fn default() -> Self {
        Self {
            threshold: 0.85,
            keep_recent_ratio: 0.5,
            min_recent: 4,
        }
    }
}

/// 粗略估算文本 token 数:连续 CJK 按约 1 字/token,其余约 4 字符/token。
pub fn estimate_tokens(text: &str) -> u64 {
    let mut cjk: u64 = 0;
    let mut other: u64 = 0;
    for c in text.chars() {
        if ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3000}'..='\u{303F}').contains(&c)
            || ('\u{FF00}'..='\u{FFEF}').contains(&c)
        {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    cjk + other.div_ceil(4)
}

/// 估算一条消息的 token 数(文本部分;图片按固定值计)。
fn message_tokens(m: &NormalMessage) -> u64 {
    let mut t: u64 = 4; // 角色与结构开销
    for p in &m.content {
        match p {
            ContentPart::Text { text } => t += estimate_tokens(text),
            ContentPart::Thinking { text, .. } => t += estimate_tokens(text),
            ContentPart::ToolResult { content, .. } => t += estimate_tokens(content),
            ContentPart::ToolUse { name, input, .. } => {
                t += estimate_tokens(name)
                    + estimate_tokens(&input.to_string());
            }
            ContentPart::Image { .. } => t += 1000, // 图片按约 1k token 计
        }
    }
    t
}

/// 估算整个请求的 token(system + 消息 + 工具定义)。
pub fn request_tokens(req: &NormalRequest) -> u64 {
    let system: u64 = req.system.iter().map(|s| estimate_tokens(s)).sum();
    let messages: u64 = req.messages.iter().map(message_tokens).sum();
    let tools: u64 = req
        .tools
        .iter()
        .map(|t| estimate_tokens(&t.name) + estimate_tokens(&t.description))
        .sum();
    system + messages + tools
}

/// 对请求做上下文压缩。返回 `true` 表示发生了压缩。
///
/// 仅当 `context_window` 已知且估算 token 超过 `threshold * window` 时才动请求。
pub fn compact_request(req: &mut NormalRequest, context_window: u64, opts: &CompactOptions) -> bool {
    if req.messages.len() < 3 {
        return false; // 消息太少,无从压缩。
    }
    // 没有窗口信息时用保守兜底窗口,让「按体大小强制压缩」也能走同一套截断逻辑。
    let effective_window = if context_window == 0 {
        FALLBACK_WINDOW
    } else {
        context_window
    };
    let limit = (effective_window as f64 * opts.threshold) as u64;
    if request_tokens(req) <= limit {
        return false;
    }
    compact_to_budget(req, effective_window, opts)
}

/// 按请求体字节数强制压缩(不看上下文窗口):请求体超过 `body_bytes` 时,
/// 用兜底窗口走同一套截断逻辑,保证发出的请求体回到可控大小。
/// 用于模型未配置 `context_window`、但请求已大到威胁网关/上游缓冲的场景。
pub fn compact_request_forced_by_bytes(
    req: &mut NormalRequest,
    body_bytes: u64,
    opts: &CompactOptions,
) -> bool {
    if body_bytes == 0 || req.messages.len() < 3 {
        return false;
    }
    // 请求体大小 → 保守 token 估算(1 token ≈ 4 字节 JSON),再除以阈值得到
    // 一个「触发窗口」,使体大小超过 body_bytes 时 request_tokens > 阈值*窗口。
    let est_tokens = body_bytes / 4;
    let trigger_window = (est_tokens as f64 / opts.threshold) as u64;
    let limit = (trigger_window as f64 * opts.threshold) as u64;
    if request_tokens(req) <= limit {
        return false;
    }
    compact_to_budget(req, trigger_window, opts)
}

/// 兜底窗口(约 12.8 万 token):模型窗口未知时按此预算截断。
const FALLBACK_WINDOW: u64 = 128_000;

/// 共享的截断实现:把消息压到 `context_window * keep_recent_ratio` 的最近预算内。
/// 调用前须已确认 token 超阈值。
fn compact_to_budget(req: &mut NormalRequest, context_window: u64, opts: &CompactOptions) -> bool {
    let recent_budget = (context_window as f64 * opts.keep_recent_ratio) as u64;

    // 首条消息 = 任务起点,单独保留。
    let first_is_user = req.messages.first().map(|m| m.role) == Some(Role::User);
    let keep_first = if first_is_user { 1 } else { 0 };
    let body = &req.messages[keep_first..];

    // 从尾部向前累积,凑出预算内的最近消息区间。
    let mut acc: u64 = 0;
    let mut keep_from = body.len();
    let mut kept: usize = 0;
    for (i, m) in body.iter().enumerate().rev() {
        let t = message_tokens(m);
        // 消息太大时也保留最近一条,避免整段都是巨型消息时一条不剩。
        if acc + t > recent_budget && kept >= opts.min_recent {
            break;
        }
        acc += t;
        keep_from = i;
        kept += 1;
        if kept >= body.len() {
            break;
        }
    }
    if keep_from == 0 {
        return false; // 最近区间已覆盖全部消息,没有中间段可压缩。
    }
    // 工具配对完整性:keep_from 落在某个 tool_result 序列中间会把
    // 「assistant tool_use 丢了、user tool_result 还在」的断链发给上游。
    // 向前回退,跳过所有以 tool_result 开头的消息,直到普通消息边界。
    while keep_from < body.len()
        && body[keep_from]
            .content
            .iter()
            .any(|p| matches!(p, ContentPart::ToolResult { .. }))
    {
        keep_from -= 1;
        if keep_from == 0 {
            return false; // 退无可退:最近区间已到头,放弃压缩。
        }
    }

    // 统计被压缩区间。
    let dropped = &body[..keep_from];
    let mut dropped_tokens: u64 = 0;
    let mut dropped_texts: Vec<String> = Vec::new();
    for m in dropped {
        dropped_tokens += message_tokens(m);
        // 摘要里带上每条消息的首行文本(截 80 字),帮助模型定位上下文。
        for p in &m.content {
            if let ContentPart::Text { text } = p {
                let first_line = text.lines().next().unwrap_or("").trim().to_string();
                if !first_line.is_empty() {
                    let clipped: String = first_line.chars().take(80).collect();
                    dropped_texts.push(clipped);
                }
            }
        }
    }
    // 摘要最多列 10 条,其余用计数带过。
    let preview = if dropped_texts.len() > 10 {
        let mut head = dropped_texts[..10].to_vec();
        head.push(format!("…(共 {} 条文本)", dropped_texts.len()));
        head.join("\n- ")
    } else {
        dropped_texts.join("\n- ")
    };
    let summary = if preview.is_empty() {
        format!(
            "[上下文已压缩:此前的 {} 条消息(约 {} token)已被省略]",
            dropped.len(),
            dropped_tokens
        )
    } else {
        format!(
            "[上下文已压缩:此前的 {} 条消息(约 {} token)已被省略,内容摘要:\n- {}]",
            dropped.len(),
            dropped_tokens,
            preview
        )
    };

    // 组装新消息序列:第一条(可选)+ 摘要 + 最近区间。
    let mut messages: Vec<NormalMessage> = Vec::new();
    if keep_first == 1 {
        messages.push(req.messages[0].clone());
    }
    messages.push(NormalMessage {
        role: Role::User,
        content: vec![ContentPart::Text { text: summary }],
    });
    messages.extend(body[keep_from..].to_vec());
    req.messages = messages;
    true
}

/// 按上游模型名取该模型是否启用压缩与上下文窗口(见 `Upstream::compact_for`)。
#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::NormalMessage;

    fn req_with_messages(n: usize, chars_per_msg: usize) -> NormalRequest {
        let mut req = NormalRequest::default();
        for i in 0..n {
            req.messages.push(NormalMessage::user_text(format!(
                "消息{i}:{}",
                "x".repeat(chars_per_msg)
            )));
        }
        req
    }

    #[test]
    fn compact_forced_by_bytes_triggers_without_window() {
        // 模拟大请求:800 条 × 8000 字符 ≈ 160 万 token(每条 6 中文 + 2000 token)。
        let mut req = req_with_messages(800, 8000);
        // 5MB 请求体按 1 token≈4 字节换算 ≈ 131 万 token 的强制阈值,160 万超过它。
        assert!(compact_request_forced_by_bytes(&mut req, 5 * 1024 * 1024, &CompactOptions::default()));
        let n = req.messages.len();
        assert!(n < 800, "消息数应减少: {n}");
        // 结构合法:首条保留 + 摘要在第二条。
        assert!(format!("{:?}", req.messages[1].content[0]).contains("上下文已压缩"));
        // 最近消息保留在尾部。
        let last = match &req.messages[n - 1].content[0] {
            ContentPart::Text { text } => text.clone(),
            other => panic!("最后一条应是文本: {other:?}"),
        };
        assert!(last.contains("消息799:"));
    }

    #[test]
    fn compact_forced_by_bytes_skips_small_body() {
        let mut req = req_with_messages(10, 10);
        // 体大小远小于阈值,不压缩。
        assert!(!compact_request_forced_by_bytes(&mut req, 64 * 1024, &CompactOptions::default()));
        assert_eq!(req.messages.len(), 10);
    }

    #[test]
    fn compact_request_without_window_uses_fallback() {
        // window=0 时用兜底窗口 128k:50 条 × 8000 字符 ≈ 10 万 token < 128k*0.85,不触发。
        let mut req = req_with_messages(50, 8000);
        assert!(!compact_request(&mut req, 0, &CompactOptions::default()));
        assert_eq!(req.messages.len(), 50);
        // 200 条 × 8000 字符 ≈ 40 万 token > 128k*0.85,触发。
        let mut big = req_with_messages(200, 8000);
        assert!(compact_request(&mut big, 0, &CompactOptions::default()));
        assert!(big.messages.len() < 200);
    }

    #[test]
    fn estimate_tokens_cjk_vs_ascii() {        // 中文按 1 字/token。
        assert_eq!(estimate_tokens("四个汉字之外"), 6);
        // 英文按 4 字符/token。
        assert_eq!(estimate_tokens("abcdefgh"), 2);
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn compact_skips_small_requests() {
        let mut req = req_with_messages(10, 10);
        // 窗口 100k,估算 token 很小,不压缩。
        assert!(!compact_request(&mut req, 100_000, &CompactOptions::default()));
        assert_eq!(req.messages.len(), 10);
    }

    #[test]
    fn compact_truncates_middle_and_inserts_summary() {
        let mut req = req_with_messages(100, 4000); // 每条约 1000 token,共 10 万。
        // 窗口 2 万:85% 阈值 = 1.7 万,触发压缩;最近保留 50% = 1 万。
        assert!(compact_request(&mut req, 20_000, &CompactOptions::default()));
        let n = req.messages.len();
        assert!(n < 100, "消息数应减少: {n}");
        // 首条保留,第二条是摘要。
        assert!(matches!(
            req.messages[0].content[0],
            ContentPart::Text { .. }
        ));
        let summary = match &req.messages[1].content[0] {
            ContentPart::Text { text } => text.clone(),
            other => panic!("第二条应是摘要: {other:?}"),
        };
        assert!(summary.contains("上下文已压缩"));
        // 最近区间在尾部。
        let last = match &req.messages[n - 1].content[0] {
            ContentPart::Text { text } => text.clone(),
            other => panic!("最后一条应是文本: {other:?}"),
        };
        assert!(last.contains("消息99:"));
    }

    #[test]
    fn compact_never_splits_tool_pair() {
        // assistant(tool_use) + user(tool_result) 相邻时,压缩点不能落在两者中间。
        let mut req = NormalRequest::default();
        req.messages.push(NormalMessage::user_text("任务开始".to_string()));
        for i in 0..40 {
            req.messages.push(NormalMessage::user_text(format!(
                "填充{i}:{}",
                "y".repeat(3000)
            )));
        }
        // 尾部:assistant 发起工具调用,user 回结果。
        req.messages.push(NormalMessage {
            role: Role::Assistant,
            content: vec![ContentPart::ToolUse {
                id: "t1".into(),
                name: "read".into(),
                input: serde_json::json!({"path": "x"}),
            }],
        });
        req.messages.push(NormalMessage {
            role: Role::User,
            content: vec![ContentPart::ToolResult {
                tool_use_id: "t1".into(),
                content: "工具输出".into(),
                is_error: false,
            }],
        });
        req.messages.push(NormalMessage::user_text("继续".to_string()));
        assert!(compact_request(&mut req, 20_000, &CompactOptions::default()));
        // 断言:任意 user 消息的 ToolResult 之前,必有其配对的 assistant ToolUse
        // (即 tool_result 不出现在序列开头且前面是 assistant)。
        for (i, m) in req.messages.iter().enumerate() {
            if m.content
                .iter()
                .any(|p| matches!(p, ContentPart::ToolResult { .. }))
            {
                assert!(i > 0, "tool_result 不能成为首条消息");
                let prev = &req.messages[i - 1];
                assert!(
                    prev.role == Role::Assistant,
                    "tool_result 前一条应是 assistant(配对完整),实际 {i}"
                );
            }
        }
    }
}
