//! 协议定义与统一内部表示。
//!
//! 网关把四种协议(Anthropic / OpenAI Chat / OpenAI Responses / Gemini)的请求
//! 归一化为 `NormalRequest`,拿到上游响应后归一化为 `NormalResponse`,再渲染回
//! 客户端协议。协议相同时可原样透传,不同时才走转换。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 网关支持的协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    /// Anthropic Messages API(`/v1/messages`)。
    Anthropic,
    /// OpenAI Chat Completions(`/v1/chat/completions`)。
    Openai,
    /// OpenAI Responses API(`/v1/responses`)。
    Responses,
    /// Gemini generateContent(`:generateContent` / `:streamGenerateContent`,`alt=sse`)。
    Gemini,
}

impl Protocol {
    /// 从入口路径识别客户端协议。
    pub fn from_path(path: &str) -> Option<Protocol> {
        let p = path.trim_end_matches('/');
        if p.ends_with("/v1/messages") {
            Some(Protocol::Anthropic)
        } else if p.ends_with("/v1/chat/completions") {
            Some(Protocol::Openai)
        } else if p.ends_with("/v1/responses") {
            Some(Protocol::Responses)
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Protocol::Anthropic => "anthropic",
            Protocol::Openai => "openai",
            Protocol::Responses => "responses",
            Protocol::Gemini => "gemini",
        }
    }
}

/// 消息角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// 内容块。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ContentPart {
    /// 纯文本。
    Text {
        text: String,
    },
    /// 思考内容(Anthropic thinking / OpenAI reasoning 摘要)。
    Thinking {
        text: String,
        /// Anthropic 的签名,原样透传以便上游校验。
        signature: Option<String>,
    },
    /// 模型发起的工具调用。
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// 工具执行结果(回传给模型)。
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
    /// 内联图片(base64)。
    Image {
        media_type: String,
        data: String,
    },
}

impl ContentPart {
    pub fn text(t: impl Into<String>) -> Self {
        ContentPart::Text { text: t.into() }
    }
}

/// 工具定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema。
    pub schema: Value,
}

/// 工具选择策略。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum ToolChoice {
    /// 模型自己决定。
    Auto,
    /// 必须调用某个工具(any / required)。
    Any,
    /// 必须调用指定工具。
    Tool(String),
    /// 禁止调用工具。
    None,
}

/// 归一化后的请求。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NormalRequest {
    pub model: String,
    /// system 提示词,可能是多段。
    pub system: Vec<String>,
    pub messages: Vec<NormalMessage>,
    pub tools: Vec<ToolDef>,
    pub tool_choice: ToolChoice,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub stop: Vec<String>,
    pub stream: bool,
    /// 各协议特有、原样透传的字段。
    pub extra: Map<String, Value>,
}

impl Default for ToolChoice {
    fn default() -> Self {
        ToolChoice::Auto
    }
}

/// 归一化后的消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalMessage {
    pub role: Role,
    pub content: Vec<ContentPart>,
}

impl NormalMessage {
    pub fn user_text(t: impl Into<String>) -> Self {
        NormalMessage {
            role: Role::User,
            content: vec![ContentPart::text(t)],
        }
    }
    #[allow(dead_code)]
    pub fn assistant_text(t: impl Into<String>) -> Self {
        NormalMessage {
            role: Role::Assistant,
            content: vec![ContentPart::text(t)],
        }
    }
    /// 把消息里的文本拼起来。
    #[allow(dead_code)]
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 结束原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    StopSequence,
    Refusal,
    Other(String),
}

impl StopReason {
    pub fn as_str(&self) -> &str {
        match self {
            StopReason::EndTurn => "end_turn",
            StopReason::ToolUse => "tool_use",
            StopReason::MaxTokens => "max_tokens",
            StopReason::StopSequence => "stop_sequence",
            StopReason::Refusal => "refusal",
            StopReason::Other(s) => s,
        }
    }
}

/// token 用量。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_read_input_tokens: u32,
    pub cache_write_input_tokens: u32,
}

/// 归一化后的响应。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalResponse {
    pub id: String,
    pub model: String,
    pub content: Vec<ContentPart>,
    pub stop_reason: StopReason,
    pub usage: Usage,
}

/// 流式事件(归一化)。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum StreamEvent {
    /// 文本增量。
    TextDelta { text: String },
    /// 思考增量。
    ThinkingDelta { text: String },
    /// 工具调用开始。
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    /// 工具调用参数增量(原始 JSON 文本片段)。
    ToolCallDelta { index: usize, arguments: String },
    /// 工具调用结束。
    ToolCallEnd { index: usize },
    /// token 用量。
    Usage { usage: Usage },
    /// 结束。
    Done { stop_reason: StopReason },
    /// 上游报错。
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_protocol_from_path() {
        assert_eq!(Protocol::from_path("/v1/messages"), Some(Protocol::Anthropic));
        assert_eq!(
            Protocol::from_path("/v1/chat/completions"),
            Some(Protocol::Openai)
        );
        assert_eq!(Protocol::from_path("/v1/responses"), Some(Protocol::Responses));
        assert_eq!(Protocol::from_path("/nope"), None);
    }
}
