//! 四种协议与归一化表示之间的互相转换。
//!
//! 入站:客户端协议 → `NormalRequest`
//! 出站:上游响应/流事件(上游协议) → `NormalResponse`/`StreamEvent`,再渲染成客户端协议。

use crate::protocol::*;
use serde_json::{json, Map, Value};

// ============================================================
// 入站:各协议 → NormalRequest
// ============================================================

/// Anthropic Messages 请求体 → 归一化请求。
pub fn anthropic_to_normal(body: &Value) -> Result<NormalRequest, String> {
    let mut req = NormalRequest {
        model: body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        stream: body.get("stream").and_then(Value::as_bool).unwrap_or(false),
        max_tokens: body.get("max_tokens").and_then(Value::as_u64).map(|v| v as u32),
        temperature: body.get("temperature").and_then(Value::as_f64),
        top_p: body.get("top_p").and_then(Value::as_f64),
        ..Default::default()
    };
    // system:字符串或内容块数组。
    match body.get("system") {
        Some(Value::String(s)) => req.system.push(s.clone()),
        Some(Value::Array(blocks)) => {
            for b in blocks {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        req.system.push(t.to_string());
                    }
                }
            }
        }
        _ => {}
    }
    // messages:合并连续同角色消息(OpenAI/Gemini 不允许相邻同角色)。
    let mut messages: Vec<NormalMessage> = Vec::new();
    for m in body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or("缺少 messages")?
    {
        let role = match m.get("role").and_then(Value::as_str) {
            Some("assistant") => Role::Assistant,
            _ => Role::User,
        };
        let mut parts: Vec<ContentPart> = Vec::new();
        match m.get("content") {
            Some(Value::String(s)) => parts.push(ContentPart::text(s)),
            Some(Value::Array(blocks)) => {
                for b in blocks {
                    parts.extend(anthropic_block_to_parts(b));
                }
            }
            _ => {}
        }
        merge_message(&mut messages, role, parts);
    }
    req.messages = messages;
    // tools。
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for t in tools {
            if t.get("type").and_then(Value::as_str) == Some("web_search_20260209") {
                continue; // 服务端工具暂不透传
            }
            // input_schema 缺失时给空 schema,且补 required:[] 兼容 OpenAI。
            let mut schema = t
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object"}));
            if schema.get("required").is_none() {
                schema["required"] = json!([]);
            }
            req.tools.push(ToolDef {
                name: t.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                description: t
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                schema,
            });
        }
    }
    req.tool_choice = match body.get("tool_choice") {
        Some(o) if o.get("type").and_then(Value::as_str) == Some("auto") => ToolChoice::Auto,
        Some(o) if o.get("type").and_then(Value::as_str) == Some("any") => ToolChoice::Any,
        Some(o) if o.get("type").and_then(Value::as_str) == Some("tool") => ToolChoice::Tool(
            o.get("name").and_then(Value::as_str).unwrap_or_default().into(),
        ),
        Some(o) if o.get("type").and_then(Value::as_str) == Some("none") => ToolChoice::None,
        _ => ToolChoice::Auto,
    };
    if let Some(s) = body.get("stop_sequences").and_then(Value::as_array) {
        req.stop = s.iter().filter_map(Value::as_str).map(String::from).collect();
    }
    // 保留原始 body 供透传字段使用。
    req.extra = body.as_object().cloned().unwrap_or_default();
    Ok(req)
}

/// Anthropic 内容块 → 内容部件。
fn anthropic_block_to_parts(b: &Value) -> Vec<ContentPart> {
    match b.get("type").and_then(Value::as_str) {
        Some("text") => vec![ContentPart::Text {
            text: b.get("text").and_then(Value::as_str).unwrap_or_default().into(),
        }],
        Some("thinking") => vec![ContentPart::Thinking {
            text: b.get("thinking").and_then(Value::as_str).unwrap_or_default().into(),
            signature: b.get("signature").and_then(Value::as_str).map(String::from),
        }],
        Some("tool_use") => vec![ContentPart::ToolUse {
            id: b.get("id").and_then(Value::as_str).unwrap_or_default().into(),
            name: b.get("name").and_then(Value::as_str).unwrap_or_default().into(),
            input: b.get("input").cloned().unwrap_or_else(|| json!({})),
        }],
        Some("tool_result") => {
            let mut parts = vec![ContentPart::ToolResult {
                tool_use_id: b
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                content: tool_result_text(b.get("content")),
                is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            }];
            // 工具结果里回传的图片(如 Read 读图)单独提成 Image part:
            // 之前只收 text 块,图片被静默丢弃,上游模型只能看到 [Image: ...] 占位文本。
            if let Some(Value::Array(blocks)) = b.get("content") {
                for ib in blocks {
                    if ib.get("type").and_then(Value::as_str) == Some("image") {
                        parts.extend(anthropic_block_to_parts(ib));
                    }
                }
            }
            parts
        }
        Some("image") => {
            let src = b.get("source");
            if src.and_then(|s| s.get("type").and_then(Value::as_str)) == Some("base64") {
                vec![ContentPart::Image {
                    media_type: src
                        .and_then(|s| s.get("media_type").and_then(Value::as_str))
                        .unwrap_or("image/png")
                        .into(),
                    data: src
                        .and_then(|s| s.get("data").and_then(Value::as_str))
                        .unwrap_or_default()
                        .into(),
                }]
            } else {
                vec![]
            }
        }
        _ => vec![],
    }
}

/// tool_result 的 content:字符串或块数组。
fn tool_result_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    b.get("text").and_then(Value::as_str).map(String::from)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// OpenAI Chat Completions 请求体 → 归一化请求。
pub fn openai_to_normal(body: &Value) -> Result<NormalRequest, String> {
    let mut req = NormalRequest {
        model: body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        stream: body.get("stream").and_then(Value::as_bool).unwrap_or(false),
        max_tokens: body
            .get("max_tokens")
            .or_else(|| body.get("max_completion_tokens"))
            .and_then(Value::as_u64)
            .map(|v| v as u32),
        temperature: body.get("temperature").and_then(Value::as_f64),
        top_p: body.get("top_p").and_then(Value::as_f64),
        ..Default::default()
    };
    if let Some(s) = body.get("stop") {
        match s {
            Value::String(x) => req.stop.push(x.clone()),
            Value::Array(a) => req.stop.extend(a.iter().filter_map(Value::as_str).map(String::from)),
            _ => {}
        }
    }
    for m in body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or("缺少 messages")?
    {
        let raw_role = m.get("role").and_then(Value::as_str).unwrap_or("user");
        let mut parts: Vec<ContentPart> = Vec::new();
        if raw_role == "tool" {
            parts.push(ContentPart::ToolResult {
                tool_use_id: m
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                content: openai_content_text(m.get("content")),
                is_error: false,
            });
        } else {
            match m.get("content") {
                Some(Value::String(s)) => parts.push(ContentPart::text(s)),
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        let bty = b.get("type").and_then(Value::as_str).unwrap_or("");
                        match bty {
                            "text" | "input_text" | "output_text" => {
                                if let Some(t) = b.get("text").and_then(Value::as_str) {
                                    parts.push(ContentPart::text(t));
                                }
                            }
                            "image_url" => {
                                if let Some(url) = b
                                    .pointer("/image_url/url")
                                    .and_then(Value::as_str)
                                    .or_else(|| b.get("image_url").and_then(Value::as_str))
                                {
                                    if let Some((media_type, data)) = data_url_parts(url) {
                                        parts.push(ContentPart::Image { media_type, data });
                                    }
                                }
                            }
                            "input_image" => {
                                if let Some(url) = b.get("image_url").and_then(Value::as_str) {
                                    if let Some((media_type, data)) = data_url_parts(url) {
                                        parts.push(ContentPart::Image { media_type, data });
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            // assistant 的 tool_calls。
            if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                for c in calls {
                    let f = c.get("function");
                    let raw = f
                        .and_then(|f| f.get("arguments"))
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    let input: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!({}));
                    parts.push(ContentPart::ToolUse {
                        id: c.get("id").and_then(Value::as_str).unwrap_or_default().into(),
                        name: f
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .into(),
                        input,
                    });
                }
            }
        }
        // system/developer 归到 system 提示词。
        if raw_role == "system" || raw_role == "developer" {
            let text = parts
                .iter()
                .filter_map(|p| match p {
                    ContentPart::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if !text.is_empty() {
                req.system.push(text);
            }
        } else {
            let role = if raw_role == "assistant" { Role::Assistant } else { Role::User };
            merge_message(&mut req.messages, role, parts);
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for t in tools {
            let f = t.get("function");
            req.tools.push(ToolDef {
                name: f
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                description: f
                    .and_then(|f| f.get("description"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                schema: f
                    .and_then(|f| f.get("parameters"))
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"})),
            });
        }
    }
    req.tool_choice = match body.get("tool_choice") {
        Some(Value::String(s)) => match s.as_str() {
            "required" => ToolChoice::Any,
            "none" => ToolChoice::None,
            _ => ToolChoice::Auto,
        },
        Some(o) if o.get("type").and_then(Value::as_str) == Some("function") => ToolChoice::Tool(
            o.pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
        ),
        _ => ToolChoice::Auto,
    };
    // reasoning_effort / reasoning 透传。
    let mut extra = Map::new();
    for k in ["reasoning_effort", "reasoning"] {
        if let Some(v) = body.get(k) {
            extra.insert(k.into(), v.clone());
        }
    }
    req.extra = extra;
    Ok(req)
}

/// OpenAI content:字符串 / 块数组 / null。
fn openai_content_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| {
                let ty = b.get("type").and_then(Value::as_str);
                match ty {
                    Some("text") => b.get("text").and_then(Value::as_str).map(String::from),
                    Some("output_text") => b.get("text").and_then(Value::as_str).map(String::from),
                    _ => None,
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// OpenAI Responses 请求体 → 归一化请求。
pub fn responses_to_normal(body: &Value) -> Result<NormalRequest, String> {
    let mut req = NormalRequest {
        model: body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        stream: body.get("stream").and_then(Value::as_bool).unwrap_or(false),
        max_tokens: body
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .map(|v| v as u32),
        temperature: body.get("temperature").and_then(Value::as_f64),
        top_p: body.get("top_p").and_then(Value::as_f64),
        ..Default::default()
    };
    if let Some(Value::String(s)) = body.get("instructions") {
        req.system.push(s.clone());
    }
    if let Some(items) = body.get("input").and_then(Value::as_array) {
        for item in items {
            let ty = item.get("type").and_then(Value::as_str).unwrap_or("message");
            match ty {
                "message" => {
                    let raw_role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                    let mut parts: Vec<ContentPart> = Vec::new();
                    if let Some(c) = item.get("content").and_then(Value::as_array) {
                        for b in c {
                            let bty = b.get("type").and_then(Value::as_str).unwrap_or("");
                            if bty == "input_text" || bty == "output_text" {
                                parts.push(ContentPart::Text {
                                    text: b.get("text").and_then(Value::as_str).unwrap_or_default().into(),
                                });
                            } else if bty == "input_image" {
                                if let Some(url) = b.get("image_url").and_then(Value::as_str) {
                                    if let Some((meta, data)) = data_url_parts(url) {
                                        parts.push(ContentPart::Image { media_type: meta, data });
                                    }
                                }
                            }
                        }
                    }
                    if raw_role == "system" || raw_role == "developer" {
                        let text = parts
                            .iter()
                            .filter_map(|p| match p {
                                ContentPart::Text { text } => Some(text.clone()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !text.is_empty() {
                            req.system.push(text);
                        }
                    } else {
                        let role = if raw_role == "assistant" { Role::Assistant } else { Role::User };
                        merge_message(&mut req.messages, role, parts);
                    }
                }
                "function_call" => {
                    let raw = item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    merge_message(
                        &mut req.messages,
                        Role::Assistant,
                        vec![ContentPart::ToolUse {
                            id: item.get("call_id").and_then(Value::as_str).unwrap_or_default().into(),
                            name: item.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                            input: serde_json::from_str(raw).unwrap_or_else(|_| json!({})),
                        }],
                    );
                }
                "function_call_output" => {
                    merge_message(
                        &mut req.messages,
                        Role::User,
                        vec![ContentPart::ToolResult {
                            tool_use_id: item
                                .get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .into(),
                            content: item
                                .get("output")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .into(),
                            is_error: false,
                        }],
                    );
                }
                "reasoning" => {
                    let mut text = String::new();
                    let mut sig = None;
                    if let Some(c) = item.get("content").and_then(Value::as_array) {
                        for b in c {
                            if b.get("type").and_then(Value::as_str) == Some("reasoning_text") {
                                text.push_str(b.get("text").and_then(Value::as_str).unwrap_or_default());
                            }
                        }
                    }
                    if let Some(s) = item.get("summary").and_then(Value::as_array) {
                        for b in s {
                            if b.get("type").and_then(Value::as_str) == Some("summary_text") {
                                text.push_str(b.get("text").and_then(Value::as_str).unwrap_or_default());
                            }
                        }
                    }
                    if let Some(d) = item.get("encrypted_content").and_then(Value::as_str) {
                        sig = Some(d.to_string());
                    }
                    if !text.is_empty() || sig.is_some() {
                        merge_message(
                            &mut req.messages,
                            Role::Assistant,
                            vec![ContentPart::Thinking { text, signature: sig }],
                        );
                    }
                }
                _ => {}
            }
        }
    } else if let Some(Value::String(s)) = body.get("input") {
        req.messages.push(NormalMessage::user_text(s));
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for t in tools {
            if t.get("type").and_then(Value::as_str) == Some("function") {
                req.tools.push(ToolDef {
                    name: t.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                    description: t
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into(),
                    schema: t
                        .get("parameters")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"})),
                });
            }
        }
    }
    req.tool_choice = match body.get("tool_choice") {
        Some(Value::String(s)) => match s.as_str() {
            "required" => ToolChoice::Any,
            "none" => ToolChoice::None,
            _ => ToolChoice::Auto,
        },
        Some(o) if o.get("type").and_then(Value::as_str) == Some("function") => {
            ToolChoice::Tool(o.get("name").and_then(Value::as_str).unwrap_or_default().into())
        }
        _ => ToolChoice::Auto,
    };
    Ok(req)
}

/// `data:image/png;base64,...` → (media_type, data)。
fn data_url_parts(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let meta = meta.strip_suffix(";base64").unwrap_or(meta);
    Some((meta.to_string(), data.to_string()))
}

/// Gemini generateContent 请求体 → 归一化请求。
pub fn gemini_to_normal(body: &Value, model: &str) -> Result<NormalRequest, String> {
    let mut req = NormalRequest {
        model: model.to_string(),
        // handle_gemini 对 :streamGenerateContent 已注入 body["stream"]=true;
        // 直连 body 里显式带 stream 也认可。缺失=非流式(generateContent)。
        stream: body.get("stream").and_then(Value::as_bool).unwrap_or(false),
        ..Default::default()
    };
    // systemInstruction。
    if let Some(sys) = body.get("systemInstruction").or_else(|| body.get("system_instruction")) {
        let text = gemini_parts_text(sys.get("parts"));
        if !text.is_empty() {
            req.system.push(text);
        }
    }
    if let Some(items) = body.get("contents").and_then(Value::as_array) {
        for m in items {
            let role = if m.get("role").and_then(Value::as_str) == Some("model") {
                Role::Assistant
            } else {
                Role::User
            };
            let mut parts: Vec<ContentPart> = Vec::new();
            if let Some(ps) = m.get("parts").and_then(Value::as_array) {
                for p in ps {
                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                        parts.push(ContentPart::text(t));
                    } else if let Some(f) = p.get("functionCall") {
                        parts.push(ContentPart::ToolUse {
                            id: f
                                .get("name")
                                .and_then(Value::as_str)
                                .map(|n| format!("call_{n}"))
                                .unwrap_or_default(),
                            name: f.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                            input: f.get("args").cloned().unwrap_or_else(|| json!({})),
                        });
                    } else if let Some(f) = p.get("functionResponse") {
                        parts.push(ContentPart::ToolResult {
                            tool_use_id: f
                                .get("name")
                                .and_then(Value::as_str)
                                .map(|n| format!("call_{n}"))
                                .unwrap_or_default(),
                            content: f
                                .get("response")
                                .map(|r| r.to_string())
                                .unwrap_or_default(),
                            is_error: false,
                        });
                    } else if let Some(inline) = p
                        .get("inlineData")
                        .or_else(|| p.get("inline_data"))
                    {
                        parts.push(ContentPart::Image {
                            media_type: inline
                                .get("mimeType")
                                .or_else(|| inline.get("mime_type"))
                                .and_then(Value::as_str)
                                .unwrap_or("image/png")
                                .into(),
                            data: inline.get("data").and_then(Value::as_str).unwrap_or_default().into(),
                        });
                    }
                }
            }
            merge_message(&mut req.messages, role, parts);
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for t in tools {
            if let Some(fns) = t.get("functionDeclarations").and_then(Value::as_array) {
                for f in fns {
                    // 参数 schema 两个来源:
                    // - `parameters`:旧 Gemini API,OpenAPI 子集(类型大写 INTEGER 等);
                    // - `parametersJsonSchema`:新版 SDK(google-genai / agy)实际发送的
                    //   字段,标准 JSON Schema(类型本就小写)。缺了它 agy 的全部工具
                    //   参数 schema 丢失——出站模型不知道参数类型,把整型发成字符串、
                    //   幻觉参数名;本地修复(coerce)也拿不到对照表。两个都缺才算没有。
                    let schema = f
                        .get("parameters")
                        .cloned()
                        .or_else(|| f.get("parametersJsonSchema").cloned())
                        .unwrap_or_else(|| json!({"type": "object"}));
                    req.tools.push(ToolDef {
                        name: f.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                        description: f
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .into(),
                        schema: lowercase_schema_types(schema),
                    });
                }
            }
        }
    }
    if let Some(tc) = body.get("toolConfig").or_else(|| body.get("tool_config")) {
        let mode = tc
            .pointer("/functionCallingConfig/mode")
            .and_then(Value::as_str)
            .unwrap_or("AUTO");
        req.tool_choice = match mode {
            "ANY" => ToolChoice::Any,
            "NONE" => ToolChoice::None,
            _ => ToolChoice::Auto,
        };
    }
    if let Some(g) = body.get("generationConfig").or_else(|| body.get("generation_config")) {
        req.max_tokens = g
            .get("maxOutputTokens")
            .or_else(|| g.get("max_output_tokens"))
            .and_then(Value::as_u64)
            .map(|v| v as u32);
        req.temperature = g.get("temperature").and_then(Value::as_f64);
        req.top_p = g.get("topP").or_else(|| g.get("top_p")).and_then(Value::as_f64);
        if let Some(s) = g.get("stopSequences").or_else(|| g.get("stop_sequences")).and_then(Value::as_array) {
            req.stop = s.iter().filter_map(Value::as_str).map(String::from).collect();
        }
    }
    Ok(req)
}

/// Gemini parts → 拼接文本。
fn gemini_parts_text(parts: Option<&Value>) -> String {
    parts
        .and_then(Value::as_array)
        .map(|ps| {
            ps.iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// 合并相邻同角色消息(OpenAI/Gemini 侧不允许相邻同角色;Anthropic 也要求交替)。
fn merge_message(messages: &mut Vec<NormalMessage>, role: Role, mut parts: Vec<ContentPart>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut() {
        if last.role == role {
            last.content.append(&mut parts);
            return;
        }
    }
    messages.push(NormalMessage { role, content: parts });
}

// ============================================================
// 出站 A:归一化请求 → 各上游协议请求体
// ============================================================

/// 归一化请求 → Anthropic 请求体。
pub fn normal_to_anthropic(req: &NormalRequest, max_tokens: u32) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));
    body.insert("max_tokens".into(), json!(req.max_tokens.unwrap_or(max_tokens)));
    if !req.system.is_empty() {
        body.insert("system".into(), json!(req.system.join("\n\n")));
    }
    body.insert(
        "messages".into(),
        Value::Array(
            req.messages
                .iter()
                .map(|m| {
                    json!({
                        "role": if m.role == Role::Assistant { "assistant" } else { "user" },
                        "content": m.content.iter().map(normal_part_to_anthropic).collect::<Vec<_>>(),
                    })
                })
                .collect(),
        ),
    );
    if !req.tools.is_empty() {
        body.insert(
            "tools".into(),
            json!(req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.schema,
                    })
                })
                .collect::<Vec<_>>()),
        );
        // 强制 tool_choice(any/tool)在新模型上会 400,relax_forced_tool_choice
        // 打开时降级为 auto;关闭时原样透传客户端的 tool_choice。
        let relax = req
            .extra
            .get("__relax_forced_tool_choice")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if relax
            && matches!(
                req.tool_choice,
                crate::protocol::ToolChoice::Any | crate::protocol::ToolChoice::Tool(_)
            )
        {
            body.insert("tool_choice".into(), json!({"type": "auto"}));
        } else {
            match &req.tool_choice {
                crate::protocol::ToolChoice::Auto => {
                    body.insert("tool_choice".into(), json!({"type": "auto"}));
                }
                crate::protocol::ToolChoice::Any => {
                    body.insert("tool_choice".into(), json!({"type": "any"}));
                }
                crate::protocol::ToolChoice::Tool(name) => {
                    body.insert("tool_choice".into(), json!({"type": "tool", "name": name}));
                }
                crate::protocol::ToolChoice::None => {
                    body.insert("tool_choice".into(), json!({"type": "none"}));
                }
            }
        }
    }
    if let Some(t) = req.temperature {
        body.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req.top_p {
        body.insert("top_p".into(), json!(p));
    }
    if !req.stop.is_empty() {
        body.insert("stop_sequences".into(), json!(req.stop));
    }
    body.insert("stream".into(), json!(req.stream));
    Value::Object(body)
}

/// 归一化内容部件 → Anthropic 内容块(公开,供 stream.rs 复用)。
pub fn part_to_anthropic(p: &ContentPart) -> Value {
    normal_part_to_anthropic(p)
}

/// 归一化内容部件 → Anthropic 内容块。
fn normal_part_to_anthropic(p: &ContentPart) -> Value {
    match p {
        ContentPart::Text { text } => json!({"type": "text", "text": text}),
        ContentPart::Thinking { text, signature } => {
            let mut b = json!({"type": "thinking", "thinking": text});
            if let Some(s) = signature {
                b["signature"] = json!(s);
            }
            b
        }
        ContentPart::ToolUse { id, name, input } => {
            json!({"type": "tool_use", "id": id, "name": name, "input": input})
        }
        ContentPart::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => {
            let mut b = json!({"type": "tool_result", "tool_use_id": tool_use_id, "content": content});
            if *is_error {
                b["is_error"] = json!(true);
            }
            b
        }
        ContentPart::Image { media_type, data } => {
            json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}})
        }
    }
}

/// 归一化请求 → OpenAI Chat Completions 请求体。
pub fn normal_to_openai(req: &NormalRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));
    let mut messages: Vec<Value> = Vec::new();
    if !req.system.is_empty() {
        messages.push(json!({"role": "system", "content": req.system.join("\n\n")}));
    }
    for m in &req.messages {
        // tool_result 单独成一条 role:tool 消息;其余按角色合并文本/工具调用。
        let mut text_parts: Vec<String> = Vec::new();
        let mut tool_uses: Vec<&ContentPart> = Vec::new();
        let mut images: Vec<&ContentPart> = Vec::new();
        for p in &m.content {
            match p {
                ContentPart::ToolResult { .. } => {
                    // 先冲刷当前消息。
                    flush_openai_message(&mut messages, m.role, &text_parts, &images, &tool_uses);
                    text_parts.clear();
                    tool_uses.clear();
                    images.clear();
                    if let ContentPart::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } = p
                    {
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tool_use_id,
                            "content": content,
                        }));
                    }
                }
                ContentPart::ToolUse { .. } => tool_uses.push(p),
                ContentPart::Image { .. } => images.push(p),
                ContentPart::Text { text } => text_parts.push(text.clone()),
                ContentPart::Thinking { .. } => {} // OpenAI 无对应,丢弃
            }
        }
        flush_openai_message(&mut messages, m.role, &text_parts, &images, &tool_uses);
    }
    body.insert("messages".into(), json!(messages));
    if !req.tools.is_empty() {
        body.insert(
            "tools".into(),
            json!(req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.schema,
                        },
                    })
                })
                .collect::<Vec<_>>()),
        );
    }
    match &req.tool_choice {
        ToolChoice::Auto => {}
        ToolChoice::Any => {
            body.insert("tool_choice".into(), json!("required"));
        }
        ToolChoice::Tool(name) => {
            body.insert("tool_choice".into(), json!({"type": "function", "function": {"name": name}}));
        }
        ToolChoice::None => {
            body.insert("tool_choice".into(), json!("none"));
        }
    }
    if let Some(t) = req.temperature {
        body.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req.top_p {
        body.insert("top_p".into(), json!(p));
    }
    if let Some(mt) = req.max_tokens {
        body.insert("max_tokens".into(), json!(mt));
    }
    if !req.stop.is_empty() {
        body.insert("stop".into(), json!(req.stop));
    }
    body.insert("stream".into(), json!(req.stream));
    for (k, v) in &req.extra {
        if k == "reasoning_effort" || k == "reasoning" {
            body.insert(k.clone(), v.clone());
        }
    }
    let mut body = Value::Object(body);
    ensure_openai_stream_usage(&mut body);
    body
}

/// OpenAI 兼容出站:流式请求强制补 `stream_options.include_usage`。
/// 不补的话上游流末尾不发 usage 块,网关与客户端都拿不到 tokens
/// (翻译路径 normal_to_openai 与透传路径 passthrough 共用)。
/// 已有 stream_options 时只补 include_usage 键、不覆盖其余字段;非流式不动。
pub fn ensure_openai_stream_usage(body: &mut Value) {
    if body.get("stream").and_then(Value::as_bool) != Some(true) {
        return;
    }
    match body.get_mut("stream_options").and_then(Value::as_object_mut) {
        Some(so) => {
            if so.get("include_usage").and_then(Value::as_bool) != Some(true) {
                so.insert("include_usage".into(), json!(true));
            }
        }
        None => {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("stream_options".into(), json!({"include_usage": true}));
            }
        }
    }
}

/// 把累积的文本/图片/工具调用冲刷成一条 OpenAI 消息。
fn flush_openai_message(
    messages: &mut Vec<Value>,
    role: Role,
    text_parts: &[String],
    images: &[&ContentPart],
    tool_uses: &[&ContentPart],
) {
    let role_str = if role == Role::Assistant { "assistant" } else { "user" };
    let text = text_parts.join("\n");
    if !tool_uses.is_empty() {
        let calls: Vec<Value> = tool_uses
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
        let mut msg = json!({"role": role_str, "content": if text.is_empty() { Value::Null } else { json!(text) }});
        msg["tool_calls"] = json!(calls);
        messages.push(msg);
    } else if !images.is_empty() {
        let mut blocks: Vec<Value> = Vec::new();
        if !text.is_empty() {
            blocks.push(json!({"type": "text", "text": text}));
        }
        for img in images {
            if let ContentPart::Image { media_type, data } = img {
                blocks.push(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{media_type};base64,{data}")},
                }));
            }
        }
        messages.push(json!({"role": role_str, "content": blocks}));
    } else if !text.is_empty() {
        messages.push(json!({"role": role_str, "content": text}));
    }
}

/// 归一化请求 → OpenAI Responses 请求体。
pub fn normal_to_responses(req: &NormalRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));
    if !req.system.is_empty() {
        body.insert("instructions".into(), json!(req.system.join("\n\n")));
    }
    let mut items: Vec<Value> = Vec::new();
    for m in &req.messages {
        let role = if m.role == Role::Assistant { "assistant" } else { "user" };
        for p in &m.content {
            match p {
                ContentPart::Text { text } => {
                    let ty = if m.role == Role::Assistant { "output_text" } else { "input_text" };
                    items.push(json!({
                        "type": "message",
                        "role": role,
                        "content": [{"type": ty, "text": text}],
                    }));
                }
                ContentPart::ToolUse { id, name, input } => {
                    items.push(json!({
                        "type": "function_call",
                        "call_id": id,
                        "name": name,
                        "arguments": input.to_string(),
                    }));
                }
                ContentPart::ToolResult {
                    tool_use_id,
                    content,
                    ..
                } => {
                    items.push(json!({
                        "type": "function_call_output",
                        "call_id": tool_use_id,
                        "output": content,
                    }));
                }
                ContentPart::Image { media_type, data } => {
                    items.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": [{
                            "type": "input_image",
                            "image_url": format!("data:{media_type};base64,{data}"),
                        }],
                    }));
                }
                ContentPart::Thinking { .. } => {} // 丢弃,Responses 侧由上游自己管理
            }
        }
    }
    body.insert("input".into(), json!(items));
    if !req.tools.is_empty() {
        body.insert(
            "tools".into(),
            json!(req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.schema,
                    })
                })
                .collect::<Vec<_>>()),
        );
    }
    match &req.tool_choice {
        ToolChoice::Any => {
            body.insert("tool_choice".into(), json!("required"));
        }
        ToolChoice::Tool(name) => {
            body.insert("tool_choice".into(), json!({"type": "function", "name": name}));
        }
        ToolChoice::None => {
            body.insert("tool_choice".into(), json!("none"));
        }
        ToolChoice::Auto => {}
    }
    let _ = &req.extra; // Responses 侧暂无透传字段
    if let Some(mt) = req.max_tokens {
        body.insert("max_output_tokens".into(), json!(mt));
    }
    if let Some(t) = req.temperature {
        body.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req.top_p {
        body.insert("top_p".into(), json!(p));
    }
    body.insert("stream".into(), json!(req.stream));
    Value::Object(body)
}

/// 归一化请求 → Gemini 请求体(不含 URL 部分)。
/// Gemini 的参数 schema 用 OpenAPI 风格大写类型(`STRING`/`INTEGER`/`OBJECT`),
/// JSON Schema(OpenAI/Anthropic 工具参数)用小写。弱模型看到大写类型不按
/// JSON Schema 出牌(实测 agy + glm:把整型参数发成字符串、幻觉参数名)。
/// 递归把 type(含 `["STRING","NULL"]` 数组形态)降为小写;其它键原样保留。
fn lowercase_schema_types(mut v: Value) -> Value {
    match &mut v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if k == "type" {
                    // "STRING" 或 ["STRING","NULL"] 都降小写。
                    match val {
                        Value::String(s) => {
                            let lower = s.to_lowercase();
                            if matches!(
                                lower.as_str(),
                                "string" | "number" | "integer" | "boolean" | "array" | "object" | "null"
                            ) {
                                *val = json!(lower);
                            }
                        }
                        Value::Array(items) => {
                            for it in items.iter_mut() {
                                if let Value::String(s) = it {
                                    *s = s.to_lowercase();
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    *val = lowercase_schema_types(val.take());
                }
            }
        }
        Value::Array(items) => {
            for it in items.iter_mut() {
                *it = lowercase_schema_types(it.take());
            }
        }
        _ => {}
    }
    v
}

/// `lowercase_schema_types` 的逆:归一化(小写 JSON Schema)→ Gemini 出站
/// (OpenAPI 风格大写类型,直连 Gemini 上游按此校验)。
fn uppercase_schema_types(mut v: Value) -> Value {
    match &mut v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if k == "type" {
                    match val {
                        Value::String(s) => {
                            let upper = s.to_uppercase();
                            if matches!(
                                upper.as_str(),
                                "STRING" | "NUMBER" | "INTEGER" | "BOOLEAN" | "ARRAY" | "OBJECT" | "NULL"
                            ) {
                                *val = json!(upper);
                            }
                        }
                        Value::Array(items) => {
                            for it in items.iter_mut() {
                                if let Value::String(s) = it {
                                    *s = s.to_uppercase();
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    *val = uppercase_schema_types(val.take());
                }
            }
        }
        Value::Array(items) => {
            for it in items.iter_mut() {
                *it = uppercase_schema_types(it.take());
            }
        }
        _ => {}
    }
    v
}

// ============================================================
// 工具参数类型修复(schema 驱动)
// ============================================================

/// 按工具参数 schema 修复模型输出的工具调用参数。
///
/// 实测弱模型(csii glm-5.3-flash 挂在 agy 的大工具集上下文里,从第一次
/// 工具调用起)会把整型参数输出成字符串(`"WaitMsBeforeAsync":"10000"`),
/// 甚至整包双重序列化(`"args":"\"{...}\""`);客户端按 schema 校验直接报
/// invalid arguments(got string, want integer)。这里对照 schema 递归修复:
/// - integer/number 字段:数字字符串 → 数值(容忍双重引号包裹);
/// - boolean 字段:"true"/"false" → 布尔;
/// - object/array 字段:字符串能解析出对应 JSON 结构才替换(替换后递归修复内部)。
/// 字段不在 schema 里、类型对不上、解析不出来时原样保留——宁可少修不误伤。
pub fn coerce_tool_args(schema: &Value, input: &mut Value) {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    let Value::Object(map) = input else {
        return;
    };
    for (k, v) in map.iter_mut() {
        let Some(ps) = props.get(k) else {
            continue;
        };
        coerce_value(v, ps);
    }
}

/// 修复归一化请求消息历史里的工具参数(入站方向):模型会照抄自己历史里
/// string 化的参数,把坏模式固化下去;发上游之前先修一遍。
pub fn coerce_nreq_tool_args(req: &mut NormalRequest) {
    if req.tools.is_empty() || req.messages.is_empty() {
        return;
    }
    for m in &mut req.messages {
        for p in &mut m.content {
            if let ContentPart::ToolUse { name, input, .. } = p {
                if let Some(def) = req.tools.iter().find(|t| t.name == *name) {
                    coerce_tool_args(&def.schema, input);
                }
            }
        }
    }
}

/// 修复归一化响应里的工具参数(出站方向):非流式路径在
/// `*_response_to_normal` 之后、渲染回客户端协议之前调用。
pub fn coerce_response_tool_args(resp: &mut NormalResponse, tools: &[ToolDef]) {
    if tools.is_empty() {
        return;
    }
    for p in &mut resp.content {
        if let ContentPart::ToolUse { name, input, .. } = p {
            if let Some(def) = tools.iter().find(|t| t.name == *name) {
                coerce_tool_args(&def.schema, input);
            }
        }
    }
}

/// 单个值对照单个 schema 节点修复。
fn coerce_value(v: &mut Value, schema: &Value) {
    match schema_type(schema).as_deref() {
        Some("integer") => coerce_number(v, true),
        Some("number") => coerce_number(v, false),
        Some("boolean") => coerce_bool(v),
        Some("object") => {
            // 整包字符串化的对象:能解析出 object 才替换。
            if let Value::String(s) = v {
                if let Some(p) = peel_json(s.trim(), 2) {
                    if p.is_object() {
                        *v = p;
                    }
                }
            }
            coerce_tool_args(schema, v);
        }
        Some("array") => {
            if let Value::String(s) = v {
                if let Some(p) = peel_json(s.trim(), 2) {
                    if p.is_array() {
                        *v = p;
                    }
                }
            }
            if let Some(items) = schema.get("items") {
                if let Value::Array(arr) = v {
                    for it in arr.iter_mut() {
                        coerce_value(it, items);
                    }
                }
            }
        }
        // 无 type 但声明了 properties:按 object 递归。
        None => {
            if schema.get("properties").is_some() {
                coerce_tool_args(schema, v);
            }
        }
        _ => {}
    }
}

/// schema 的 type 字段(字符串或 `["STRING","NULL"]` 数组形态,忽略 null)。
fn schema_type(schema: &Value) -> Option<String> {
    match schema.get("type") {
        Some(Value::String(s)) => Some(s.to_ascii_lowercase()),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .find(|s| !s.eq_ignore_ascii_case("null"))
            .map(|s| s.to_ascii_lowercase()),
        _ => None,
    }
}

/// 字符串 → 数值(整数或浮点);容忍双重序列化(`"\"10000\""` → 10000)。
fn coerce_number(v: &mut Value, is_integer: bool) {
    let Value::String(s) = v else {
        return;
    };
    let t = s.trim();
    if is_integer {
        // 直接整数字面量(含前导零等 JSON 拒绝的写法)。
        if let Ok(n) = t.parse::<i64>() {
            *v = json!(n);
            return;
        }
    }
    if let Ok(n) = t.parse::<f64>() {
        if !is_integer {
            *v = json!(n);
        } else if n.fract() == 0.0 && n.abs() < 9.0e15 {
            let i = n as i64;
            *v = json!(i);
        }
        return;
    }
    // 双重序列化形态:按 JSON 字面量剥引号再试。
    if let Some(Value::Number(num)) = peel_json(t, 3) {
        if !is_integer {
            *v = Value::Number(num);
        } else if let Some(i) = num.as_i64() {
            *v = json!(i);
        } else if let Some(f) = num.as_f64() {
            if f.fract() == 0.0 && f.abs() < 9.0e15 {
                let i = f as i64;
                *v = json!(i);
            }
        }
    }
}

/// 字符串 → 布尔。
fn coerce_bool(v: &mut Value) {
    let Value::String(s) = v else {
        return;
    };
    match s.trim() {
        "true" | "True" | "TRUE" => *v = json!(true),
        "false" | "False" | "FALSE" => *v = json!(false),
        _ => {
            if let Some(Value::Bool(b)) = peel_json(s.trim(), 3) {
                *v = json!(b);
            }
        }
    }
}

/// 反复按 JSON 解剥字符串字面量:`"\"10000\""` → `10000`,`"\"{...}\""` → 对象。
/// 最多 max 层;剥出非字符串值返回之,解析失败返回 None。
fn peel_json(s: &str, max: usize) -> Option<Value> {
    let mut cur = s.trim().to_string();
    for _ in 0..max {
        match serde_json::from_str::<Value>(&cur) {
            Ok(Value::String(inner)) => cur = inner.trim().to_string(),
            Ok(other) => return Some(other),
            Err(_) => return None,
        }
    }
    None
}

pub fn normal_to_gemini(req: &NormalRequest) -> Value {
    let mut body = Map::new();
    if !req.system.is_empty() {
        body.insert(
            "systemInstruction".into(),
            json!({"parts": [{"text": req.system.join("\n\n")}]}),
        );
    }
    body.insert(
        "contents".into(),
        json!(req
            .messages
            .iter()
            .map(|m| {
                json!({
                    "role": if m.role == Role::Assistant { "model" } else { "user" },
                    "parts": m.content.iter().map(normal_part_to_gemini).collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>()),
    );
    if !req.tools.is_empty() {
        body.insert(
            "tools".into(),
            json!([{
                "functionDeclarations": req.tools.iter().map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": uppercase_schema_types(t.schema.clone()),
                    })
                }).collect::<Vec<_>>(),
            }]),
        );
    }
    match &req.tool_choice {
        ToolChoice::Any => {
            body.insert(
                "toolConfig".into(),
                json!({"functionCallingConfig": {"mode": "ANY"}}),
            );
        }
        ToolChoice::None => {
            body.insert(
                "toolConfig".into(),
                json!({"functionCallingConfig": {"mode": "NONE"}}),
            );
        }
        _ => {}
    }
    let mut gen = Map::new();
    if let Some(mt) = req.max_tokens {
        gen.insert("maxOutputTokens".into(), json!(mt));
    }
    if let Some(t) = req.temperature {
        gen.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req.top_p {
        gen.insert("topP".into(), json!(p));
    }
    if !req.stop.is_empty() {
        gen.insert("stopSequences".into(), json!(req.stop));
    }
    if !gen.is_empty() {
        body.insert("generationConfig".into(), Value::Object(gen));
    }
    // build_upstream_url 按该字段选 :streamGenerateContent?alt=sse 端点。
    body.insert("stream".into(), json!(req.stream));
    Value::Object(body)
}

/// 归一化内容部件 → Gemini part。
fn normal_part_to_gemini(p: &ContentPart) -> Value {
    match p {
        ContentPart::Text { text } => json!({"text": text}),
        ContentPart::ToolUse { name, input, .. } => {
            json!({"functionCall": {"name": name, "args": input}})
        }
        ContentPart::ToolResult {
            tool_use_id,
            content,
            ..
        } => {
            // Gemini 的 functionResponse 按 name 匹配;归一化里 id 形如 "call_{name}"。
            let name = tool_use_id.strip_prefix("call_").unwrap_or(tool_use_id);
            let parsed: Value = serde_json::from_str(content).unwrap_or_else(|_| json!({"result": content}));
            json!({"functionResponse": {"name": name, "response": parsed}})
        }
        ContentPart::Image { media_type, data } => {
            json!({"inlineData": {"mimeType": media_type, "data": data}})
        }
        ContentPart::Thinking { .. } => json!({}), // Gemini 无对应
    }
}

// ============================================================
// 出站 B:各上游协议响应 → NormalResponse / StreamEvent
// ============================================================

/// Anthropic 响应体 → 归一化响应。
pub fn anthropic_response_to_normal(body: &Value) -> NormalResponse {
    let mut content = Vec::new();
    if let Some(blocks) = body.get("content").and_then(Value::as_array) {
        for b in blocks {
            content.extend(anthropic_block_to_parts(b));
        }
    }
    NormalResponse {
        id: body.get("id").and_then(Value::as_str).unwrap_or_default().into(),
        model: body.get("model").and_then(Value::as_str).unwrap_or_default().into(),
        stop_reason: match body.get("stop_reason").and_then(Value::as_str) {
            Some("tool_use") => StopReason::ToolUse,
            Some("max_tokens") => StopReason::MaxTokens,
            Some("stop_sequence") => StopReason::StopSequence,
            Some("refusal") => StopReason::Refusal,
            _ => StopReason::EndTurn,
        },
        usage: usage_from_anthropic(body.get("usage")),
        content,
    }
}

fn usage_from_anthropic(u: Option<&Value>) -> Usage {
    Usage {
        input_tokens: u.and_then(|u| u.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0) as u32,
        output_tokens: u.and_then(|u| u.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0) as u32,
        cache_read_input_tokens: u
            .and_then(|u| u.get("cache_read_input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write_input_tokens: u
            .and_then(|u| u.get("cache_creation_input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    }
}

/// OpenAI Chat 响应体 → 归一化响应。
pub fn openai_response_to_normal(body: &Value) -> NormalResponse {
    let choice = body
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .cloned()
        .unwrap_or(Value::Null);
    let mut content = Vec::new();
    let msg = choice.get("message");
    if let Some(Value::Array(blocks)) = msg.and_then(|m| m.get("content")) {
        // content 为块数组(多模态输出)。
        for b in blocks {
            if let Some(t) = b.get("text").and_then(Value::as_str) {
                content.push(ContentPart::text(t));
            }
        }
    } else {
        let text = openai_content_text(msg.and_then(|m| m.get("content")));
        if !text.is_empty() {
            content.push(ContentPart::text(text));
        }
    }
    if let Some(rc) = msg.and_then(|m| m.get("reasoning_content")).and_then(Value::as_str) {
        if !rc.is_empty() {
            content.insert(0, ContentPart::Thinking { text: rc.into(), signature: None });
        }
    }
    if let Some(calls) = msg.and_then(|m| m.get("tool_calls")).and_then(Value::as_array) {
        for c in calls {
            let raw = c
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            // 名字为空的工具调用条目丢弃:空 ToolUse 块发给客户端(Claude Code)
            // 会导致 "tool call could not be parsed"。
            let name = c
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            content.push(ContentPart::ToolUse {
                id: c.get("id").and_then(Value::as_str).unwrap_or_default().into(),
                name: name.into(),
                input: serde_json::from_str(raw).unwrap_or_else(|_| json!({})),
            });
        }
    }
    let finish = choice.get("finish_reason").and_then(Value::as_str).unwrap_or("stop");
    let usage = body.get("usage");
    // 只有真的带工具调用时才是 ToolUse;纯文本回复不能标成 tool_use,
    // 否则 Claude Code 会去找一个不存在的 tool_use 块而报错。
    let has_tool = content
        .iter()
        .any(|p| matches!(p, ContentPart::ToolUse { .. }));
    NormalResponse {
        id: body.get("id").and_then(Value::as_str).unwrap_or_default().into(),
        model: body.get("model").and_then(Value::as_str).unwrap_or_default().into(),
        stop_reason: openai_finish_to_stop(finish, has_tool),
        usage: Usage {
            input_tokens: usage
                .and_then(|u| u.get("prompt_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            output_tokens: usage
                .and_then(|u| u.get("completion_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            // OpenAI 风格缓存命中(prompt_tokens_details.cached_tokens)→
            // Anthropic 语义 cache_read(vLLM/DeepSeek 等兼容端点报缓存时,
            // 用量统计与 Claude Code 客户端都能看到;不报为 0)。
            cache_read_input_tokens: usage
                .and_then(|u| u.get("prompt_tokens_details"))
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            ..Default::default()
        },
        content,
    }
}

fn openai_finish_to_stop(finish: &str, has_tool: bool) -> StopReason {
    match finish {
        "length" => StopReason::MaxTokens,
        "tool_calls" | "function_call" => StopReason::ToolUse,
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

/// OpenAI Responses 响应体 → 归一化响应。
pub fn responses_response_to_normal(body: &Value) -> NormalResponse {
    let mut content = Vec::new();
    let mut tool_ids: Vec<(String, String, Value)> = Vec::new();
    if let Some(items) = body.get("output").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => {
                    if let Some(c) = item.get("content").and_then(Value::as_array) {
                        for b in c {
                            if b.get("type").and_then(Value::as_str) == Some("output_text") {
                                content.push(ContentPart::Text {
                                    text: b.get("text").and_then(Value::as_str).unwrap_or_default().into(),
                                });
                            }
                        }
                    }
                }
                Some("reasoning") => {
                    let mut text = String::new();
                    if let Some(s) = item.get("summary").and_then(Value::as_array) {
                        for b in s {
                            if b.get("type").and_then(Value::as_str) == Some("summary_text") {
                                text.push_str(b.get("text").and_then(Value::as_str).unwrap_or_default());
                            }
                        }
                    }
                    if !text.is_empty() {
                        content.push(ContentPart::Thinking { text, signature: None });
                    }
                }
                Some("function_call") => {
                    let raw = item.get("arguments").and_then(Value::as_str).unwrap_or("{}");
                    tool_ids.push((
                        item.get("call_id").and_then(Value::as_str).unwrap_or_default().into(),
                        item.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                        serde_json::from_str(raw).unwrap_or_else(|_| json!({})),
                    ));
                }
                _ => {}
            }
        }
    }
    for (id, name, input) in tool_ids {
        content.push(ContentPart::ToolUse { id, name, input });
    }
    let status = body.get("status").and_then(Value::as_str).unwrap_or("completed");
    let usage = body.get("usage");
    NormalResponse {
        id: body.get("id").and_then(Value::as_str).unwrap_or_default().into(),
        model: body.get("model").and_then(Value::as_str).unwrap_or_default().into(),
        stop_reason: if body.get("incomplete_details").is_some() {
            StopReason::MaxTokens
        } else if content.iter().any(|p| matches!(p, ContentPart::ToolUse { .. })) {
            StopReason::ToolUse
        } else if status == "incomplete" {
            StopReason::MaxTokens
        } else {
            StopReason::EndTurn
        },
        usage: Usage {
            input_tokens: usage
                .and_then(|u| u.get("input_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            output_tokens: usage
                .and_then(|u| u.get("output_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            ..Default::default()
        },
        content,
    }
}

/// Gemini 响应体 → 归一化响应。
pub fn gemini_response_to_normal(body: &Value, model: &str) -> NormalResponse {
    let mut content = Vec::new();
    if let Some(cands) = body.get("candidates").and_then(Value::as_array) {
        if let Some(c) = cands.first() {
            if let Some(ps) = c.get("content").and_then(|x| x.get("parts")).and_then(Value::as_array) {
                for p in ps {
                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                        if p.get("thought").and_then(Value::as_bool) == Some(true) {
                            content.push(ContentPart::Thinking { text: t.into(), signature: None });
                        } else {
                            content.push(ContentPart::text(t));
                        }
                    } else if let Some(f) = p.get("functionCall") {
                        content.push(ContentPart::ToolUse {
                            id: f
                                .get("name")
                                .and_then(Value::as_str)
                                .map(|n| format!("call_{n}"))
                                .unwrap_or_default(),
                            name: f.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                            input: f.get("args").cloned().unwrap_or_else(|| json!({})),
                        });
                    }
                }
            }
        }
    }
    let finish = body
        .pointer("/candidates/0/finishReason")
        .and_then(Value::as_str)
        .unwrap_or("STOP");
    let stop_reason = match finish {
        "MAX_TOKENS" => StopReason::MaxTokens,
        "SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" => StopReason::Refusal,
        "STOP" => {
            if content.iter().any(|p| matches!(p, ContentPart::ToolUse { .. })) {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            }
        }
        other => StopReason::Other(other.into()),
    };
    let um = body.get("usageMetadata");
    NormalResponse {
        id: body.get("responseId").and_then(Value::as_str).unwrap_or_default().into(),
        model: model.into(),
        stop_reason,
        usage: Usage {
            input_tokens: um
                .and_then(|u| u.get("promptTokenCount"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            output_tokens: um
                .and_then(|u| {
                    u.get("candidatesTokenCount").or_else(|| u.get("totalTokenCount"))
                })
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            ..Default::default()
        },
        content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ensure_openai_stream_usage_injects_and_preserves() {
        // 非流式不注入。
        let mut b = json!({"model": "m", "stream": false});
        ensure_openai_stream_usage(&mut b);
        assert!(b.get("stream_options").is_none());

        // 流式缺 stream_options:补 include_usage。
        let mut b = json!({"model": "m", "stream": true});
        ensure_openai_stream_usage(&mut b);
        assert_eq!(b["stream_options"]["include_usage"], json!(true));

        // 已带 include_usage=false 的客户端设置:强制改 true(1.1 目的就是拿准 tokens)。
        let mut b = json!({"stream": true, "stream_options": {"include_usage": false}});
        ensure_openai_stream_usage(&mut b);
        assert_eq!(b["stream_options"]["include_usage"], json!(true));

        // stream_options 带其他字段:保留其余字段,只补 include_usage。
        let mut b = json!({"stream": true, "stream_options": {"foo": 1}});
        ensure_openai_stream_usage(&mut b);
        assert_eq!(b["stream_options"]["foo"], json!(1));
        assert_eq!(b["stream_options"]["include_usage"], json!(true));

        // stream 缺失/非布尔:不动(Responses 协议无此参数,误入也不破坏 body)。
        let mut b = json!({"model": "m"});
        ensure_openai_stream_usage(&mut b);
        assert!(b.get("stream_options").is_none());
    }

    #[test]
    fn gemini_stream_flag_roundtrip() {
        // 必须翻译成流式归一化请求;之前 gemini_to_normal 硬编码 stream:false,
        // 网关把流式请求当非流式发,上游回整块 JSON,客户端按 SSE 解析报
        // "invalid stream chunk"(agy 实测踩中)。
        let body = json!({
            "stream": true,
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}]
        });
        let n = gemini_to_normal(&body, "m").unwrap();
        assert!(n.stream, "body stream=true 应映射到归一化请求 stream");
        // 归一化 → Gemini 上游请求体要带 stream 字段(build_upstream_url 靠它选流式端点)。
        let up = normal_to_gemini(&n);
        assert_eq!(up["stream"], json!(true));
        // 非流式(generateContent)不带 stream 标记。
        let body2 = json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]});
        let n2 = gemini_to_normal(&body2, "m").unwrap();
        assert!(!n2.stream);
        assert_eq!(normal_to_gemini(&n2)["stream"], json!(false));
    }

    #[test]
    fn gemini_tool_schema_types_case_roundtrip() {
        // 复现 agy "invalid arguments: got string, want integer":
        // Gemini 入站的参数 schema 是 OpenAPI 大写类型(STRING/INTEGER/OBJECT),
        // 原样透传给 OpenAI 兼容上游后,弱模型不按 JSON Schema 出牌——
        // 整型参数发成字符串、幻觉参数名。入站必须降小写,出站回大写。
        let body = json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "tools": [{
                "functionDeclarations": [{
                    "name": "RunCommand",
                    "description": "run",
                    "parameters": {
                        "type": "OBJECT",
                        "properties": {
                            "CommandLine": {"type": "STRING"},
                            "WaitMsBeforeAsync": {"type": "INTEGER"},
                            "flags": {"type": "ARRAY", "items": {"type": "STRING"}},
                        },
                        "required": ["CommandLine"],
                    },
                }]
            }]
        });
        let n = gemini_to_normal(&body, "m").unwrap();
        let schema = &n.tools[0].schema;
        assert_eq!(schema["type"], json!("object"), "入站 schema 类型应降为小写");
        assert_eq!(schema["properties"]["WaitMsBeforeAsync"]["type"], json!("integer"));
        assert_eq!(schema["properties"]["flags"]["items"]["type"], json!("string"));
        assert_eq!(schema["required"], json!(["CommandLine"]), "非 type 键原样保留");
        // 数组形态的可空类型(["STRING","NULL"])也降小写。
        let body_nullable = json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "tools": [{
                "functionDeclarations": [{
                    "name": "T",
                    "description": "t",
                    "parameters": {
                        "type": "OBJECT",
                        "properties": {"opt": {"type": ["STRING", "NULL"]}},
                    },
                }]
            }]
        });
        let n3 = gemini_to_normal(&body_nullable, "m").unwrap();
        assert_eq!(
            n3.tools[0].schema["properties"]["opt"]["type"],
            json!(["string", "null"]),
            "数组形态类型也降小写"
        );
        // 出站回大写:直连 Gemini 上游按 OpenAPI 大写校验。
        let up = normal_to_gemini(&n);
        let decl = &up["tools"][0]["functionDeclarations"][0];
        assert_eq!(decl["parameters"]["type"], json!("OBJECT"));
        assert_eq!(decl["parameters"]["properties"]["WaitMsBeforeAsync"]["type"], json!("INTEGER"));
        assert_eq!(decl["parameters"]["properties"]["CommandLine"]["type"], json!("STRING"));
    }

    #[test]
    fn gemini_parameters_json_schema_is_parsed() {
        // agy(新版 google-genai SDK)把工具 schema 放 `parametersJsonSchema`
        // (标准 JSON Schema,类型本就小写),不放旧的 `parameters`。
        // 之前只认 `parameters`,agy 全部工具的参数 schema 丢失——出站模型
        // 不知道参数类型,幻觉参数名(command)、把整型发成字符串;
        // 本地 coerce 修复也拿不到对照表。
        let body = json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "tools": [{
                "functionDeclarations": [{
                    "name": "run_command",
                    "description": "run",
                    "parametersJsonSchema": {
                        "type": "object",
                        "properties": {
                            "CommandLine": {"type": "string"},
                            "WaitMsBeforeAsync": {"type": "integer"},
                        },
                        "required": ["CommandLine", "WaitMsBeforeAsync"],
                    },
                }]
            }]
        });
        let n = gemini_to_normal(&body, "m").unwrap();
        assert_eq!(n.tools.len(), 1);
        assert_eq!(
            n.tools[0].schema["properties"]["WaitMsBeforeAsync"]["type"],
            json!("integer"),
            "parametersJsonSchema 应被解析进工具 schema"
        );
        // coerce 现在能对照修复:字符串整数 → 数值。
        let mut args = json!({"CommandLine": "dir", "WaitMsBeforeAsync": "100"});
        coerce_tool_args(&n.tools[0].schema, &mut args);
        assert_eq!(args["WaitMsBeforeAsync"], json!(100), "字符串整数应修回数值");
        // 旧 `parameters` 仍优先(两者都在时取旧字段,行为不变)。
        let both = json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "tools": [{
                "functionDeclarations": [{
                    "name": "t",
                    "parameters": {"type": "OBJECT", "properties": {"a": {"type": "STRING"}}},
                    "parametersJsonSchema": {"type": "object", "properties": {"b": {"type": "integer"}}},
                }]
            }]
        });
        let n2 = gemini_to_normal(&both, "m").unwrap();
        assert!(n2.tools[0].schema["properties"].get("a").is_some());
        assert!(n2.tools[0].schema["properties"].get("b").is_none());
    }

    #[test]
    fn openai_text_reply_is_not_tool_use() {
        // 纯文本回复不能被标成 tool_use,否则 Claude Code 会去找不存在的 tool_use 块。
        let body = json!({
            "id": "chatcmpl-1",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "你好"},
                "finish_reason": "stop"
            }]
        });
        let n = openai_response_to_normal(&body);
        assert_eq!(n.stop_reason, StopReason::EndTurn);
        let out = crate::stream::normal_to_anthropic_response(&n);
        assert_eq!(out["stop_reason"], "end_turn");
    }

    #[test]
    fn tool_result_image_blocks_are_kept() {
        // Read 等工具以 tool_result.content 里的 image 块回传图片:
        // 之前只收 text 块,图片被静默丢弃 → 模型只看到 [Image: ...] 占位文本。
        let body = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "读图"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "a.png"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": [
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}
                    ]}
                ]}
            ]
        });
        let n = anthropic_to_normal(&body).unwrap();
        // 回传消息应同时含 ToolResult 与 Image 两个部件。
        let last = n.messages.last().unwrap();
        assert!(last.content.iter().any(|p| matches!(p, ContentPart::ToolResult { .. })));
        assert!(last.content.iter().any(|p| matches!(p, ContentPart::Image { .. })));
        // Anthropic 原样回渲染:image 块仍在 tool_result 之后。
        let ant = normal_to_anthropic(&n, 1024);
        let blocks = ant["messages"][2]["content"].as_array().unwrap();
        assert!(blocks.iter().any(|b| b["type"] == "image"));
        // 翻译成 OpenAI:图片以 image_url 形式保留。
        let oai = normal_to_openai(&n);
        let has_image_url = oai["messages"].as_array().unwrap().iter().any(|m| {
            m["content"].as_array().map(|c| {
                c.iter().any(|b| b["type"] == "image_url")
            }) == Some(true)
        });
        assert!(has_image_url, "OpenAI 翻译应保留 tool_result 里的图片");
    }

    #[test]
    fn openai_tool_call_is_tool_use() {
        let body = json!({
            "id": "chatcmpl-2",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{"id": "call_1", "type": "function",
                        "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}}]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let n = openai_response_to_normal(&body);
        assert_eq!(n.stop_reason, StopReason::ToolUse);
    }

    #[test]
    fn anthropic_in_and_out_roundtrip() {        let body = json!({
            "model": "claude-opus-5-5",
            "max_tokens": 1024,
            "system": "你是助手",
            "messages": [
                {"role": "user", "content": "你好"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "t1", "name": "read", "input": {"path": "a.txt"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "文件内容"}
                ]}
            ],
            "tools": [{"name": "read", "description": "读文件", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}}],
            "tool_choice": {"type": "auto"}
        });
        let n = anthropic_to_normal(&body).unwrap();
        assert_eq!(n.messages.len(), 3);
        assert_eq!(n.tools.len(), 1);
        assert!(matches!(n.tool_choice, ToolChoice::Auto));

        let out = normal_to_anthropic(&n, 8192);
        assert_eq!(out["max_tokens"], 1024);
        assert_eq!(out["messages"].as_array().unwrap().len(), 3);
        assert_eq!(out["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(out["messages"][2]["content"][0]["type"], "tool_result");
    }

    #[test]
    fn openai_in_translation() {
        let body = json!({
            "model": "deepseek-chat",
            "messages": [
                {"role": "system", "content": "你是助手"},
                {"role": "user", "content": "天气如何"},
                {"role": "assistant", "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "weather", "arguments": "{\"city\":\"北京\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "晴,25 度"},
                {"role": "user", "content": "谢谢"}
            ],
            "tools": [{"type": "function", "function": {
                "name": "weather",
                "description": "查天气",
                "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
            }}]
        });
        let n = openai_to_normal(&body).unwrap();
        assert_eq!(n.system, vec!["你是助手"]);
        assert_eq!(n.messages.len(), 3); // user / assistant(tool_use) / user(tool_result+text)
        assert_eq!(n.tools.len(), 1);

        // 再渲染回 Anthropic:tool_result 必须在 user 消息里且 id 对应。
        let ant = normal_to_anthropic(&n, 8192);
        let msgs = ant["messages"].as_array().unwrap();
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(msgs[2]["content"][0]["tool_use_id"], "call_1");
    }

    #[test]
    fn coerce_tool_args_repairs_stringified_values() {
        // 复现 agy "invalid arguments: got string, want integer":
        // csii glm-5.3-flash 在 agy 大工具集上下文里,从第一次工具调用起就把
        // 整型参数输出成字符串("WaitMsBeforeAsync":"10000"),客户端按 schema
        // 校验直接失败。按 schema 修复为正确类型。
        let schema = json!({
            "type": "object",
            "properties": {
                "CommandLine": {"type": "string"},
                "WaitMsBeforeAsync": {"type": "integer"},
                "TimeoutSeconds": {"type": "number"},
                "Verbose": {"type": "boolean"},
                "flags": {"type": "array", "items": {"type": "integer"}},
            }
        });
        let mut input = json!({
            "CommandLine": "echo hi",
            "WaitMsBeforeAsync": "10000",
            "TimeoutSeconds": "2.5",
            "Verbose": "true",
            "flags": ["1", "2"],
        });
        coerce_tool_args(&schema, &mut input);
        assert_eq!(input["WaitMsBeforeAsync"], json!(10000), "整数字符串 → 数值");
        assert_eq!(input["TimeoutSeconds"], json!(2.5), "数字字符串 → 浮点");
        assert_eq!(input["Verbose"], json!(true), "布尔字符串 → 布尔");
        assert_eq!(input["flags"], json!([1, 2]), "数组元素递归修复");
        assert_eq!(
            input["CommandLine"], json!("echo hi"),
            "string 字段原样保留"
        );
    }

    #[test]
    fn coerce_tool_args_handles_double_serialized_and_unknown_fields() {
        let schema = json!({
            "type": "object",
            "properties": {
                "WaitMsBeforeAsync": {"type": "INTEGER"},
                "opts": {"type": "object", "properties": {"depth": {"type": "integer"}}},
            }
        });
        // 双重序列化:值是 JSON 字符串,内容还是字符串。
        let mut input = json!({"WaitMsBeforeAsync": "\"10000\""});
        coerce_tool_args(&schema, &mut input);
        assert_eq!(input["WaitMsBeforeAsync"], json!(10000));
        // 整包字符串化的对象 → 解析回来并递归修复。
        let mut input2 = json!({"opts": "{\"depth\":\"3\"}"});
        coerce_tool_args(&schema, &mut input2);
        assert_eq!(input2["opts"]["depth"], json!(3));
        // 不在 schema 里的字段不动;解析不出来的不动。
        let mut input3 = json!({"WaitMsBeforeAsync": "not-a-number", "extra": "10000"});
        coerce_tool_args(&schema, &mut input3);
        assert_eq!(input3["WaitMsBeforeAsync"], json!("not-a-number"));
        assert_eq!(input3["extra"], json!("10000"));
        // 真整数已经正确时不动。
        let mut input4 = json!({"WaitMsBeforeAsync": 5});
        coerce_tool_args(&schema, &mut input4);
        assert_eq!(input4["WaitMsBeforeAsync"], json!(5));
    }

    #[test]
    fn coerce_nreq_and_response_tool_args() {
        let tool = ToolDef {
            name: "Bash".into(),
            description: String::new(),
            schema: json!({"type": "object", "properties": {"timeout_ms": {"type": "integer"}}}),
        };
        // 入站方向:历史里 string 化的参数发上游前修回(模型照抄历史坏模式)。
        let body = json!({
            "contents": [
                {"role": "user", "parts": [{"text": "hi"}]},
                {"role": "model", "parts": [{"functionCall": {"name": "Bash", "args": {"timeout_ms": "5000"}}}]},
                {"role": "user", "parts": [{"functionResponse": {"name": "Bash", "response": {"ok": true}}}]}
            ],
            "tools": [{"functionDeclarations": [{
                "name": "Bash", "description": "run",
                "parameters": {"type": "OBJECT", "properties": {"timeout_ms": {"type": "INTEGER"}}}
            }]}]
        });
        let mut n = gemini_to_normal(&body, "m").unwrap();
        coerce_nreq_tool_args(&mut n);
        match &n.messages[1].content[0] {
            ContentPart::ToolUse { input, .. } => {
                assert_eq!(input["timeout_ms"], json!(5000), "历史里 string 化整数修回");
            }
            other => panic!("应为 ToolUse: {other:?}"),
        }
        // 出站方向:非流式响应里的工具参数修回。
        let mut resp = NormalResponse {
            id: "r".into(),
            model: "m".into(),
            stop_reason: StopReason::ToolUse,
            usage: Usage::default(),
            content: vec![ContentPart::ToolUse {
                id: "call_1".into(),
                name: "Bash".into(),
                input: json!({"timeout_ms": "5000"}),
            }],
        };
        coerce_response_tool_args(&mut resp, &[tool]);
        match &resp.content[0] {
            ContentPart::ToolUse { input, .. } => {
                assert_eq!(input["timeout_ms"], json!(5000), "响应里 string 化整数修回");
            }
            other => panic!("应为 ToolUse: {other:?}"),
        }
    }

    #[test]
    fn gemini_in_translation() {
        let body = json!({
            "contents": [
                {"role": "user", "parts": [{"text": "你好"}]},
                {"role": "model", "parts": [{"functionCall": {"name": "weather", "args": {"city": "北京"}}}]},
                {"role": "user", "parts": [{"functionResponse": {"name": "weather", "response": {"temp": 25}}}]}
            ],
            "tools": [{"functionDeclarations": [{
                "name": "weather", "description": "查天气",
                "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
            }]}],
            "generationConfig": {"maxOutputTokens": 512}
        });
        let n = gemini_to_normal(&body, "gemini-2.5-pro").unwrap();
        assert_eq!(n.model, "gemini-2.5-pro");
        assert_eq!(n.max_tokens, Some(512));
        assert_eq!(n.messages.len(), 3);

        // 渲染回 OpenAI:functionResponse → role:tool。
        let oai = normal_to_openai(&n);
        let msgs = oai["messages"].as_array().unwrap();
        assert!(msgs.iter().any(|m| m["role"] == "tool" && m["tool_call_id"] == "call_weather"));
    }

    #[test]
    fn responses_in_translation() {
        let body = json!({
            "model": "gpt-5.2",
            "instructions": "be brief",
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]},
                {"type": "function_call", "call_id": "c9", "name": "f", "arguments": "{\"a\":1}"},
                {"type": "function_call_output", "call_id": "c9", "output": "42"}
            ],
            "tools": [{"type": "function", "name": "f", "parameters": {"type": "object"}}]
        });
        let n = responses_to_normal(&body).unwrap();
        assert_eq!(n.system, vec!["be brief"]);
        // user 文本 + assistant 工具调用 + user 工具结果。
        assert_eq!(n.messages.len(), 3);

        let ant = normal_to_anthropic(&n, 4096);
        assert_eq!(ant["messages"][2]["content"][0]["type"], "tool_result");
    }

    #[test]
    fn image_translation_openai_to_anthropic() {
        let body = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "这是什么"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
                ]}
            ]
        });
        let n = openai_to_normal(&body).unwrap();
        let ant = normal_to_anthropic(&n, 1024);
        let blocks = ant["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["media_type"], "image/png");
    }
}
