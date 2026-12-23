//! Helper response-translate — port `open-sse/translator/concerns/claudeMessage.js`,
//! `open-sse/translator/response/ollama-to-openai.js`, `open-sse/transformer/streamToJsonConverter.js`,
//! `open-sse/translator/concerns/reasoning.js`, dan bagian response `opencodeFingerprint.js`.
//! (Fase 4C-B). Murni, tanpa jaringan.

use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Map, Value};

use crate::translator::responses_stream::{openai_usage_to_responses, tool_item};
use crate::translator::to_claude_stream::openai_usage_to_claude;

/// Schema const — padanan `open-sse/translator/schema/index.js`.
pub mod schema {
    pub const ROLE_ASSISTANT: &str = "assistant";
    pub const RESPONSES_ITEM_REASONING: &str = "reasoning";
    pub const RESPONSES_ITEM_SUMMARY_TEXT: &str = "summary_text";
    pub const RESPONSES_ITEM_MESSAGE: &str = "message";
    pub const RESPONSES_ITEM_OUTPUT_TEXT: &str = "output_text";
    pub const RESPONSES_ITEM_FUNCTION_CALL: &str = "function_call";
    pub const RESPONSES_ITEM_CUSTOM_TOOL_CALL: &str = "custom_tool_call";
    pub const OPENAI_BLOCK_FUNCTION: &str = "function";
    pub const OPENAI_FINISH_TOOL_CALLS: &str = "tool_calls";
    pub const CLAUDE_BLOCK_THINKING: &str = "thinking";
    pub const CLAUDE_BLOCK_TEXT: &str = "text";
    pub const CLAUDE_BLOCK_TOOL_USE: &str = "tool_use";
}

/// `extractReasoningText` dari `open-sse/translator/concerns/reasoning.js`.
pub fn extract_reasoning_text(delta: &Value) -> String {
    if !delta.is_object() {
        return String::new();
    }
    if let Some(s) = delta.get("reasoning_content").and_then(Value::as_str) {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Some(s) = delta.get("reasoning").and_then(Value::as_str) {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
        let mut out = String::new();
        for d in details {
            if let Some(s) = d.as_str() {
                out.push_str(s);
            } else {
                let s = d
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| d.get("content").and_then(Value::as_str))
                    .unwrap_or("");
                out.push_str(s);
            }
        }
        return out;
    }
    String::new()
}

/// `parseToolArguments` dari `open-sse/translator/concerns/claudeMessage.js`.
fn parse_tool_arguments(value: &Value) -> Value {
    match value {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({})),
        v if v.is_object() => v.clone(),
        _ => json!({}),
    }
}

/// `fromOpenAIFinish` (subset) — finish_reason OpenAI → Claude stop_reason.
fn from_openai_finish(finish: Option<&str>) -> Option<String> {
    match finish {
        Some("stop") | Some("end_turn") => Some("end_turn".to_string()),
        Some("tool_calls") | Some("function_call") => Some("tool_use".to_string()),
        Some("length") | Some("max_tokens") => Some("max_tokens".to_string()),
        Some("content_filter") => Some("refusal".to_string()),
        Some(other) => Some(other.to_string()),
        None => None,
    }
}

/// `openAICompletionToClaudeMessage` — body chat.completion → Claude message.
pub fn open_ai_completion_to_claude_message(response_body: &Value) -> Value {
    let choice = response_body.get("choices").and_then(|c| c.get(0));
    let Some(choice) = choice else {
        return response_body.clone();
    };
    let message = choice.get("message").cloned().unwrap_or_else(|| json!({}));
    let mut content: Vec<Value> = Vec::new();

    let mut reasoning = extract_reasoning_text(&message);
    if reasoning.is_empty() {
        reasoning = extract_reasoning_text(&message["provider_specific_fields"]);
    }
    if !reasoning.is_empty() {
        content.push(json!({ "type": schema::CLAUDE_BLOCK_THINKING, "thinking": reasoning, "signature": "" }));
    }
    if let Some(text) = message.get("content").and_then(Value::as_str) {
        if !text.is_empty() {
            content.push(json!({ "type": schema::CLAUDE_BLOCK_TEXT, "text": text }));
        }
    }
    if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (i, tool_call) in tool_calls.iter().enumerate() {
            let fnv = tool_call.get("function").cloned().unwrap_or_else(|| json!({}));
            content.push(json!({
                "type": schema::CLAUDE_BLOCK_TOOL_USE,
                "id": tool_call.get("id").and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("toolu_{}_{}", now_ms(), content.len() + i)),
                "name": fnv.get("name").and_then(Value::as_str)
                    .or_else(|| tool_call.get("name").and_then(Value::as_str))
                    .unwrap_or(""),
                "input": parse_tool_arguments(&fnv.get("arguments").cloned().or_else(|| tool_call.get("arguments").cloned()).unwrap_or_else(|| json!({}))),
            }));
        }
    }
    if content.is_empty() {
        content.push(json!({ "type": schema::CLAUDE_BLOCK_TEXT, "text": "" }));
    }

    let usage = response_body.get("usage").cloned().unwrap_or_else(|| json!({}));
    let id = response_body
        .get("id")
        .and_then(Value::as_str)
        .map(|s| s.strip_prefix("chatcmpl-").unwrap_or(s).to_string())
        .unwrap_or_else(|| format!("msg_{}", now_ms()));
    let stop_reason = from_openai_finish(choice.get("finish_reason").and_then(Value::as_str))
        .unwrap_or_else(|| "end_turn".to_string());

    json!({
        "id": id,
        "type": schema::RESPONSES_ITEM_MESSAGE,
        "role": schema::ROLE_ASSISTANT,
        "model": response_body.get("model").and_then(Value::as_str).unwrap_or("claude"),
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": openai_usage_to_claude(&usage),
    })
}

/// `toOpenAIFinish` (subset) — done_reason Ollama → finish_reason OpenAI.
fn to_openai_finish(done_reason: Option<&str>) -> String {
    match done_reason {
        Some("stop") | Some("end_turn") => "stop".to_string(),
        Some("tool_calls") | Some("tool_use") => "tool_calls".to_string(),
        Some("length") | Some("max_tokens") => "length".to_string(),
        _ => "stop".to_string(),
    }
}

/// Konversi tool_calls Ollama → OpenAI.
fn convert_tool_calls(tool_calls: &Value) -> Vec<Value> {
    let Some(arr) = tool_calls.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .enumerate()
        .map(|(i, tc)| {
            let fnv = tc.get("function").cloned().unwrap_or_else(|| json!({}));
            let index = tc.get("function").and_then(|f| f.get("index")).and_then(Value::as_u64).map(|v| v as usize).unwrap_or(i);
            let arguments = match fnv.get("arguments") {
                Some(Value::String(s)) => s.clone(),
                other => serde_json::to_string(&other.cloned().unwrap_or_else(|| json!({}))).unwrap_or_else(|_| "{}".to_string()),
            };
            json!({
                "index": index,
                "id": tc.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("call_{}", now_ms())),
                "type": schema::OPENAI_BLOCK_FUNCTION,
                "function": { "name": fnv.get("name").and_then(Value::as_str).unwrap_or(""), "arguments": arguments },
            })
        })
        .collect()
}

/// `extractUsage` untuk Ollama non-streaming.
fn ollama_usage(body: &Value) -> Value {
    let prompt = body.get("prompt_eval_count").and_then(Value::as_u64).unwrap_or(0);
    let completion = body.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
    json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
    })
}

/// `ollamaBodyToOpenAI` — body non-streaming Ollama → chat.completion.
pub fn ollama_body_to_openai(body: &Value) -> Value {
    let msg = body.get("message").cloned().unwrap_or_else(|| json!({}));
    let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
    let thinking = msg.get("thinking").and_then(Value::as_str).unwrap_or("");
    let tool_calls = msg.get("tool_calls").cloned().unwrap_or_else(|| json!([]));
    let tool_calls = tool_calls.as_array().cloned().unwrap_or_default();

    let mut message = Map::new();
    message.insert("role".into(), json!(schema::ROLE_ASSISTANT));
    if !content.is_empty() {
        message.insert("content".into(), json!(content));
    }
    if !thinking.is_empty() {
        message.insert("reasoning_content".into(), json!(thinking));
    }
    if !tool_calls.is_empty() {
        message.insert("tool_calls".into(), json!(convert_tool_calls(&json!(tool_calls))));
    }
    if message.get("content").is_none() && message.get("tool_calls").is_none() {
        message.insert("content".into(), json!(""));
    }

    let mut finish_reason = to_openai_finish(body.get("done_reason").and_then(Value::as_str));
    if !tool_calls.is_empty() {
        finish_reason = schema::OPENAI_FINISH_TOOL_CALLS.to_string();
    }

    json!({
        "id": format!("chatcmpl-{}", now_ms()),
        "object": "chat.completion",
        "created": (now_ms() / 1000) as i64,
        "model": body.get("model").and_then(Value::as_str).unwrap_or("ollama"),
        "choices": [{ "index": 0, "message": Value::Object(message), "finish_reason": finish_reason }],
        "usage": ollama_usage(body),
    })
}

/// `chatCompletionToResponses` — body chat.completion → objek Responses API.
pub fn chat_completion_to_responses(response_body: &Value, custom_tool_names: &HashSet<String>) -> Value {
    let Some(choice) = response_body.pointer("/choices/0") else {
        return response_body.clone();
    };
    let message = &choice["message"];
    let id = response_body["id"].as_str().map_or_else(|| now_ms().to_string(), |s| {
        s.trim_start_matches("chatcmpl-").to_string()
    });
    let mut output: Vec<Value> = Vec::new();

    let reasoning = extract_reasoning_text(message);
    if !reasoning.is_empty() {
        output.push(json!({
            "id": format!("rs_{id}"),
            "type": schema::RESPONSES_ITEM_REASONING,
            "summary": [{ "type": schema::RESPONSES_ITEM_SUMMARY_TEXT, "text": reasoning }],
        }));
    }
    let text = message["content"].as_str().unwrap_or("");
    if !text.is_empty() {
        output.push(json!({
            "id": format!("msg_{id}"),
            "type": schema::RESPONSES_ITEM_MESSAGE,
            "status": "completed",
            "role": schema::ROLE_ASSISTANT,
            "content": [{ "type": schema::RESPONSES_ITEM_OUTPUT_TEXT, "text": text, "annotations": [] }],
        }));
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        let name = call["function"]["name"].as_str().unwrap_or("");
        let custom = custom_tool_names.contains(name);
        let args = match &call["function"]["arguments"] {
            Value::String(s) => s.clone(),
            Value::Null => "{}".to_string(),
            other => other.to_string(),
        };
        output.push(tool_item(call["id"].as_str().unwrap_or(""), name, &args, custom, "completed"));
    }

    let incomplete = match choice["finish_reason"].as_str() {
        Some("length") => Some("max_output_tokens"),
        Some("content_filter") => Some("content_filter"),
        _ => None,
    };
    json!({
        "id": format!("resp_{id}"),
        "object": "response",
        "created_at": response_body["created"].as_i64().unwrap_or_else(|| (now_ms() / 1000) as i64),
        "model": response_body["model"].as_str().unwrap_or("unknown"),
        "status": if incomplete.is_some() { "incomplete" } else { "completed" },
        "incomplete_details": incomplete.map(|reason| json!({ "reason": reason })),
        "background": false,
        "error": null,
        "output": output,
        "usage": openai_usage_to_responses(&response_body["usage"]),
    })
}

/// Isi `data:` tiap event SSE, tanpa sentinel dan baris rusak.
fn sse_events(raw_sse: &str) -> impl Iterator<Item = Value> + '_ {
    let mut event = "";
    raw_sse.lines().filter_map(move |line| {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("event:") {
            event = name.trim();
            return None;
        }
        let mut data: Value = serde_json::from_str(line.strip_prefix("data:")?.trim()).ok()?;
        if data.is_object() && data.get("type").is_none() && !event.is_empty() {
            data["type"] = json!(event);
        }
        data.is_object().then_some(data)
    })
}

/// `convertResponsesStreamToJson` — Responses SSE → satu objek Responses API.
pub fn convert_responses_stream_to_json(raw_sse: &str) -> Value {
    let mut response = json!({
        "id": format!("resp_{}", now_ms()), "object": "response",
        "created_at": (now_ms() / 1000) as i64, "status": "in_progress", "output": [],
        "usage": { "input_tokens": 0, "output_tokens": 0, "total_tokens": 0 },
    });
    let mut items: BTreeMap<u64, Value> = BTreeMap::new();
    for event in sse_events(raw_sse) {
        let kind = event["type"].as_str().unwrap_or("");
        if kind == "response.output_item.done" {
            items.insert(event["output_index"].as_u64().unwrap_or(0), event["item"].clone());
        }
        // `created` membawa id dan model, event penutup membawa status dan usage.
        if let Some(update) = event["response"].as_object().filter(|_| kind.starts_with("response.")) {
            for (key, value) in update.iter().filter(|(_, v)| !v.is_null()) {
                response[key] = value.clone();
            }
        }
        match kind {
            "response.completed" | "response.done" => response["status"] = json!("completed"),
            "response.failed" => response["status"] = json!("failed"),
            "response.incomplete" => response["status"] = json!("incomplete"),
            _ => {}
        }
    }
    // Upstream `store:false` sering menutup dengan `output` kosong; item-nya sudah dikirim duluan.
    if response["output"].as_array().is_none_or(Vec::is_empty) {
        response["output"] = Value::Array(items.into_values().collect());
    }
    response
}

/// Claude SSE → satu pesan Claude, dengan `signature` thinking tetap utuh.
pub fn convert_claude_stream_to_json(raw_sse: &str) -> Value {
    let mut message = json!({
        "id": format!("msg_{}", now_ms()), "type": "message", "role": "assistant",
        "model": "claude", "stop_reason": null, "stop_sequence": null, "usage": {},
    });
    let mut blocks: BTreeMap<u64, Value> = BTreeMap::new();
    let mut partial: BTreeMap<u64, String> = BTreeMap::new();
    let merge = |target: &mut Value, source: &Value| {
        for (key, value) in source.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
            target[key] = value.clone();
        }
    };
    for event in sse_events(raw_sse) {
        let index = event["index"].as_u64().unwrap_or(0);
        match event["type"].as_str().unwrap_or("") {
            "message_start" => merge(&mut message, &event["message"]),
            "content_block_start" => {
                blocks.insert(index, event["content_block"].clone());
            }
            "content_block_delta" => {
                let Some(block) = blocks.get_mut(&index) else { continue };
                let delta = &event["delta"];
                if let Some(json) = delta["partial_json"].as_str() {
                    partial.entry(index).or_default().push_str(json);
                }
                for key in ["text", "thinking", "signature"] {
                    if let Some(more) = delta[key].as_str() {
                        let so_far = block[key].as_str().unwrap_or("");
                        block[key] = json!(format!("{so_far}{more}"));
                    }
                }
            }
            "message_delta" => {
                merge(&mut message, &event["delta"]);
                merge(&mut message["usage"], &event["usage"]);
            }
            _ => {}
        }
    }
    for (index, json) in partial {
        if let (Some(block), Ok(input)) = (blocks.get_mut(&index), serde_json::from_str::<Value>(&json)) {
            block["input"] = input;
        }
    }
    message["content"] = Value::Array(blocks.into_values().collect());
    message
}

/// `Date.now()` (epoch ms).
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_reasoning_text_handles_aliases() {
        assert_eq!(extract_reasoning_text(&json!({ "reasoning_content": "a" })), "a");
        assert_eq!(extract_reasoning_text(&json!({ "reasoning": "b" })), "b");
        assert_eq!(
            extract_reasoning_text(&json!({ "reasoning_details": [{ "text": "c" }, "d"] })),
            "cd"
        );
        assert_eq!(extract_reasoning_text(&json!({})), "");
    }
}