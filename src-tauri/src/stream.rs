//! 流式事件解析与翻译。
//!
//! 上游 SSE → `StreamEvent`(归一化) → 客户端协议 SSE。
//! 每种协议的解析器都维护一个"块状态机",因为工具调用的参数是分片到达的。

use crate::protocol::*;
use serde_json::{json, Value};

// ============================================================
// 解析:上游 SSE → StreamEvent
// ============================================================

/// Anthropic SSE 解析状态机。
pub struct AnthropicStreamParser {
    blocks: Vec<(usize, String, String, String)>, // (index, type, id, name)
    args: Vec<String>,                             // 按 index 累积的参数 JSON
    finished: bool,
    /// 流里是否真的出现过 tool_use 块。上游报 stop_reason=tool_use 但没发过
    /// 工具块时(翻译层 bug 或上游异常),降级为 end_turn,否则客户端
    /// (Claude Code)会去找一个不存在的 tool_use 块而报 "could not be parsed"。
    saw_tool: bool,
}

impl Default for AnthropicStreamParser {
    fn default() -> Self {
        Self {
            blocks: Vec::new(),
            args: Vec::new(),
            finished: false,
            saw_tool: false,
        }
    }
}

impl AnthropicStreamParser {
    /// 处理一个 SSE `data:` 载荷,产出归一化事件。
    pub fn handle(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return out;
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            "message_start" => {
                if let Some(u) = v.pointer("/message/usage") {
                    out.push(StreamEvent::Usage {
                        usage: usage_from_anthropic(u),
                    });
                }
            }
            "content_block_start" => {
                let index = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let btype = v
                    .pointer("/content_block/type")
                    .and_then(Value::as_str)
                    .unwrap_or("text");
                let id = v
                    .pointer("/content_block/id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = v
                    .pointer("/content_block/name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                // 保证索引连续。
                while self.blocks.len() <= index {
                    self.blocks.push((self.blocks.len(), "text".into(), String::new(), String::new()));
                    self.args.push(String::new());
                }
                self.blocks[index] = (index, btype.into(), id.clone(), name.clone());
                if btype == "tool_use" {
                    self.saw_tool = true;
                    out.push(StreamEvent::ToolCallStart {
                        index,
                        id,
                        name,
                    });
                }
            }
            "content_block_delta" => {
                let index = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let d = v.get("delta").cloned().unwrap_or(Value::Null);
                let dtype = d.get("type").and_then(Value::as_str).unwrap_or("");
                match dtype {
                    "text_delta" => {
                        if let Some(t) = d.get("text").and_then(Value::as_str) {
                            out.push(StreamEvent::TextDelta { text: t.into() });
                        }
                    }
                    "thinking_delta" => {
                        if let Some(t) = d.get("thinking").and_then(Value::as_str) {
                            out.push(StreamEvent::ThinkingDelta { text: t.into() });
                        }
                    }
                    "input_json_delta" => {
                        if let Some(p) = d.get("partial_json").and_then(Value::as_str) {
                            while self.args.len() <= index {
                                self.args.push(String::new());
                            }
                            self.args[index].push_str(p);
                            out.push(StreamEvent::ToolCallDelta {
                                index,
                                arguments: p.into(),
                            });
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if self
                    .blocks
                    .get(index)
                    .map(|b| b.1 == "tool_use")
                    .unwrap_or(false)
                {
                    out.push(StreamEvent::ToolCallEnd { index });
                }
            }
            "message_delta" => {
                if let Some(u) = v.get("usage") {
                    out.push(StreamEvent::Usage {
                        usage: usage_from_anthropic(u),
                    });
                }
                if let Some(sr) = v.get("delta").and_then(|d| d.get("stop_reason")).and_then(Value::as_str) {
                    let mut stop = anthropic_stop(sr);
                    // 上游声称有工具调用但流里从未出现过 tool_use 块:降级为 end_turn,
                    // 避免客户端拿到「stop_reason=tool_use 却无 tool_use 块」的响应。
                    if stop == StopReason::ToolUse && !self.saw_tool {
                        stop = StopReason::EndTurn;
                    }
                    out.push(StreamEvent::Done {
                        stop_reason: stop,
                    });
                    self.finished = true;
                }
            }
            "message_stop" => {
                if !self.finished {
                    out.push(StreamEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    });
                    self.finished = true;
                }
            }
            "error" => {
                let msg = v
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("上游错误");
                out.push(StreamEvent::Error { message: msg.into() });
            }
            _ => {}
        }
        out
    }
}

fn anthropic_stop(s: &str) -> StopReason {
    match s {
        "tool_use" => StopReason::ToolUse,
        "max_tokens" => StopReason::MaxTokens,
        "stop_sequence" => StopReason::StopSequence,
        "refusal" => StopReason::Refusal,
        other => StopReason::Other(other.into()),
    }
}

/// Anthropic usage → 归一化 usage。
pub fn usage_from_anthropic(u: &Value) -> Usage {
    Usage {
        input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
        output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
        cache_read_input_tokens: u
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write_input_tokens: u
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    }
}

/// OpenAI Chat SSE 解析状态机。
pub struct OpenaiStreamParser {
    tool_ids: Vec<String>,
    tool_names: Vec<String>,
    tool_args: Vec<String>,
    started: bool,
    done: bool,
}

impl Default for OpenaiStreamParser {
    fn default() -> Self {
        Self {
            tool_ids: Vec::new(),
            tool_names: Vec::new(),
            tool_args: Vec::new(),
            started: false,
            done: false,
        }
    }
}

impl OpenaiStreamParser {
    pub fn handle(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return out;
        };
        if let Some(err) = v.get("error") {
            out.push(StreamEvent::Error {
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("上游错误")
                    .into(),
            });
            return out;
        }
        if !self.started {
            self.started = true;
            out.push(StreamEvent::ToolCallStart {
                index: 0,
                id: String::new(),
                name: String::new(),
            });
            // 该事件仅用于标记"助手消息开始",渲染时忽略空 tool_call_start。
        }
        let choice = v
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .cloned()
            .unwrap_or(Value::Null);
        let delta = choice.get("delta");
        if let Some(rc) = delta.and_then(|d| d.get("reasoning_content")).and_then(Value::as_str) {
            if !rc.is_empty() {
                out.push(StreamEvent::ThinkingDelta { text: rc.into() });
            }
        }
        if let Some(t) = delta.and_then(|d| d.get("content")).and_then(Value::as_str) {
            if !t.is_empty() {
                out.push(StreamEvent::TextDelta { text: t.into() });
            }
        }
        if let Some(calls) = delta.and_then(|d| d.get("tool_calls")).and_then(Value::as_array) {
            for c in calls {
                let idx = c.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                while self.tool_ids.len() <= idx {
                    self.tool_ids.push(String::new());
                    self.tool_names.push(String::new());
                    self.tool_args.push(String::new());
                }
                let had_start = !self.tool_names[idx].is_empty();
                if let Some(id) = c.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        self.tool_ids[idx] = id.to_string();
                    }
                }
                if let Some(name) = c.pointer("/function/name").and_then(Value::as_str) {
                    if !name.is_empty() {
                        self.tool_names[idx] = name.to_string();
                    }
                }
                if !had_start && !self.tool_names[idx].is_empty() {
                    out.push(StreamEvent::ToolCallStart {
                        index: idx,
                        id: self.tool_ids[idx].clone(),
                        name: self.tool_names[idx].clone(),
                    });
                }
                if let Some(args) = c.pointer("/function/arguments").and_then(Value::as_str) {
                    if !args.is_empty() {
                        self.tool_args[idx].push_str(args);
                        out.push(StreamEvent::ToolCallDelta {
                            index: idx,
                            arguments: args.into(),
                        });
                    }
                }
            }
        }
        if let Some(u) = v.get("usage") {
            if u.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                out.push(StreamEvent::Usage {
                    usage: Usage {
                        input_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
                        output_tokens: u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
                        // OpenAI 风格的缓存命中(prompt_tokens_details.cached_tokens)
                        // → Anthropic 语义的 cache_read,供用量统计计半价/零价与
                        // Claude Code 客户端透传(上游不报时为 0,无副作用)。
                        cache_read_input_tokens: u
                            .get("prompt_tokens_details")
                            .and_then(|d| d.get("cached_tokens"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32,
                        ..Default::default()
                    },
                });
            }
        }
        if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
            // 流里真的看到过工具调用(名字非空)才算 has_tool;上游 finish_reason
            // 报 tool_calls 却没发过工具 delta 时,不能让客户端拿到空 tool_use。
            let has_tool = self.tool_names.iter().any(|n| !n.is_empty());
            out.push(StreamEvent::Done {
                stop_reason: openai_finish(fr, has_tool),
            });
            self.done = true;
        }
        out
    }
}

fn openai_finish(finish: &str, has_tool: bool) -> StopReason {
    match finish {
        "length" => StopReason::MaxTokens,
        "tool_calls" | "function_call" => {
            if has_tool {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            }
        }
        "content_filter" => StopReason::Refusal,
        "stop" | "end_turn" => {
            if has_tool {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            }
        }
        other => StopReason::Other(other.into()),
    }
}

/// OpenAI Responses SSE 解析状态机。
pub struct ResponsesStreamParser {
    tool_ids: Vec<String>,
    tool_names: Vec<String>,
    tool_args: Vec<String>,
    done: bool,
}

impl Default for ResponsesStreamParser {
    fn default() -> Self {
        Self {
            tool_ids: Vec::new(),
            tool_names: Vec::new(),
            tool_args: Vec::new(),
            done: false,
        }
    }
}

impl ResponsesStreamParser {
    pub fn handle(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return out;
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            "response.output_text.delta" => {
                if let Some(t) = v.get("delta").and_then(Value::as_str) {
                    out.push(StreamEvent::TextDelta { text: t.into() });
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(t) = v.get("delta").and_then(Value::as_str) {
                    out.push(StreamEvent::ThinkingDelta { text: t.into() });
                }
            }
            "response.output_item.added" => {
                if v.get("item").and_then(|i| i.get("type")).and_then(Value::as_str) == Some("function_call") {
                    let idx = self.tool_names.len();
                    self.tool_ids.push(
                        v.pointer("/item/call_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    );
                    self.tool_names.push(
                        v.pointer("/item/name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    );
                    self.tool_args.push(String::new());
                    out.push(StreamEvent::ToolCallStart {
                        index: idx,
                        id: self.tool_ids[idx].clone(),
                        name: self.tool_names[idx].clone(),
                    });
                }
            }
            "response.function_call_arguments.delta" => {
                let idx = v
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                let d = v.get("delta").and_then(Value::as_str).unwrap_or("");
                if !d.is_empty() {
                    while self.tool_args.len() <= idx {
                        self.tool_ids.push(String::new());
                        self.tool_names.push(String::new());
                        self.tool_args.push(String::new());
                    }
                    self.tool_args[idx].push_str(d);
                    out.push(StreamEvent::ToolCallDelta {
                        index: idx,
                        arguments: d.into(),
                    });
                }
            }
            "response.completed" => {
                if let Some(u) = v.pointer("/response/usage") {
                    out.push(StreamEvent::Usage {
                        usage: Usage {
                            input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
                            output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
                            ..Default::default()
                        },
                    });
                }
                // 只看真正拿到过名字的工具;空名条目(只收到参数增量)不算。
                let has_tool = self.tool_names.iter().any(|n| !n.is_empty());
                out.push(StreamEvent::Done {
                    stop_reason: if has_tool { StopReason::ToolUse } else { StopReason::EndTurn },
                });
                self.done = true;
            }
            "response.failed" | "error" => {
                let msg = v
                    .pointer("/response/error/message")
                    .or_else(|| v.pointer("/error/message"))
                    .and_then(Value::as_str)
                    .unwrap_or("上游错误");
                out.push(StreamEvent::Error { message: msg.into() });
            }
            _ => {}
        }
        out
    }
}

/// Gemini SSE 解析状态机。
pub struct GeminiStreamParser {
    done: bool,
}

impl Default for GeminiStreamParser {
    fn default() -> Self {
        Self { done: false }
    }
}

impl GeminiStreamParser {
    pub fn handle(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return out;
        };
        if let Some(err) = v.get("error") {
            out.push(StreamEvent::Error {
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("上游错误")
                    .into(),
            });
            return out;
        }
        if let Some(cands) = v.get("candidates").and_then(Value::as_array) {
            if let Some(c) = cands.first() {
                if let Some(ps) = c.get("content").and_then(|x| x.get("parts")).and_then(Value::as_array) {
                    for p in ps {
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            if p.get("thought").and_then(Value::as_bool) == Some(true) {
                                out.push(StreamEvent::ThinkingDelta { text: t.into() });
                            } else {
                                out.push(StreamEvent::TextDelta { text: t.into() });
                            }
                        } else if let Some(f) = p.get("functionCall") {
                            let idx = out.len();
                            out.push(StreamEvent::ToolCallStart {
                                index: idx,
                                id: format!(
                                    "call_{}",
                                    f.get("name").and_then(Value::as_str).unwrap_or_default()
                                ),
                                name: f.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                            });
                            let args = f.get("args").cloned().unwrap_or_else(|| json!({}));
                            out.push(StreamEvent::ToolCallDelta {
                                index: idx,
                                arguments: args.to_string(),
                            });
                            out.push(StreamEvent::ToolCallEnd { index: idx });
                        }
                    }
                }
                if let Some(fr) = c.get("finishReason").and_then(Value::as_str) {
                    out.push(StreamEvent::Done {
                        stop_reason: match fr {
                            "MAX_TOKENS" => StopReason::MaxTokens,
                            "SAFETY" | "PROHIBITED_CONTENT" => StopReason::Refusal,
                            _ => StopReason::EndTurn,
                        },
                    });
                    self.done = true;
                }
            }
        }
        if let Some(um) = v.get("usageMetadata") {
            // Gemini 末帧 usageMetadata 与 finishReason 同帧,但解析器在 candidates
            // 分支已先产出 Done——Usage 必须排到 Done 之前,否则(流水线暂扣 Done
            // 的情况下)同一批事件里 Done 会吞掉收尾前的 usage 合并时机。
            // 稳妥起见把 Usage 事件移到本批输出最前面。
            let usage_ev = StreamEvent::Usage {
                usage: Usage {
                    input_tokens: um.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0) as u32,
                    output_tokens: um.get("candidatesTokenCount").and_then(Value::as_u64).unwrap_or(0) as u32,
                    // Gemini 上游缓存命中(cachedContentTokenCount)→ cache_read。
                    cache_read_input_tokens: um
                        .get("cachedContentTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32,
                    ..Default::default()
                },
            };
            out.insert(0, usage_ev);
        }
        out
    }
}

// ============================================================
// 渲染:StreamEvent → 客户端协议 SSE
// ============================================================

/// 渲染器状态:把归一化事件转成某协议的 SSE 帧。
pub struct Renderer {
    pub protocol: Protocol,
    pub model: String,
    /// 消息 id。
    pub id: String,
    /// 客户端协议下已发出的工具调用序号 → 协议内索引。
    pub tool_slots: Vec<Option<usize>>,
    /// Responses 协议:工具调用序号 → (call_id, name, 累积 arguments, 协议内 slot)。
    /// Done 时用来给每个 function_call 项发配对的 output_item.done。
    pub responses_tools: Vec<(String, String, String, usize)>,
    /// 是否已经发过 message_start / role。
    pub started: bool,
    /// Responses 协议:是否已经发过 message 项的 output_item.added。
    pub msg_item_opened: bool,
    /// Responses 协议:累积的文本(收尾时作为 output_text.done 的 text)。
    pub responses_text: String,
    /// OpenAI/Anthropic 需要在结束时闭合。
    pub usage: Usage,
    pub stop_reason: StopReason,
    /// Anthropic 客户端协议:已发出 content_block_start 且尚未 stop 的块。
    /// 键 = 协议内索引。值为 "text" | "thinking" | "tool_use"。
    /// 用于:发 delta 前自动补 start;收尾时补齐所有缺失的 content_block_stop。
    open_blocks: std::collections::BTreeMap<usize, &'static str>,
    /// Gemini 客户端协议:累积的工具调用(索引 → (call_id, name, args 文本))。
    /// Gemini 流式没有 functionCall 增量语义,官方是一次性发完整调用——
    /// 攒到 Done 时统一发,避免半截 functionCall 让客户端解析失败。
    gemini_tools: std::collections::BTreeMap<usize, (String, String, String)>,
    /// 工具定义(按 schema 修复模型输出的参数类型)。空 = 不修复。
    pub tools: Vec<ToolDef>,
    /// 流式客户端(Anthropic/OpenAI/Responses)按工具序号缓冲的参数片段
    /// (索引 → (工具名, args 文本)):参数收齐后合并、按 schema 修复类型,
    /// 再一次性发给客户端——分片直通就没有修复时机。
    tool_args_buf: std::collections::BTreeMap<usize, (String, String)>,
}

impl Renderer {
    pub fn new(protocol: Protocol, model: &str, id: &str) -> Self {
        Self {
            protocol,
            model: model.to_string(),
            id: id.to_string(),
            tool_slots: Vec::new(),
            responses_tools: Vec::new(),
            started: false,
            msg_item_opened: false,
            responses_text: String::new(),
            usage: Usage::default(),
            stop_reason: StopReason::EndTurn,
            open_blocks: Default::default(),
            gemini_tools: Default::default(),
            tools: Vec::new(),
            tool_args_buf: Default::default(),
        }
    }

    /// 设置工具定义(用于按 schema 修复流式工具参数类型)。
    pub fn set_tools(&mut self, tools: Vec<ToolDef>) {
        self.tools = tools;
    }

    /// 合并 usage 而非覆盖:上游分段上报(Anthropic message_start 带 input、
    /// message_delta 只带 output),直接赋值会把已收到的字段清零。
    /// OpenAI 的末尾 usage chunk 是全量的,字段全非零,同样成立。
    pub fn merge_usage(&mut self, u: &Usage) {
        if u.input_tokens > 0 {
            self.usage.input_tokens = u.input_tokens;
        }
        if u.output_tokens > 0 {
            self.usage.output_tokens = u.output_tokens;
        }
        if u.cache_read_input_tokens > 0 {
            self.usage.cache_read_input_tokens = u.cache_read_input_tokens;
        }
        if u.cache_write_input_tokens > 0 {
            self.usage.cache_write_input_tokens = u.cache_write_input_tokens;
        }
    }

    /// 缓冲的参数片段收齐后:合并、按工具 schema 修复类型,再一次性发给客户端。
    /// 流式协议的参数是分片到达、客户端重组的——分片直通就没有修复时机。
    /// 解析失败(半截 JSON)时原样发,别吞参数;缓冲条目取出即删,不会重复发。
    fn flush_tool_args(&mut self, index: usize, out: &mut Vec<String>) {
        let Some((name, text)) = self.tool_args_buf.remove(&index) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let fixed = match serde_json::from_str::<Value>(&text) {
            Ok(mut v) => {
                if let Some(def) = self.tools.iter().find(|t| t.name == name) {
                    crate::translate::coerce_tool_args(&def.schema, &mut v);
                }
                v.to_string()
            }
            Err(_) => text,
        };
        match self.protocol {
            Protocol::Anthropic => {
                let slot = self.slot(index);
                out.push(sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": slot,
                        "delta": {"type": "input_json_delta", "partial_json": fixed},
                    }),
                ));
            }
            Protocol::Openai => {
                let slot = self.slot(index);
                out.push(self.openai_chunk(
                    json!({"tool_calls": [{"index": slot, "function": {"arguments": fixed}}]}),
                    None,
                ));
            }
            Protocol::Responses => {
                let slot = self.slot(index);
                // 同步 responses_tools 里累积的 arguments,收尾 .done 与 completed 带修复后的值。
                if let Some(t) = self.responses_tools.get_mut(index) {
                    t.2 = fixed.clone();
                }
                let item_id = format!(
                    "fc_{}",
                    self.responses_tools.get(index).map(|t| t.0.as_str()).unwrap_or("")
                );
                out.push(sse(
                    "response.function_call_arguments.delta",
                    &json!({
                        "type": "response.function_call_arguments.delta",
                        "output_index": slot,
                        "item_id": item_id,
                        "delta": fixed,
                    }),
                ));
            }
            Protocol::Gemini => {
                // Gemini 客户端走 render_gemini 的 gemini_tools 累积,不经这里;
                // 万一有残留,塞回去保证 Done 时能发出去。
                if let Some(t) = self.gemini_tools.get_mut(&index) {
                    t.2 = fixed;
                }
            }
        }
    }

    /// 冲刷所有仍在缓冲的参数(Done/Error 收尾用)。
    fn flush_all_tool_args(&mut self, out: &mut Vec<String>) {
        let indexes: Vec<usize> = self.tool_args_buf.keys().copied().collect();
        for i in indexes {
            self.flush_tool_args(i, out);
        }
    }

    /// 把归一化事件转成 SSE 帧列表(每项是完整的 `event: x\ndata: {...}\n\n`)。
    pub fn render(&mut self, ev: &StreamEvent) -> Vec<String> {
        match self.protocol {
            Protocol::Anthropic => self.render_anthropic(ev),
            Protocol::Openai => self.render_openai(ev),
            Protocol::Responses => self.render_responses(ev),
            Protocol::Gemini => self.render_gemini(ev),
        }
    }

    fn render_anthropic(&mut self, ev: &StreamEvent) -> Vec<String> {
        let mut out = Vec::new();
        // 先收下 usage 再决定是否发 message_start:上游 message_start 自带
        // usage(Anthropic→Anthropic 首事件就是它),让给客户端的 message_start
        // 带真实 input_tokens 而不是 0。
        if let StreamEvent::Usage { usage } = ev {
            self.merge_usage(usage);
        }
        if !self.started {
            self.started = true;
            out.push(sse(
                "message_start",
                &json!({
                    "type": "message_start",
                    "message": {
                        "id": self.id,
                        "type": "message",
                        "role": "assistant",
                        "model": self.model,
                        "content": [],
                        "stop_reason": Value::Null,
                        "stop_sequence": Value::Null,
                        "usage": {
                            "input_tokens": self.usage.input_tokens,
                            "output_tokens": self.usage.output_tokens,
                        },
                    }
                }),
            ));
        }
        // 发 text/thinking delta 前确保 index 0 的块已 start;
        // 收尾/切工具块前闭合已打开的块。
        let ensure_text_open = |out: &mut Vec<String>,
                                open: &mut std::collections::BTreeMap<usize, &'static str>| {
            if !open.contains_key(&0) {
                open.insert(0, "text");
                out.push(sse(
                    "content_block_start",
                    &json!({
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": {"type": "text", "text": ""},
                    }),
                ));
            }
        };
        let close_block =
            |out: &mut Vec<String>,
             open: &mut std::collections::BTreeMap<usize, &'static str>,
             slot: usize| {
                if open.remove(&slot).is_some() {
                    out.push(sse(
                        "content_block_stop",
                        &json!({"type": "content_block_stop", "index": slot}),
                    ));
                }
            };
        match ev {
            StreamEvent::TextDelta { text } => {
                // 已打开的工具块与文本互斥:工具块打开期间来的文本,先把仍在缓冲的
                // 工具参数冲掉(delta 落在 start/stop 之间),再关工具块另开文本槽。
                // 注意 tool_args_buf 以事件序号为键,open_blocks 以槽位为键,须换算。
                let buffered: Vec<usize> = self.tool_args_buf.keys().copied().collect();
                for i in buffered {
                    let s = self.slot(i);
                    if self.open_blocks.get(&s) == Some(&"tool_use") {
                        self.flush_tool_args(i, &mut out);
                    }
                }
                let tool_open: Vec<usize> = self
                    .open_blocks
                    .iter()
                    .filter(|(i, t)| **i != 0 && **t == "tool_use")
                    .map(|(i, _)| *i)
                    .collect();
                for slot in tool_open {
                    close_block(&mut out, &mut self.open_blocks, slot);
                }
                ensure_text_open(&mut out, &mut self.open_blocks);
                out.push(sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": {"type": "text_delta", "text": text},
                    }),
                ));
            }
            StreamEvent::ThinkingDelta { text } => {
                ensure_text_open(&mut out, &mut self.open_blocks);
                out.push(sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": {"type": "thinking_delta", "thinking": text},
                    }),
                ));
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                // 跳过解析器发的空起始事件(仅标记消息开始)。
                if id.is_empty() && name.is_empty() {
                    return out;
                }
                let slot = self.slot(*index);
                // 新工具块开始:先把仍在缓冲的旧工具参数冲掉(此刻旧块还开着,
                // delta 落在 start/stop 之间;否则关块后再发 delta 就是坏流),
                // 再闭合文本块与之前的工具块(同一时间只开一个块)。
                // 注意:tool_args_buf 以事件序号为键,open_blocks 以槽位为键
                // (Anthropic 槽位避开 0),两个键空间不同,须先换算再冲刷。
                {
                    let buffered: Vec<usize> = self.tool_args_buf.keys().copied().collect();
                    for i in buffered {
                        let s = self.slot(i);
                        if self.open_blocks.get(&s) == Some(&"tool_use") {
                            self.flush_tool_args(i, &mut out);
                        }
                    }
                }
                let to_close: Vec<usize> = self.open_blocks.keys().copied().collect();
                for s in to_close {
                    close_block(&mut out, &mut self.open_blocks, s);
                }
                self.open_blocks.insert(slot, "tool_use");
                // 记下工具名,参数收齐后按 schema 修复类型(见 flush_tool_args)。
                if let Some(e) = self.tool_args_buf.get_mut(index) {
                    e.0 = name.clone();
                } else {
                    self.tool_args_buf
                        .insert(*index, (name.clone(), String::new()));
                }
                out.push(sse(
                    "content_block_start",
                    &json!({
                        "type": "content_block_start",
                        "index": slot,
                        "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}},
                    }),
                ));
            }
            StreamEvent::ToolCallDelta { index, arguments } => {
                // 缓冲参数分片:收齐后合并修复再发(见 flush_tool_args)。
                let e = self
                    .tool_args_buf
                    .entry(*index)
                    .or_insert_with(|| (String::new(), String::new()));
                e.1.push_str(arguments);
            }
            StreamEvent::ToolCallEnd { index } => {
                self.flush_tool_args(*index, &mut out);
                let slot = self.slot(*index);
                close_block(&mut out, &mut self.open_blocks, slot);
            }
            StreamEvent::Usage { usage } => {
                self.merge_usage(usage);
            }
            StreamEvent::Done { stop_reason } => {
                self.stop_reason = stop_reason.clone();
                // 收尾前把仍在缓冲的参数修复后发出(上游可能不发 ToolCallEnd)。
                self.flush_all_tool_args(&mut out);
                // 补齐所有未闭合的 content_block(上游解析器可能不发 ToolCallEnd)。
                let to_close: Vec<usize> = self.open_blocks.keys().copied().collect();
                for s in to_close {
                    close_block(&mut out, &mut self.open_blocks, s);
                }
                out.push(sse(
                    "message_delta",
                    &json!({
                        "type": "message_delta",
                        "delta": {"stop_reason": stop_reason.as_str(), "stop_sequence": Value::Null},
                        "usage": {
                            "input_tokens": self.usage.input_tokens,
                            "output_tokens": self.usage.output_tokens,
                            "cache_read_input_tokens": self.usage.cache_read_input_tokens,
                        },
                    }),
                ));
                out.push(sse("message_stop", &json!({"type": "message_stop"})));
            }
            StreamEvent::Error { message } => {
                self.flush_all_tool_args(&mut out);
                let to_close: Vec<usize> = self.open_blocks.keys().copied().collect();
                for s in to_close {
                    close_block(&mut out, &mut self.open_blocks, s);
                }
                out.push(sse(
                    "error",
                    &json!({"type": "error", "error": {"type": "api_error", "message": message}}),
                ));
            }
        }
        out
    }

    fn render_openai(&mut self, ev: &StreamEvent) -> Vec<String> {
        let mut out = Vec::new();
        match ev {
            StreamEvent::TextDelta { text } => {
                out.push(self.openai_chunk(json!({"content": text}), None));
            }
            StreamEvent::ThinkingDelta { text } => {
                out.push(self.openai_chunk(json!({"reasoning_content": text}), None));
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                // 解析器发的空起始事件仅用于标记"助手消息开始",不发空的 tool_calls。
                if id.is_empty() && name.is_empty() {
                    return out;
                }
                let slot = self.slot(*index);
                // 记下工具名,参数收齐后按 schema 修复类型(见 flush_tool_args)。
                if let Some(e) = self.tool_args_buf.get_mut(index) {
                    e.0 = name.clone();
                } else {
                    self.tool_args_buf
                        .insert(*index, (name.clone(), String::new()));
                }
                out.push(self.openai_chunk(
                    json!({
                        "tool_calls": [{
                            "index": slot,
                            "id": id,
                            "type": "function",
                            "function": {"name": name, "arguments": ""},
                        }]
                    }),
                    None,
                ));
            }
            StreamEvent::ToolCallDelta { index, arguments } => {
                // 缓冲参数分片:收齐后合并修复再发(见 flush_tool_args)。
                let e = self
                    .tool_args_buf
                    .entry(*index)
                    .or_insert_with(|| (String::new(), String::new()));
                e.1.push_str(arguments);
            }
            StreamEvent::ToolCallEnd { index } => {
                self.flush_tool_args(*index, &mut out);
            }
            StreamEvent::Usage { usage } => {
                // 只更新状态,不发帧:Gemini 上游每个 chunk 都带 usageMetadata,
                // 逐帧透发会给 OpenAI 客户端发一串 usage chunk。usage 统一在
                // Done 收尾时插到 finish chunk 之后(OpenAI 规范位置)。
                self.merge_usage(usage);
            }
            StreamEvent::Done { stop_reason } => {
                self.stop_reason = stop_reason.clone();
                // 收尾前把仍在缓冲的参数修复后发出(上游可能不发 ToolCallEnd)。
                self.flush_all_tool_args(&mut out);
                let finish = match stop_reason {
                    StopReason::ToolUse => "tool_calls",
                    StopReason::MaxTokens => "length",
                    StopReason::Refusal => "content_filter",
                    _ => "stop",
                };
                out.push(self.openai_chunk(json!({}), Some(finish)));
                // usage chunk:OpenAI 规范里排 finish 之后、choices 为空。
                // 只有真拿到 usage 才发(全零不发,避免客户端当 0 计费)。
                if self.usage.input_tokens > 0 || self.usage.output_tokens > 0 {
                    let u = &self.usage;
                    // cached_tokens:上游(经归一化 cache_read)有缓存命中才带,
                    // 让 OpenAI 客户端按缓存价计费;全零结构保持极简不扰动旧客户端。
                    let details = if u.cache_read_input_tokens > 0 {
                        json!({"cached_tokens": u.cache_read_input_tokens})
                    } else {
                        Value::Null
                    };
                    out.push(sse(
                        "",
                        &json!({
                            "id": self.id,
                            "object": "chat.completion.chunk",
                            "created": 0,
                            "model": self.model,
                            "choices": [],
                            "usage": {
                                "prompt_tokens": u.input_tokens,
                                "completion_tokens": u.output_tokens,
                                "total_tokens": u.input_tokens + u.output_tokens,
                                "prompt_tokens_details": details,
                            },
                        }),
                    ));
                }
                // OpenAI 流式以 [DONE] 结尾,部分客户端(如 openai SDK)靠它收流。
                out.push(sse("", &json!("[DONE]")));
            }
            StreamEvent::Error { message } => {
                self.flush_all_tool_args(&mut out);
                out.push(sse(
                    "",
                    &json!({"error": {"message": message, "type": "upstream_error"}}),
                ));
            }
        }
        out
    }

    fn openai_chunk(&self, delta: Value, finish: Option<&str>) -> String {
        let mut d = delta;
        if let Some(obj) = d.as_object_mut() {
            obj.entry("role").or_insert_with(|| json!("assistant"));
        }
        let choice = if let Some(f) = finish {
            json!({"index": 0, "delta": d, "finish_reason": f})
        } else {
            json!({"index": 0, "delta": d, "finish_reason": Value::Null})
        };
        sse(
            "",
            &json!({
                "id": self.id,
                "object": "chat.completion.chunk",
                "created": 0,
                "model": self.model,
                "choices": [choice],
            }),
        )
    }

    fn render_responses(&mut self, ev: &StreamEvent) -> Vec<String> {
        let mut out = Vec::new();
        // Codex 等客户端要求事件有完整序列:先 response.created,
        // 文本/思考输出前要有 message 项的 output_item.added + content_part.added。
        if !self.started {
            self.started = true;
            let rid = self.id.clone();
            out.push(sse(
                "response.created",
                &json!({
                    "type": "response.created",
                    "response": {
                        "id": rid,
                        "object": "response",
                        "status": "in_progress",
                        "model": self.model,
                        "output": [],
                    },
                }),
            ));
        }
        match ev {
            StreamEvent::TextDelta { text } => {
                self.responses_text.push_str(text);
                if !self.msg_item_opened {
                    self.msg_item_opened = true;
                    out.push(sse(
                        "response.output_item.added",
                        &json!({
                            "type": "response.output_item.added",
                            "output_index": 0,
                            "item": {
                                "type": "message",
                                "id": self.id,
                                "role": "assistant",
                                "status": "in_progress",
                                "content": [],
                            },
                        }),
                    ));
                    out.push(sse(
                        "response.content_part.added",
                        &json!({
                            "type": "response.content_part.added",
                            "item_id": self.id,
                            "output_index": 0,
                            "content_index": 0,
                            "part": {"type": "output_text", "text": "", "annotations": []},
                        }),
                    ));
                }
                out.push(sse(
                    "response.output_text.delta",
                    &json!({
                        "type": "response.output_text.delta",
                        "item_id": self.id,
                        "output_index": 0,
                        "content_index": 0,
                        "delta": text,
                    }),
                ));
            }
            StreamEvent::ThinkingDelta { text } => {
                out.push(sse(
                    "response.reasoning_summary_text.delta",
                    &json!({
                        "type": "response.reasoning_summary_text.delta",
                        "item_id": self.id,
                        "output_index": 0,
                        "summary_index": 0,
                        "delta": text,
                    }),
                ));
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                // 跳过解析器发的空起始事件(id/name 都空,仅标记消息开始)。
                if id.is_empty() && name.is_empty() {
                    return out;
                }
                let slot = self.slot(*index);
                while self.responses_tools.len() <= *index {
                    self.responses_tools.push((String::new(), String::new(), String::new(), 0));
                }
                self.responses_tools[*index] = (id.clone(), name.clone(), String::new(), slot);
                // 记下工具名,参数收齐后按 schema 修复类型(见 flush_tool_args)。
                if let Some(e) = self.tool_args_buf.get_mut(index) {
                    e.0 = name.clone();
                } else {
                    self.tool_args_buf
                        .insert(*index, (name.clone(), String::new()));
                }
                out.push(sse(
                    "response.output_item.added",
                    &json!({
                        "type": "response.output_item.added",
                        "output_index": slot,
                        "item": {
                            "type": "function_call",
                            "id": format!("fc_{id}"),
                            "call_id": id,
                            "name": name,
                            "arguments": "",
                            "status": "in_progress",
                        },
                    }),
                ));
            }
            StreamEvent::ToolCallDelta { index, arguments } => {
                // 缓冲参数分片:收齐后合并修复再发(见 flush_tool_args)。
                let e = self
                    .tool_args_buf
                    .entry(*index)
                    .or_insert_with(|| (String::new(), String::new()));
                e.1.push_str(arguments);
            }
            StreamEvent::ToolCallEnd { index } => {
                self.flush_tool_args(*index, &mut out);
            }
            StreamEvent::Usage { usage } => {
                self.usage = usage.clone();
            }
            StreamEvent::Done { stop_reason } => {
                self.stop_reason = stop_reason.clone();
                // 收尾前把仍在缓冲的参数修复后发出(上游可能不发 ToolCallEnd)。
                self.flush_all_tool_args(&mut out);
                // 闭合已打开的 message 项(与开头的 output_item.added / content_part.added 配对)。
                if self.msg_item_opened {
                    let text = self.responses_text.clone();
                    out.push(sse(
                        "response.output_text.done",
                        &json!({
                            "type": "response.output_text.done",
                            "item_id": self.id,
                            "output_index": 0,
                            "content_index": 0,
                            "text": text,
                        }),
                    ));
                    out.push(sse(
                        "response.content_part.done",
                        &json!({
                            "type": "response.content_part.done",
                            "item_id": self.id,
                            "output_index": 0,
                            "content_index": 0,
                            "part": {"type": "output_text", "text": text, "annotations": []},
                        }),
                    ));
                    out.push(sse(
                        "response.output_item.done",
                        &json!({
                            "type": "response.output_item.done",
                            "output_index": 0,
                            "item": {
                                "type": "message",
                                "id": self.id,
                                "role": "assistant",
                                "status": "completed",
                                "content": [{"type": "output_text", "text": text, "annotations": []}],
                            },
                        }),
                    ));
                }
                // 闭合已打开的 function_call 项:codex 只认 output_item.done,
                // 缺了它收不到完整工具调用,不会执行工具也不显示任何输出。
                for (call_id, name, arguments, slot) in self.responses_tools.iter() {
                    if call_id.is_empty() {
                        continue;
                    }
                    out.push(sse(
                        "response.function_call_arguments.done",
                        &json!({
                            "type": "response.function_call_arguments.done",
                            "item_id": format!("fc_{call_id}"),
                            "output_index": slot,
                            "arguments": arguments,
                        }),
                    ));
                    out.push(sse(
                        "response.output_item.done",
                        &json!({
                            "type": "response.output_item.done",
                            "output_index": slot,
                            "item": {
                                "type": "function_call",
                                "id": format!("fc_{call_id}"),
                                "call_id": call_id,
                                "name": name,
                                "arguments": arguments,
                                "status": "completed",
                            },
                        }),
                    ));
                }
                let completed_output: Vec<Value> = {
                    let mut items = Vec::new();
                    if self.msg_item_opened {
                        items.push(json!({
                            "type": "message",
                            "id": self.id,
                            "role": "assistant",
                            "status": "completed",
                            "content": [{"type": "output_text", "text": self.responses_text.clone(), "annotations": []}],
                        }));
                    }
                    for (call_id, name, arguments, _) in self.responses_tools.iter() {
                        if call_id.is_empty() {
                            continue;
                        }
                        items.push(json!({
                            "type": "function_call",
                            "id": format!("fc_{call_id}"),
                            "call_id": call_id,
                            "name": name,
                            "arguments": arguments,
                            "status": "completed",
                        }));
                    }
                    items
                };
                out.push(sse(
                    "response.completed",
                    &json!({
                        "type": "response.completed",
                        "response": {
                            "id": self.id,
                            "object": "response",
                            "model": self.model,
                            "status": "completed",
                            "output": completed_output,
                            "usage": {
                                "input_tokens": self.usage.input_tokens,
                                "output_tokens": self.usage.output_tokens,
                                "total_tokens": self.usage.input_tokens + self.usage.output_tokens,
                            },
                        },
                    }),
                ));
            }
            StreamEvent::Error { message } => {
                self.flush_all_tool_args(&mut out);
                out.push(sse(
                    "error",
                    &json!({"type": "error", "message": message}),
                ));
            }
        }
        out
    }

    fn render_gemini(&mut self, ev: &StreamEvent) -> Vec<String> {
        let mut out = Vec::new();
        match ev {
            StreamEvent::TextDelta { text } => {
                out.push(sse(
                    "",
                    &json!({"candidates": [{"content": {"role": "model", "parts": [{"text": text}]}}]}),
                ));
            }
            StreamEvent::ThinkingDelta { text } => {
                out.push(sse(
                    "",
                    &json!({"candidates": [{"content": {"role": "model", "parts": [{"text": text, "thought": true}]}}]}),
                ));
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                // 空起始事件(仅标记"助手消息开始")不发帧;真起始也只登记累积——
                // Gemini 流式没有 functionCall 增量语义,提前发 args:{} 空壳会让
                // 客户端(agy)把空调用当真调用执行一遍,报 invalid arguments。
                if id.is_empty() && name.is_empty() {
                    return out;
                }
                self.gemini_tools
                    .insert(*index, (id.clone(), name.clone(), String::new()));
            }
            StreamEvent::ToolCallDelta { index, arguments } => {
                // Gemini 没有增量 functionCall:只累积参数,Done 时一次性发完整调用。
                if let Some(t) = self.gemini_tools.get_mut(index) {
                    t.2.push_str(arguments);
                }
            }
            StreamEvent::ToolCallEnd { .. } => {}
            StreamEvent::Usage { usage } => {
                self.usage = usage.clone();
            }
            StreamEvent::Done { stop_reason } => {
                self.stop_reason = stop_reason.clone();
                // 先补发所有完整 functionCall(Gemini 一次带全 name+args)。
                // 之前渲染成"空壳 start + args 碎片",agy 解析失败反复重试同一条消息。
                let indexes: Vec<usize> = self.gemini_tools.keys().copied().collect();
                for idx in indexes {
                    // 先取出克隆再调 self.slot,避免同时可变/不可变借用。
                    let (id, name, args_text) = match self.gemini_tools.get(&idx) {
                        Some(t) => t.clone(),
                        None => continue,
                    };
                    let mut args: Value =
                        serde_json::from_str(&args_text).unwrap_or_else(|_| json!({}));
                    // 按 schema 修复 string 化的数值/布尔/对象参数。
                    if let Some(def) = self.tools.iter().find(|t| t.name == name) {
                        crate::translate::coerce_tool_args(&def.schema, &mut args);
                    }
                    let slot = self.slot(idx);
                    out.push(sse(
                        "",
                        &json!({
                            "candidates": [{
                                "content": {"role": "model", "parts": [
                                    {"functionCall": {"id": id, "name": name, "args": args}}
                                ]},
                                "index": slot,
                            }]
                        }),
                    ));
                }
                self.gemini_tools.clear();
                out.push(sse(
                    "",
                    &json!({
                        "candidates": [{
                            "content": {"role": "model", "parts": []},
                            "finishReason": match stop_reason {
                                StopReason::MaxTokens => "MAX_TOKENS",
                                StopReason::Refusal => "SAFETY",
                                _ => "STOP",
                            },
                        }],
                        "usageMetadata": {
                            "promptTokenCount": self.usage.input_tokens,
                            "candidatesTokenCount": self.usage.output_tokens,
                            "totalTokenCount": self.usage.input_tokens + self.usage.output_tokens,
                            "cachedContentTokenCount": self.usage.cache_read_input_tokens,
                        },
                    }),
                ));
            }
            StreamEvent::Error { message } => {
                out.push(sse("", &json!({"error": {"message": message}})));
            }
        }
        out
    }

    /// 分配(或复用)某个工具调用在客户端协议下的索引。
    fn slot(&mut self, index: usize) -> usize {
        while self.tool_slots.len() <= index {
            self.tool_slots.push(None);
        }
        if self.tool_slots[index].is_none() {
            // Anthropic 的 content block 索引需要避开文本块 0。
            let next = if self.protocol == Protocol::Anthropic {
                1 + self.tool_slots.iter().filter(|s| s.is_some()).count()
            } else {
                self.tool_slots.iter().filter(|s| s.is_some()).count()
            };
            self.tool_slots[index] = Some(next);
        }
        self.tool_slots[index].unwrap()
    }
}

/// 流式解析器包装。
enum StreamParser {
    Anthropic(AnthropicStreamParser),
    Openai(OpenaiStreamParser),
    Responses(ResponsesStreamParser),
    Gemini(GeminiStreamParser),
}

impl StreamParser {
    fn new(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Anthropic => StreamParser::Anthropic(AnthropicStreamParser::default()),
            Protocol::Openai => StreamParser::Openai(OpenaiStreamParser::default()),
            Protocol::Responses => StreamParser::Responses(ResponsesStreamParser::default()),
            Protocol::Gemini => StreamParser::Gemini(GeminiStreamParser::default()),
        }
    }

    fn handle(&mut self, data: &str) -> Vec<StreamEvent> {
        match self {
            StreamParser::Anthropic(p) => p.handle(data),
            StreamParser::Openai(p) => p.handle(data),
            StreamParser::Responses(p) => p.handle(data),
            StreamParser::Gemini(p) => p.handle(data),
        }
    }
}

/// 上游 SSE 帧 → 归一化事件 → 客户端 SSE 帧的完整流水线(翻译路径流式用)。
///
/// Done 事件暂扣到最后:OpenAI 带 `stream_options.include_usage` 时独立
/// usage chunk 排在 finish chunk 之后,Gemini 的 usageMetadata 与 finishReason
/// 同帧但解析器先产出 Done——立即收尾就丢 usage。先把所有帧消费完收全
/// usage(渲染器内合并),最后再渲染 Done 收尾。上游没发 Done(断流)时补
/// end_turn 收尾。
pub fn translate_stream_frames(
    upstream_protocol: Protocol,
    client_protocol: Protocol,
    model: &str,
    id: &str,
    frames: &[String],
    tools: Vec<ToolDef>,
) -> Vec<String> {
    let mut parser = StreamParser::new(upstream_protocol);
    let mut renderer = Renderer::new(client_protocol, model, id);
    renderer.set_tools(tools);
    let mut out: Vec<String> = Vec::new();
    let mut done_ev: Option<StreamEvent> = None;
    for frame in frames {
        for ev in parser.handle(frame) {
            match ev {
                StreamEvent::Done { .. } => done_ev = Some(ev),
                other => {
                    let is_error = matches!(other, StreamEvent::Error { .. });
                    out.extend(renderer.render(&other));
                    // 上游报错即止:后续帧不再消费,错误帧已发给客户端。
                    if is_error {
                        return out;
                    }
                }
            }
        }
    }
    let final_ev = done_ev.unwrap_or(StreamEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    out.extend(renderer.render(&final_ev));
    out
}

/// 拼一个 SSE 帧。
pub fn sse(event: &str, data: &Value) -> String {
    let mut s = String::new();
    if !event.is_empty() {
        s.push_str("event: ");
        s.push_str(event);
        s.push('\n');
    }
    s.push_str("data: ");
    s.push_str(&data.to_string());
    s.push_str("\n\n");
    s
}

// ============================================================
// 非流式响应渲染:NormalResponse → 客户端协议
// ============================================================

/// 归一化响应 → Anthropic 响应体。
pub fn normal_to_anthropic_response(r: &NormalResponse) -> Value {
    json!({
        "id": r.id,
        "type": "message",
        "role": "assistant",
        "model": r.model,
        "content": r.content.iter().map(crate::translate::part_to_anthropic).collect::<Vec<_>>(),
        "stop_reason": r.stop_reason.as_str(),
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": r.usage.input_tokens,
            "output_tokens": r.usage.output_tokens,
            "cache_read_input_tokens": r.usage.cache_read_input_tokens,
            "cache_creation_input_tokens": r.usage.cache_write_input_tokens,
        }
    })
}

/// 归一化响应 → OpenAI Chat 响应体。
pub fn normal_to_openai_response(r: &NormalResponse) -> Value {
    let text = r
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let reasoning = r
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::Thinking { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let tool_calls: Vec<Value> = r
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolUse { id, name, input } => Some(json!({
                "id": id,
                "type": "function",
                "function": {"name": name, "arguments": input.to_string()},
            })),
            _ => None,
        })
        .collect();
    let mut message = json!({"role": "assistant", "content": text});
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    let finish = match r.stop_reason {
        StopReason::ToolUse => "tool_calls",
        StopReason::MaxTokens => "length",
        StopReason::Refusal => "content_filter",
        _ => "stop",
    };
    // cached_tokens:归一化 cache_read > 0 才带(上游有缓存命中),
    // OpenAI 客户端据此按缓存价计费;无命中保持 null(不扰动旧客户端)。
    let cached = if r.usage.cache_read_input_tokens > 0 {
        json!({"cached_tokens": r.usage.cache_read_input_tokens})
    } else {
        Value::Null
    };
    json!({
        "id": r.id,
        "object": "chat.completion",
        "created": 0,
        "model": r.model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish,
            "logprobs": Value::Null,
        }],
        "usage": {
            "prompt_tokens": r.usage.input_tokens,
            "completion_tokens": r.usage.output_tokens,
            "total_tokens": r.usage.input_tokens + r.usage.output_tokens,
            "prompt_tokens_details": cached,
        }
    })
}

/// 归一化响应 → OpenAI Responses 响应体。
pub fn normal_to_responses_response(r: &NormalResponse) -> Value {
    let mut output: Vec<Value> = Vec::new();
    let text = r
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !text.is_empty() {
        output.push(json!({
            "type": "message",
            "id": format!("msg_{}", r.id),
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": text, "annotations": []}],
        }));
    }
    for p in &r.content {
        if let ContentPart::ToolUse { id, name, input } = p {
            output.push(json!({
                "type": "function_call",
                "id": format!("fc_{id}"),
                "call_id": id,
                "name": name,
                "arguments": input.to_string(),
                "status": "completed",
            }));
        }
    }
    json!({
        "id": r.id,
        "object": "response",
        "created_at": 0,
        "status": "completed",
        "model": r.model,
        "output": output,
        "usage": {
            "input_tokens": r.usage.input_tokens,
            "output_tokens": r.usage.output_tokens,
            "total_tokens": r.usage.input_tokens + r.usage.output_tokens,
            // OpenAI Responses 规范的缓存命中字段(有命中才带)。
            "input_tokens_details": if r.usage.cache_read_input_tokens > 0 {
                json!({"cached_tokens": r.usage.cache_read_input_tokens})
            } else {
                Value::Null
            },
        }
    })
}

/// 归一化响应 → Gemini 响应体。
pub fn normal_to_gemini_response(r: &NormalResponse) -> Value {
    let mut parts: Vec<Value> = Vec::new();
    for p in &r.content {
        match p {
            ContentPart::Text { text } => parts.push(json!({"text": text})),
            ContentPart::Thinking { text, .. } => {
                parts.push(json!({"text": text, "thought": true}))
            }
            ContentPart::ToolUse { id, name, input } => {
                parts.push(json!({"functionCall": {"id": id, "name": name, "args": input}}))
            }
            _ => {}
        }
    }
    json!({
        "candidates": [{
            "content": {"role": "model", "parts": parts},
            "finishReason": match r.stop_reason {
                StopReason::MaxTokens => "MAX_TOKENS",
                StopReason::Refusal => "SAFETY",
                _ => "STOP",
            },
            "index": 0,
        }],
        "usageMetadata": {
            "promptTokenCount": r.usage.input_tokens,
            "candidatesTokenCount": r.usage.output_tokens,
            "totalTokenCount": r.usage.input_tokens + r.usage.output_tokens,
            // Gemini 规范的缓存命中字段(有命中才带,0 不带避免老客户端误读)。
            "cachedContentTokenCount": if r.usage.cache_read_input_tokens > 0 {
                json!(r.usage.cache_read_input_tokens)
            } else {
                json!(0)
            },
        },
        "responseId": r.id,
        "modelVersion": r.model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_stream_usage_chunk_after_finish_is_captured() {
        // stream_options.include_usage 生效时 OpenAI 上游在 finish chunk 之后
        // 发独立 usage chunk(choices 为空)。渲染端 Done 收尾序列必须带上它:
        // finish chunk → usage chunk(choices=[]) → [DONE]。
        let frames = translate_stream_frames(
            Protocol::Openai,
            Protocol::Openai,
            "m",
            "id",
            &[
                r#"{"choices":[{"delta":{"role":"assistant","content":"hi"},"index":0}]}"#.into(),
                r#"{"choices":[{"delta":{},"finish_reason":"stop","index":0}]}"#.into(),
                r#"{"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7,"total_tokens":18}}"#.into(),
            ],
            Vec::new(),
        );
        let all = frames.join("");
        // usage 数值必须出现在流里(此前 Done 即收尾,末尾 usage chunk 被丢弃)。
        assert!(all.contains(r#""prompt_tokens":11"#), "usage 应透出: {all}");
        assert!(all.contains(r#""completion_tokens":7"#));
        // usage chunk 在 finish 之后、choices 为空;[DONE] 收尾。
        let finish_pos = all.find(r#""finish_reason":"stop""#).unwrap();
        let usage_pos = all.find(r#""prompt_tokens":11"#).unwrap();
        assert!(usage_pos > finish_pos, "usage chunk 应在 finish 之后");
        let usage_line = frames
            .iter()
            .find(|f| f.contains(r#""prompt_tokens":11"#))
            .unwrap();
        assert!(usage_line.contains(r#""choices":[]"#));
        assert!(all.contains("[DONE]"));
    }

    #[test]
    fn openai_stream_without_usage_omits_usage_chunk() {
        // 上游没回 usage(如未带 include_usage 的旧路径):不发全零 usage chunk。
        let frames = translate_stream_frames(
            Protocol::Openai,
            Protocol::Openai,
            "m",
            "id",
            &[
                r#"{"choices":[{"delta":{"content":"hi"},"index":0}]}"#.into(),
                r#"{"choices":[{"delta":{},"finish_reason":"stop","index":0}]}"#.into(),
            ],
            Vec::new(),
        );
        let all = frames.join("");
        assert!(!all.contains("prompt_tokens"), "无 usage 不应发 usage chunk: {all}");
        assert!(all.contains("[DONE]"));
    }

    #[test]
    fn openai_upstream_cached_tokens_become_cache_read() {
        // OpenAI 上游的 prompt_tokens_details.cached_tokens → 归一化 cache_read,
        // Anthropic 客户端看到 cache_read_input_tokens、OpenAI 客户端看到
        // prompt_tokens_details.cached_tokens(双向透传,2026-12-31)。
        let frames = translate_stream_frames(
            Protocol::Openai,
            Protocol::Anthropic,
            "m",
            "id",
            &[
                r#"{"choices":[{"delta":{"content":"hi"},"index":0}]}"#.into(),
                r#"{"choices":[{"delta":{},"finish_reason":"stop","index":0}]}"#.into(),
                r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":90}}}"#.into(),
            ],
            Vec::new(),
        );
        let all = frames.join("");
        assert!(
            all.contains(r#""cache_read_input_tokens":90"#),
            "cached_tokens 应转成 cache_read_input_tokens: {all}"
        );
        // OpenAI 客户端方向:usage chunk 里回填 prompt_tokens_details.cached_tokens。
        let frames2 = translate_stream_frames(
            Protocol::Openai,
            Protocol::Openai,
            "m",
            "id",
            &[
                r#"{"choices":[{"delta":{"content":"hi"},"index":0}]}"#.into(),
                r#"{"choices":[{"delta":{},"finish_reason":"stop","index":0}]}"#.into(),
                r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":90}}}"#.into(),
            ],
            Vec::new(),
        );
        let all2 = frames2.join("");
        assert!(
            all2.contains(r#""cached_tokens":90"#),
            "OpenAI 客户端应看到 cached_tokens: {all2}"
        );
    }

    #[test]
    fn anthropic_stream_usage_input_not_lost_from_message_delta() {
        // Anthropic 客户端:上游 message_start 带 input_tokens、message_delta 只带
        // output_tokens——合并后收尾 usage 必须两者都在(此前 input 被覆盖成 0)。
        let frames = translate_stream_frames(
            Protocol::Anthropic,
            Protocol::Anthropic,
            "m",
            "id",
            &[
                r#"{"type":"message_start","message":{"usage":{"input_tokens":33,"output_tokens":0}}}"#.into(),
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#.into(),
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#.into(),
                r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}"#.into(),
            ],
            Vec::new(),
        );
        let all = frames.join("");
        // message_delta.usage 应带 input+output。
        let delta_line = frames
            .iter()
            .find(|f| f.contains("message_delta"))
            .unwrap();
        assert!(delta_line.contains(r#""input_tokens":33"#), "input_tokens 不应丢失: {all}");
        assert!(delta_line.contains(r#""output_tokens":5"#));
    }

    #[test]
    fn anthropic_stream_message_start_carries_upstream_input_tokens() {
        // Anthropic→Anthropic:上游首帧 message_start 自带真实 input_tokens,
        // 给客户端的 message_start 也应带(此前硬编码 0)。
        let frames = translate_stream_frames(
            Protocol::Anthropic,
            Protocol::Anthropic,
            "m",
            "id",
            &[
                r#"{"type":"message_start","message":{"usage":{"input_tokens":99,"output_tokens":0}}}"#.into(),
            ],
            Vec::new(),
        );
        let start_line = frames
            .iter()
            .find(|f| f.contains("message_start"))
            .unwrap();
        assert!(start_line.contains(r#""input_tokens":99"#), "message_start 应带真实 input: {start_line}");
    }

    #[test]
    fn gemini_stream_final_frame_usage_reaches_openai_client() {
        // Gemini 上游末帧 usageMetadata 与 finishReason 同帧:
        // 转成 OpenAI 客户端时收尾 usage chunk 必须带数值(此前 Done 先产出、
        // usage 全零被丢弃)。
        let frames = translate_stream_frames(
            Protocol::Gemini,
            Protocol::Openai,
            "m",
            "id",
            &[
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"hi"}]},"index":0}]}"#.into(),
                r#"{"candidates":[{"content":{"role":"model","parts":[]},"finishReason":"STOP","index":0}],"usageMetadata":{"promptTokenCount":44,"candidatesTokenCount":6,"totalTokenCount":50}}"#.into(),
            ],
            Vec::new(),
        );
        let all = frames.join("");
        assert!(all.contains(r#""prompt_tokens":44"#), "Gemini usage 应透出: {all}");
        assert!(all.contains(r#""completion_tokens":6"#));
        assert!(all.contains("[DONE]"));
    }

    #[test]
    fn gemini_renderer_skips_empty_tool_start_and_emits_full_call_at_done() {
        // 复现 agy "invalid arguments"/反复重试:
        // OpenAI 上游先发一个空 ToolCallStart(仅标记消息开始),随后才是真工具调用。
        // Gemini 渲染此前 1) 把空起始渲染成 functionCall{name:"",args:{}} → agy 当真调用执行;
        // 2) 真起始也立刻发 functionCall{args:{}} 空壳 + Done 时再发完整帧 → 同一调用被执行两遍;
        // 3) 把增量 args 渲染成一条条半截 functionCall → 客户端解析失败。
        // 正确行为:起始只登记不发帧;完整 functionCall(name+全量 args)在 Done 时一次性发。
        let mut r = Renderer::new(Protocol::Gemini, "m", "id");
        let frames = r.render(&StreamEvent::ToolCallStart {
            index: 0,
            id: String::new(),
            name: String::new(),
        });
        assert!(frames.is_empty(), "空起始事件不应给 Gemini 客户端发任何帧");

        // 真起始也只登记——不发 args:{} 空壳(否则客户端把空调用执行一遍)。
        let frames = r.render(&StreamEvent::ToolCallStart {
            index: 1,
            id: "call_1".into(),
            name: "Bash".into(),
        });
        assert!(frames.is_empty(), "真起始也不应立刻发 functionCall 空壳");

        let delta_frames = r.render(&StreamEvent::ToolCallDelta {
            index: 1,
            arguments: r#"{"command":"ls"}"#.into(),
        });
        assert!(
            !delta_frames.iter().any(|f| f.contains("functionCall")),
            "args 增量阶段不应发半截 functionCall"
        );
        let done_frames = r.render(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse,
        });
        let calls: Vec<&String> = done_frames.iter().filter(|f| f.contains("functionCall")).collect();
        assert_eq!(calls.len(), 1, "Done 时恰好发一次完整 functionCall");
        let call_frame = calls[0];
        assert!(call_frame.contains("\"name\":\"Bash\""));
        assert!(call_frame.contains("\"args\":{\"command\":\"ls\"}"));
        // 收尾帧带 finishReason。
        assert!(done_frames.last().unwrap().contains("finishReason"));
    }

    #[test]
    fn gemini_renderer_done_coerces_stringified_int_args() {
        // 复现 agy "invalid arguments: at '/WaitMsBeforeAsync': got string, want integer":
        // csii glm-5.3-flash 在 agy 上下文里把整型参数发成字符串,网关按 schema
        // 修复后再发给客户端。
        let mut r = Renderer::new(Protocol::Gemini, "m", "id");
        r.set_tools(vec![ToolDef {
            name: "RunCommand".into(),
            description: String::new(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "CommandLine": {"type": "string"},
                    "WaitMsBeforeAsync": {"type": "integer"},
                }
            }),
        }]);
        r.render(&StreamEvent::ToolCallStart {
            index: 1,
            id: "call_1".into(),
            name: "RunCommand".into(),
        });
        r.render(&StreamEvent::ToolCallDelta {
            index: 1,
            arguments: r#"{"CommandLine":"echo hi","WaitMsBeforeAsync":"10000"}"#.into(),
        });
        let done_frames = r.render(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse,
        });
        let call = done_frames
            .iter()
            .find(|f| f.contains("functionCall"))
            .expect("Done 时应发完整 functionCall");
        assert!(call.contains(r#""WaitMsBeforeAsync":10000"#), "字符串整数应修回数值: {call}");
        assert!(call.contains(r#""CommandLine":"echo hi""#));
    }

    #[test]
    fn openai_stream_args_coerced_and_flushed_at_end() {
        // Anthropic 客户端 + OpenAI 上游:参数分片到达,收齐后合并、修复再发——
        // 修复后的 input_json_delta 必须恰好一个片段且带正确类型。
        let mut p = OpenaiStreamParser::default();
        let mut events = Vec::new();
        for chunk in [
            r#"{"choices":[{"delta":{"role":"assistant"},"index":0}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"RunCommand","arguments":"{\"WaitMsBeforeAsync\":"}}]},"index":0}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"10000\"}"}}]},"index":0,"finish_reason":"tool_calls"}]}"#,
        ] {
            events.extend(p.handle(chunk));
        }
        let mut r = Renderer::new(Protocol::Anthropic, "m", "id");
        r.set_tools(vec![ToolDef {
            name: "RunCommand".into(),
            description: String::new(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {"WaitMsBeforeAsync": {"type": "integer"}}
            }),
        }]);
        let mut all = String::new();
        for e in &events {
            for f in r.render(e) {
                all.push_str(&f);
            }
        }
        let deltas: Vec<&str> = all
            .lines()
            .filter(|l| l.starts_with("data:") && l.contains("input_json_delta"))
            .map(|l| l.strip_prefix("data: ").unwrap_or(l))
            .collect();
        assert_eq!(deltas.len(), 1, "参数应合并成一次 delta: {all}");
        assert!(
            deltas[0].contains(r#"WaitMsBeforeAsync\":10000"#),
            "字符串整数应修回数值: {}",
            deltas[0]
        );
        // start/stop 仍然配对。
        let starts = all.matches("\"type\":\"content_block_start\"").count();
        let stops = all.matches("\"type\":\"content_block_stop\"").count();
        assert!(starts >= 1 && starts == stops);
    }

    #[test]
    fn anthropic_two_tool_calls_delta_never_after_stop() {
        // 复现 Claude Code "The response stream was malformed":
        // 参数缓冲后,第二个 ToolCallStart 会先关掉第一个工具块,而第一个工具的
        // 参数在 ToolCallEnd 才冲刷——delta 落在 content_block_stop 之后就是坏流。
        // 正确顺序:开新块前先把旧块缓冲的参数冲掉(delta),再关旧块(stop)。
        let mut p = OpenaiStreamParser::default();
        let mut events = Vec::new();
        for chunk in [
            r#"{"choices":[{"delta":{"role":"assistant"},"index":0}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_0","function":{"name":"Read","arguments":"{\"path\":\"a\"}"}}]},"index":0}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_1","function":{"name":"Grep","arguments":"{\"q\":\"b\"}"}}]},"index":0}]}"#,
            r#"{"choices":[{"delta":{},"index":0,"finish_reason":"tool_calls"}]}"#,
        ] {
            events.extend(p.handle(chunk));
        }
        let mut r = Renderer::new(Protocol::Anthropic, "m", "id");
        let mut all = String::new();
        for e in &events {
            for f in r.render(e) {
                all.push_str(&f);
            }
        }
        // 逐帧校验:input_json_delta 必须落在本块 start 之后、stop 之前(按 index 配对)。
        let mut open: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for line in all.lines() {
            if !line.starts_with("data:") {
                continue;
            }
            let idx_of = || -> Option<usize> {
                let rest = line.split("\"index\":").nth(1)?;
                let n: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                n.parse().ok()
            };
            if line.contains("content_block_start") {
                open.insert(idx_of().expect("start 带 index"));
            } else if line.contains("input_json_delta") {
                let i = idx_of().expect("delta 带 index");
                assert!(open.contains(&i), "delta(块 {i})落在了 start 之前: {all}");
            } else if line.contains("content_block_stop") {
                let i = idx_of().expect("stop 带 index");
                assert!(open.remove(&i), "stop(块 {i})没有配对的 start: {all}");
            }
        }
        // 修复后的参数确实发了出来(两个调用都有;帧内 JSON 转义,引号带反斜杠)。
        assert!(all.contains("path"));
        assert!(all.contains(r#"\"q\""#), "第二个工具参数应发出: {all}");
    }

    #[test]
    fn anthropic_stream_tool_call() {
        let mut p = AnthropicStreamParser::default();
        let evs = p.handle(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"read"}}"#,
        );
        assert!(matches!(evs[0], StreamEvent::ToolCallStart { .. }));
        let evs = p.handle(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}"#,
        );
        assert!(matches!(evs[0], StreamEvent::ToolCallDelta { .. }));
    }

    #[test]
    fn renders_anthropic_sse() {
        let mut r = Renderer::new(Protocol::Anthropic, "claude-opus-5-5", "msg_1");
        let frames = r.render(&StreamEvent::TextDelta { text: "hi".into() });
        assert!(frames[0].contains("message_start"));
        // text delta 前自动补 content_block_start(索引 0)。
        assert!(frames[1].contains("\"type\":\"content_block_start\""));
        assert!(frames[1].contains("\"type\":\"text\""));
        assert!(frames[2].contains("text_delta"));
        let frames = r.render(&StreamEvent::Done {
            stop_reason: StopReason::EndTurn,
        });
        // 收尾时闭合文本块,再发 message_delta / message_stop。
        assert!(frames[0].contains("content_block_stop"));
        assert!(frames[1].contains("message_delta"));
        assert!(frames[2].contains("message_stop"));
    }

    #[test]
    fn openai_tool_stream_to_anthropic_sse_pairs_block_start_stop() {
        // 复现 Claude Code "tool call could not be parsed":
        // OpenAI 上游纯工具调用流(不发 ToolCallEnd)转 Anthropic SSE 时,
        // 每个 content_block_start 必须有配对的 content_block_stop,
        // text/thinking delta 之前必须有 content_block_start。
        let mut p = OpenaiStreamParser::default();
        let mut events = Vec::new();
        for chunk in [
            r#"{"choices":[{"delta":{"role":"assistant"},"index":0]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"Bash","arguments":"{\"com"}}]},"index":0}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"mand\":\"ls\"}"}}]},"index":0,"finish_reason":"tool_calls"}]}"#,
        ] {
            events.extend(p.handle(chunk));
        }
        let mut r = Renderer::new(Protocol::Anthropic, "m", "id");
        let mut all = String::new();
        for e in &events {
            for f in r.render(e) {
                all.push_str(&f);
            }
        }
        let starts = all.matches("\"type\":\"content_block_start\"").count();
        let stops = all.matches("\"type\":\"content_block_stop\"").count();
        assert!(starts >= 1, "应有工具块 start");
        assert_eq!(starts, stops, "start/stop 必须配对,否则客户端解析失败");
        // 工具块的 input_json_delta 必须夹在 start 和 stop 之间。
        let tool_start = all.find("\"name\":\"Bash\"").unwrap();
        let first_delta = all.find("input_json_delta").unwrap();
        let tool_stop = all.rfind("\"type\":\"content_block_stop\"").unwrap();
        assert!(tool_start < first_delta && first_delta < tool_stop);
    }

    #[test]
    fn openai_stream_to_anthropic_sse() {
        let mut p = OpenaiStreamParser::default();
        let evs = p.handle(
            r#"{"choices":[{"delta":{"content":"hello"},"index":0}]}"#,
        );
        let mut r = Renderer::new(Protocol::Anthropic, "m", "id");
        let mut all = String::new();
        for e in evs {
            for f in r.render(&e) {
                all.push_str(&f);
            }
        }
        assert!(all.contains("text_delta"));
        assert!(all.contains("hello"));
        // 空起始事件(仅标记消息开始)不应产生空的 content_block_start。
        assert!(!all.contains("\"content_block\":{\"type\":\"tool_use\",\"id\":\"\",\"name\":\"\"}"));
    }

    #[test]
    fn renders_responses_sse_item_sequence() {
        // Codex 等客户端要求 output_text.delta 之前有
        // response.created → output_item.added → content_part.added。
        let mut r = Renderer::new(Protocol::Responses, "m", "msg_1");
        let mut all = String::new();
        for f in r.render(&StreamEvent::TextDelta { text: "hi".into() }) {
            all.push_str(&f);
        }
        for f in r.render(&StreamEvent::Done {
            stop_reason: StopReason::EndTurn,
        }) {
            all.push_str(&f);
        }
        assert!(all.contains("response.created"));
        assert!(all.contains("response.output_item.added"));
        assert!(all.contains("response.content_part.added"));
        assert!(all.contains("response.output_text.delta"));
        // 收尾事件与开头配对,且带累积文本。
        assert!(all.contains("response.output_text.done"));
        assert!(all.contains("response.output_item.done"));
        assert!(all.contains("response.completed"));
        // output_text.done 里应带实际文本(取 data: 行,不是 event: 行)。
        let done_line = all
            .lines()
            .find(|l| l.starts_with("data:") && l.contains("response.output_text.done"))
            .unwrap();
        assert!(done_line.contains("\"text\":\"hi\""));
    }

    #[test]
    fn openai_marker_event_not_emitted_as_tool_call() {
        // OpenAI 解析器的首个 chunk 只产生"消息开始"标记事件,
        // 渲染成 OpenAI 客户端协议时不应发出空的 tool_calls delta。
        let mut p = OpenaiStreamParser::default();
        let evs = p.handle(r#"{"choices":[{"delta":{"role":"assistant"},"index":0}]}"#);
        assert_eq!(evs.len(), 1);
        let mut r = Renderer::new(Protocol::Openai, "m", "id");
        let frames = r.render(&evs[0]);
        assert!(frames.is_empty() || !frames.iter().any(|f| f.contains("tool_calls")));
    }

    #[test]
    fn responses_stream_closes_function_call_items() {
        // codex 只认 output_item.done 才执行工具调用:每个 function_call 项
        // 必须有配对的 output_item.added → arguments.delta → output_item.done,
        // 且 delta 的 item_id 与 start 一致(都用 fc_{call_id}),completed 带 output。
        let mut r = Renderer::new(Protocol::Responses, "m", "msg_1");
        let mut all = String::new();
        for f in r.render(&StreamEvent::ToolCallStart {
            index: 0,
            id: "call_x".into(),
            name: "shell".into(),
        }) {
            all.push_str(&f);
        }
        for f in r.render(&StreamEvent::ToolCallDelta {
            index: 0,
            arguments: r#"{"command":["ls"]}"#.into(),
        }) {
            all.push_str(&f);
        }
        for f in r.render(&StreamEvent::ToolCallEnd { index: 0 }) {
            all.push_str(&f);
        }
        for f in r.render(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse,
        }) {
            all.push_str(&f);
        }
        assert!(all.contains("response.output_item.added"));
        assert!(all.contains("response.function_call_arguments.delta"));
        // 关键:工具调用项必须闭合,arguments 完整。
        assert!(all.contains("response.function_call_arguments.done"));
        let done = all
            .lines()
            .find(|l| l.starts_with("data:") && l.contains("response.output_item.done"))
            .expect("function_call 项必须有 output_item.done");
        assert!(done.contains("\"type\":\"function_call\""));
        assert!(done.contains("call_x"));
        assert!(done.contains("shell"));
        assert!(done.contains(r#"{\"command\":[\"ls\"]}"#));
        assert!(done.contains("\"status\":\"completed\""));
        // arguments.delta 的 item_id 应与 added 事件的 id 一致(fc_call_x)。
        let delta = all
            .lines()
            .find(|l| l.starts_with("data:") && l.contains("response.function_call_arguments.delta"))
            .unwrap();
        assert!(delta.contains("\"item_id\":\"fc_call_x\""));
        // response.completed 的 output 里也要有 function_call 项。
        let completed = all
            .lines()
            .find(|l| l.starts_with("data:") && l.contains("response.completed"))
            .unwrap();
        assert!(completed.contains("function_call"));
        assert!(completed.contains("call_x"));
    }

    #[test]
    fn anthropic_stream_tool_use_without_blocks_downgrades_to_end_turn() {
        // 上游(或翻译层)声称 stop_reason=tool_use 但流里从未出现 tool_use 块:
        // 必须降级为 end_turn,否则 Claude Code 拿到空 tool_use 报
        // "The model's tool call could not be parsed"。
        let mut p = AnthropicStreamParser::default();
        p.handle(r#"{"type":"message_start","message":{"usage":{"input_tokens":1,"output_tokens":0}}}"#);
        p.handle(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#);
        p.handle(r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#);
        p.handle(r#"{"type":"content_block_stop","index":0}"#);
        let evs = p.handle(
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
        );
        match evs.iter().find(|e| matches!(e, StreamEvent::Done { .. })) {
            Some(StreamEvent::Done { stop_reason }) => {
                assert_eq!(*stop_reason, StopReason::EndTurn, "无工具块时 tool_use 应降级 end_turn");
            }
            other => panic!("应产生 Done 事件: {other:?}"),
        }
    }

    #[test]
    fn anthropic_stream_real_tool_use_keeps_stop_reason() {
        // 真的带工具块时 stop_reason=tool_use 保持不变。
        let mut p = AnthropicStreamParser::default();
        p.handle(r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"read"}}"#);
        let evs = p.handle(
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
        );
        match evs.iter().find(|e| matches!(e, StreamEvent::Done { .. })) {
            Some(StreamEvent::Done { stop_reason }) => {
                assert_eq!(*stop_reason, StopReason::ToolUse);
            }
            other => panic!("应产生 Done 事件: {other:?}"),
        }
    }

    #[test]
    fn openai_stream_finish_tool_calls_without_tool_deltas_downgrades() {
        // OpenAI 流 finish_reason=tool_calls 却没发过任何 tool_calls delta:
        // 降级 end_turn。
        let mut p = OpenaiStreamParser::default();
        p.handle(r#"{"choices":[{"delta":{"content":"hi"},"index":0}]}"#);
        let evs = p.handle(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls","index":0}]}"#);
        match evs.iter().find(|e| matches!(e, StreamEvent::Done { .. })) {
            Some(StreamEvent::Done { stop_reason }) => {
                assert_eq!(*stop_reason, StopReason::EndTurn);
            }
            other => panic!("应产生 Done 事件: {other:?}"),
        }
    }

    #[test]
    fn openai_stream_finish_tool_calls_with_tool_deltas_keeps_tool_use() {
        let mut p = OpenaiStreamParser::default();
        p.handle(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"Grep","arguments":""}}]},"index":0}]}"#,
        );
        p.handle(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"pattern\":\"x\"}"}}]},"index":0}]}"#,
        );
        let evs = p.handle(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls","index":0}]}"#);
        match evs.iter().find(|e| matches!(e, StreamEvent::Done { .. })) {
            Some(StreamEvent::Done { stop_reason }) => {
                assert_eq!(*stop_reason, StopReason::ToolUse);
            }
            other => panic!("应产生 Done 事件: {other:?}"),
        }
    }
}
