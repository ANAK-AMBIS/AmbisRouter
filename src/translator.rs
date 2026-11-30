use serde_json::{json, Map, Value};

use crate::contracts::{BridgeError, Format, RequestTranslator};

const OPENAI_MARKERS: &[&str] = &[
    "stream_options",
    "response_format",
    "logprobs",
    "n",
    "presence_penalty",
    "frequency_penalty",
    "logit_bias",
    "user",
];

pub struct FormatTranslator;

impl FormatTranslator {
    pub fn new() -> Self {
        Self
    }
}

impl Default for FormatTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestTranslator for FormatTranslator {
    fn detect(&self, body: &Value) -> Format {
        // `input` tanpa `messages` = Responses API.
        if body.get("messages").is_none() {
            if let Some(input) = body.get("input") {
                if input.is_string() || input.is_array() {
                    return Format::OpenAiResponses;
                }
            }
        }
        if body.get("request").and_then(|r| r.get("contents")).is_some()
            && body.get("userAgent").and_then(Value::as_str) == Some("antigravity")
        {
            return Format::Antigravity;
        }
        if body.get("contents").map_or(false, Value::is_array) {
            return Format::Gemini;
        }
        if OPENAI_MARKERS.iter().any(|k| body.get(*k).is_some()) {
            return Format::OpenAI;
        }
        if looks_claude(body) {
            return Format::Claude;
        }
        Format::OpenAI
    }

    fn translate(&self, body: &Value, from: Format, to: Format) -> Result<Value, BridgeError> {
        if from == to {
            return Ok(body.clone());
        }
        match (from, to) {
            (Format::OpenAI, Format::OpenAiResponses) => Ok(openai_to_responses(body)),
            (Format::OpenAiResponses, Format::OpenAI) => Ok(responses_to_openai(body)),
            (Format::OpenAI, Format::Claude) => Ok(openai_to_claude(body)),
            (Format::Claude, Format::OpenAI) => Ok(claude_to_openai(body)),
            _ => Err(BridgeError::Translate(format!(
                "unsupported translation: {from:?} -> {to:?}"
            ))),
        }
    }
}

fn looks_claude(body: &Value) -> bool {
    let Some(msgs) = body.get("messages").and_then(Value::as_array) else {
        return false;
    };
    let mut has_text = false;
    let mut signal = body.get("system").is_some() || body.get("anthropic_version").is_some();
    for msg in msgs {
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => has_text = true,
                Some("tool_use") | Some("tool_result") => signal = true,
                Some("image")
                    if block
                        .get("source")
                        .and_then(|s| s.get("type"))
                        .and_then(Value::as_str)
                        == Some("base64") =>
                {
                    signal = true
                }
                _ => {}
            }
        }
    }
    has_text && signal
}

fn obj(m: &Value) -> Map<String, Value> {
    m.as_object().cloned().unwrap_or_default()
}

fn content_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(items) => items
            .iter()
            .filter_map(|b| match b {
                Value::String(s) => Some(s.clone()),
                Value::Object(_) => b
                    .get("text")
                    .or_else(|| b.get("content"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

// ---- OpenAI <-> Responses ----

fn openai_to_responses(body: &Value) -> Value {
    let mut out = body.clone();
    let Some(msgs) = body.get("messages").and_then(Value::as_array) else {
        return out; // ponytail: tanpa messages, biarkan apa adanya
    };
    let input: Vec<Value> = msgs.iter().flat_map(openai_msg_to_response_items).collect();
    let Some(o) = out.as_object_mut() else { return out };
    o.insert("input".into(), json!(input));
    o.remove("messages");
    out
}

fn openai_msg_to_response_items(m: &Value) -> Vec<Value> {
    let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
    let mut items = Vec::new();
    if role == "tool" {
        items.push(json!({
            "type": "function_call_output",
            "call_id": m.get("tool_call_id").and_then(Value::as_str).unwrap_or(""),
            "output": content_to_text(m.get("content").unwrap_or(&Value::Null)),
        }));
        return items;
    }
    let content = m.get("content").unwrap_or(&Value::Null);
    let mapped = match content {
        Value::String(s) => Value::String(s.clone()),
        Value::Array(parts) => Value::Array(parts.iter().map(|p| openai_part_to_response(p, role)).collect()),
        Value::Null => Value::Null,
        other => other.clone(),
    };
    if mapped != Value::Null {
        items.push(json!({ "role": role, "content": mapped }));
    }
    if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
        for tc in calls {
            let f = tc.get("function").unwrap_or(&Value::Null);
            items.push(json!({
                "type": "function_call",
                "call_id": tc.get("id").and_then(Value::as_str).unwrap_or(""),
                "name": f.get("name").and_then(Value::as_str).unwrap_or(""),
                "arguments": f.get("arguments").and_then(Value::as_str).unwrap_or("{}"),
            }));
        }
    }
    items
}

fn openai_part_to_response(p: &Value, role: &str) -> Value {
    let typ = p.get("type").and_then(Value::as_str).unwrap_or("");
    let text_key = if role == "assistant" { "output_text" } else { "input_text" };
    match typ {
        "text" => json!({ "type": text_key, "text": p.get("text").cloned().unwrap_or(Value::Null) }),
        "image_url" => {
            let u = p.get("image_url").unwrap_or(&Value::Null);
            let url = u
                .get("url")
                .or(Some(u))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            json!({ "type": "input_image", "image_url": url })
        }
        _ => p.clone(), // ponytail: part asing dilewatkan
    }
}

fn responses_to_openai(body: &Value) -> Value {
    let mut out = body.clone();
    let Some(input) = body.get("input") else { return out };
    let items: Vec<Value> = match input {
        Value::String(s) => vec![json!({ "role": "user", "content": s })],
        Value::Array(v) => v.iter().flat_map(response_item_to_openai).collect(),
        _ => return out,
    };
    let Some(o) = out.as_object_mut() else { return out };
    o.insert("messages".into(), json!(items));
    o.remove("input");
    out
}

fn response_item_to_openai(item: &Value) -> Vec<Value> {
    if let Some(s) = item.as_str() {
        return vec![json!({ "role": "user", "content": s })];
    }
    let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
    match typ {
        "function_call" => vec![json!({
            "role": "assistant",
            "content": Value::Null,
            "tool_calls": [{
                "id": item.get("call_id").and_then(Value::as_str).unwrap_or(""),
                "type": "function",
                "function": {
                    "name": item.get("name").and_then(Value::as_str).unwrap_or(""),
                    "arguments": item.get("arguments").and_then(Value::as_str).unwrap_or("{}"),
                },
            }],
        })],
        "function_call_output" => vec![json!({
            "role": "tool",
            "tool_call_id": item.get("call_id").and_then(Value::as_str).unwrap_or(""),
            "content": content_to_text(item.get("output").unwrap_or(&Value::Null)),
        })],
        _ => {
            if item.get("role").is_none() {
                return vec![item.clone()]; // ponytail: item asing dilewatkan
            }
            let mut m = obj(item);
            m.remove("type");
            let mapped = match m.get("content").unwrap_or(&Value::Null) {
                Value::String(s) => Value::String(s.clone()),
                Value::Array(parts) => Value::Array(parts.iter().map(response_part_to_openai).collect()),
                other => other.clone(),
            };
            m.insert("content".into(), mapped);
            vec![Value::Object(m)]
        }
    }
}

fn response_part_to_openai(p: &Value) -> Value {
    match p.get("type").and_then(Value::as_str).unwrap_or("") {
        "input_text" | "output_text" | "summary_text" | "text" => json!({
            "type": "text",
            "text": p.get("text").cloned().unwrap_or(Value::Null),
        }),
        "input_image" => json!({
            "type": "image_url",
            "image_url": { "url": p.get("image_url").and_then(Value::as_str).unwrap_or("") },
        }),
        _ => p.clone(),
    }
}

// ---- OpenAI <-> Claude ----

fn openai_to_claude(body: &Value) -> Value {
    let mut out = body.clone();
    let Some(msgs) = body.get("messages").and_then(Value::as_array) else {
        return out;
    };
    let mut system: Vec<String> = Vec::new();
    let mut converted = Vec::new();
    for m in msgs {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
        if role == "system" {
            let text = content_to_text(m.get("content").unwrap_or(&Value::Null));
            if !text.is_empty() {
                system.push(text);
            }
            continue;
        }
        let mut msg = obj(m);
        msg.remove("role");
        msg.remove("content");
        msg.remove("tool_calls");
        msg.remove("tool_call_id");
        let mut blocks: Vec<Value> = Vec::new();
        match role {
            "tool" => {
                blocks.push(json!({
                    "type": "tool_result",
                    "tool_use_id": m.get("tool_call_id").and_then(Value::as_str).unwrap_or(""),
                    "content": content_to_text(m.get("content").unwrap_or(&Value::Null)),
                }));
                msg.insert("role".into(), json!("user"));
            }
            "assistant" => {
                push_claude_blocks(&mut blocks, m.get("content").unwrap_or(&Value::Null));
                if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                    blocks.extend(calls.iter().map(tool_call_to_use));
                }
                msg.insert("role".into(), json!("assistant"));
            }
            _ => {
                push_claude_blocks(&mut blocks, m.get("content").unwrap_or(&Value::Null));
                msg.insert("role".into(), json!(role));
            }
        }
        msg.insert("content".into(), json!(blocks));
        converted.push(Value::Object(msg));
    }
    let Some(o) = out.as_object_mut() else { return out };
    o.insert("messages".into(), json!(converted));
    if !system.is_empty() {
        o.insert("system".into(), json!(system.join("\n\n")));
    }
    out
}

fn push_claude_blocks(blocks: &mut Vec<Value>, content: &Value) {
    match content {
        Value::String(s) => {
            if !s.is_empty() {
                blocks.push(json!({ "type": "text", "text": s }));
            }
        }
        Value::Array(parts) => {
            for p in parts {
                match p.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => blocks.push(json!({
                        "type": "text",
                        "text": p.get("text").cloned().unwrap_or(Value::Null),
                    })),
                    "image_url" => blocks.push(json!({
                        "type": "image",
                        "source": image_url_to_source(p),
                    })),
                    _ => blocks.push(p.clone()), // ponytail: block asing dilewatkan
                }
            }
        }
        Value::Null => {}
        other => blocks.push(json!({ "type": "text", "text": other.to_string() })),
    }
}

fn image_url_to_source(p: &Value) -> Value {
    let u = p.get("image_url").unwrap_or(&Value::Null);
    let url = u
        .get("url")
        .or(Some(u))
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(rest) = url.strip_prefix("data:") {
        if let Some((media, data)) = rest.split_once(";base64,").or_else(|| rest.split_once(',')) {
            return json!({ "type": "base64", "media_type": media, "data": data });
        }
    }
    // ponytail: URL non-data dibungkus base64; tambahkan source "url" bila perlu.
    json!({ "type": "base64", "media_type": "image/png", "data": url })
}

fn tool_call_to_use(tc: &Value) -> Value {
    let f = tc.get("function").unwrap_or(&Value::Null);
    let args = f.get("arguments").cloned().unwrap_or(Value::Null);
    let input = match args {
        Value::String(s) => serde_json::from_str(&s).unwrap_or_else(|_| Value::String(s)),
        other => other,
    };
    json!({
        "type": "tool_use",
        "id": tc.get("id").and_then(Value::as_str).unwrap_or(""),
        "name": f.get("name").and_then(Value::as_str).unwrap_or(""),
        "input": input,
    })
}

fn claude_to_openai(body: &Value) -> Value {
    let mut out = body.clone();
    let mut messages = Vec::new();
    if let Some(sys) = body.get("system") {
        let text = content_to_text(sys);
        if !text.is_empty() {
            messages.push(json!({ "role": "system", "content": text }));
        }
    }
    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        for m in msgs {
            convert_claude_message(m, &mut messages);
        }
    }
    let Some(o) = out.as_object_mut() else { return out };
    o.insert("messages".into(), json!(messages));
    o.remove("system");
    out
}

fn convert_claude_message(m: &Value, out: &mut Vec<Value>) {
    let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
    let mut msg = obj(m);
    msg.remove("role");
    msg.remove("content");
    let mut texts: Vec<String> = Vec::new();
    let mut parts: Vec<Value> = Vec::new();
    let mut calls: Vec<Value> = Vec::new();
    let mut results: Vec<Value> = Vec::new();
    if let Some(blocks) = m.get("content").and_then(Value::as_array) {
        for b in blocks {
            match b.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        texts.push(t.to_owned());
                    }
                }
                "image" => parts.push(image_block_to_url(b)),
                "tool_use" => calls.push(tool_use_to_call(b)),
                "tool_result" => results.push(json!({
                    "role": "tool",
                    "tool_call_id": b.get("tool_use_id").and_then(Value::as_str).unwrap_or(""),
                    "content": content_to_text(b.get("content").unwrap_or(&Value::Null)),
                })),
                _ => parts.push(b.clone()), // ponytail: block asing dilewatkan
            }
        }
    }
    // Claude taruh tool_result di message user; bila itu satu-satunya isi,
    // jangan keluarkan message user kosong (ponytail: hasil tool saja cukup).
    if !results.is_empty() && texts.is_empty() && parts.is_empty() && calls.is_empty() {
        out.extend(results);
        return;
    }
    let text = texts.join("\n");
    let content = if parts.is_empty() {
        if text.is_empty() && role == "assistant" {
            Value::Null
        } else {
            Value::String(text)
        }
    } else {
        let mut arr = Vec::new();
        if !text.is_empty() {
            arr.push(json!({ "type": "text", "text": text }));
        }
        arr.extend(parts);
        Value::Array(arr)
    };
    msg.insert("role".into(), json!(role));
    msg.insert("content".into(), content);
    if !calls.is_empty() {
        msg.insert("tool_calls".into(), json!(calls));
    }
    out.push(Value::Object(msg));
    out.extend(results);
}

fn image_block_to_url(b: &Value) -> Value {
    let src = b.get("source").unwrap_or(&Value::Null);
    let url = match src.get("type").and_then(Value::as_str).unwrap_or("") {
        "base64" => format!(
            "data:{};base64,{}",
            src.get("media_type").and_then(Value::as_str).unwrap_or("image/png"),
            src.get("data").and_then(Value::as_str).unwrap_or("")
        ),
        "url" => src.get("url").and_then(Value::as_str).unwrap_or("").to_owned(),
        _ => src.to_string(), // ponytail: source asing dilewatkan sebagai string
    };
    json!({ "type": "image_url", "image_url": { "url": url } })
}

fn tool_use_to_call(b: &Value) -> Value {
    let input = b.get("input").cloned().unwrap_or_else(|| json!({}));
    let arguments = match input {
        Value::String(s) => s,
        other => other.to_string(),
    };
    json!({
        "id": b.get("id").and_then(Value::as_str).unwrap_or(""),
        "type": "function",
        "function": {
            "name": b.get("name").and_then(Value::as_str).unwrap_or(""),
            "arguments": arguments,
        },
    })
}
