//! Helper response-translate — port `open-sse/translator/concerns/claudeMessage.js`,
//! `open-sse/translator/response/ollama-to-openai.js`, `open-sse/transformer/streamToJsonConverter.js`,
//! `open-sse/translator/concerns/reasoning.js`, dan bagian response `opencodeFingerprint.js`.
//! (Fase 4C-B). Murni, tanpa jaringan.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::wire::Format;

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

    let reasoning = message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .or_else(|| {
            message
                .get("provider_specific_fields")
                .and_then(|p| p.get("reasoning_content"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if !reasoning.is_empty() {
        content.push(json!({ "type": schema::CLAUDE_BLOCK_THINKING, "thinking": reasoning }));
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
        "usage": {
            "input_tokens": usage.get("prompt_tokens").or_else(|| usage.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0),
            "output_tokens": usage.get("completion_tokens").or_else(|| usage.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0),
        },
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

/// `extractCustomToolInput` dari `open-sse/handlers/chatCore/nonStreamingHandler.js`.
fn extract_custom_tool_input(arguments_value: &Value) -> String {
    let arguments_text = match arguments_value {
        Value::String(s) => s.clone(),
        v if v.is_object() => serde_json::to_string(v).unwrap_or_else(|_| "{}".to_string()),
        _ => "{}".to_string(),
    };
    if let Ok(parsed) = serde_json::from_str::<Value>(&arguments_text) {
        if parsed.is_object() {
            if let Some(s) = parsed.get("input").and_then(Value::as_str) {
                return s.to_string();
            }
        }
    }
    arguments_text
}

/// `chatCompletionToResponses` — body chat.completion → Responses API `output`.
pub fn chat_completion_to_responses(response_body: &Value, custom_tool_names: Option<&HashMap<String, String>>) -> Value {
    let choice = response_body.get("choices").and_then(|c| c.get(0));
    let Some(choice) = choice else {
        return response_body.clone();
    };
    let message = choice.get("message").cloned().unwrap_or_else(|| json!({}));
    let mut output: Vec<Value> = Vec::new();

    let reasoning = message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .or_else(|| message.get("reasoning").and_then(Value::as_str))
        .unwrap_or("");
    if !reasoning.is_empty() {
        output.push(json!({
            "type": schema::RESPONSES_ITEM_REASONING,
            "summary": [{ "type": schema::RESPONSES_ITEM_SUMMARY_TEXT, "text": reasoning }],
        }));
    }

    let text = message.get("content").and_then(Value::as_str).unwrap_or("");
    if !text.is_empty() {
        output.push(json!({
            "type": schema::RESPONSES_ITEM_MESSAGE,
            "role": schema::ROLE_ASSISTANT,
            "content": [{ "type": schema::RESPONSES_ITEM_OUTPUT_TEXT, "text": text, "annotations": [] }],
        }));
    }

    if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
        for tc in tool_calls {
            let fnv = tc.get("function").cloned().unwrap_or_else(|| json!({}));
            let name = fnv.get("name").and_then(Value::as_str).unwrap_or("");
            let custom = custom_tool_names
                .map(|m| m.values().any(|orig| orig == name))
                .unwrap_or(false);
            let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
            let mut item = json!({
                "type": if custom { schema::RESPONSES_ITEM_CUSTOM_TOOL_CALL } else { schema::RESPONSES_ITEM_FUNCTION_CALL },
                "id": format!("{}_{id}", if custom { "ctc" } else { "fc" }),
                "call_id": id,
                "name": name,
            });
            if custom {
                item["input"] = json!(extract_custom_tool_input(&fnv.get("arguments").cloned().unwrap_or_else(|| json!({}))));
            } else {
                item["arguments"] = json!(match fnv.get("arguments") {
                    Some(Value::String(s)) => s.clone(),
                    other => serde_json::to_string(&other.cloned().unwrap_or_else(|| json!({}))).unwrap_or_else(|_| "{}".to_string()),
                });
            }
            output.push(item);
        }
    }

    let usage = response_body.get("usage").cloned().unwrap_or_else(|| json!({}));
    let prompt = usage.get("prompt_tokens").or_else(|| usage.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0);
    let completion = usage.get("completion_tokens").or_else(|| usage.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0);
    let id = response_body
        .get("id")
        .and_then(Value::as_str)
        .map(|s| format!("resp_{s}").replace("resp_chatcmpl-", "resp_"))
        .unwrap_or_else(|| format!("resp_{}", now_ms()));

    json!({
        "id": id,
        "object": "response",
        "created_at": response_body.get("created").and_then(Value::as_i64).unwrap_or_else(|| (now_ms() / 1000) as i64),
        "model": response_body.get("model").and_then(Value::as_str).unwrap_or("unknown"),
        "status": "completed",
        "background": false,
        "error": null,
        "output": output,
        "usage": {
            "input_tokens": prompt,
            "output_tokens": completion,
            "total_tokens": usage.get("total_tokens").and_then(Value::as_u64).unwrap_or(prompt + completion),
        },
    })
}

/// `convertResponsesStreamToJson` — Responses SSE → satu JSON (port streamToJsonConverter.js).
/// Input: teks SSE mentah (multi-frame). Output: objek Responses API.
pub fn convert_responses_stream_to_json(raw_sse: &str) -> Value {
    let mut response_id = String::new();
    let mut created = (now_ms() / 1000) as i64;
    let mut status = "in_progress".to_string();
    let mut usage = json!({ "input_tokens": 0, "output_tokens": 0, "total_tokens": 0 });
    let mut items: Map<String, Value> = Map::new();
    let mut max_index: i64 = -1;

    for msg in raw_sse.split("\n\n") {
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            continue;
        }
        let event_match = trimmed.lines().find_map(|l| {
            let l = l.trim();
            l.strip_prefix("event:").map(|r| r.trim().to_string())
        });
        let data_match = trimmed.lines().find_map(|l| {
            let l = l.trim();
            l.strip_prefix("data:").map(|r| r.trim().to_string())
        });
        let (Some(event_type), Some(data_str)) = (event_match, data_match) else {
            continue;
        };
        if data_str == "[DONE]" {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(&data_str) else {
            continue;
        };

        match event_type.as_str() {
            "response.created" => {
                response_id = parsed["response"]["id"].as_str().map(str::to_string).unwrap_or(response_id);
                created = parsed["response"]["created_at"].as_i64().unwrap_or(created);
            }
            "response.output_item.done" => {
                let index = parsed.get("output_index").and_then(Value::as_i64).unwrap_or(0);
                items.insert(index.to_string(), parsed.get("item").cloned().unwrap_or_else(|| json!(null)));
                max_index = max_index.max(index);
            }
            "response.completed" | "response.done" => {
                status = "completed".to_string();
                if let Some(r_usage) = parsed.get("response").and_then(|r| r.get("usage")) {
                    usage = json!({
                        "input_tokens": r_usage["input_tokens"].as_u64().unwrap_or(0),
                        "output_tokens": r_usage["output_tokens"].as_u64().unwrap_or(0),
                        "total_tokens": r_usage["total_tokens"].as_u64().unwrap_or(0),
                    });
                }
            }
            "response.failed" => {
                status = "failed".to_string();
            }
            _ => {}
        }
    }

    let mut output = Vec::new();
    for i in 0..=max_index {
        output.push(
            items
                .get(&i.to_string())
                .cloned()
                .unwrap_or_else(|| json!({ "type": "message", "content": [], "role": "assistant" })),
        );
    }

    json!({
        "id": if response_id.is_empty() { format!("resp_{}", now_ms()) } else { response_id },
        "object": "response",
        "created_at": created,
        "status": status,
        "output": output,
        "usage": usage,
    })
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