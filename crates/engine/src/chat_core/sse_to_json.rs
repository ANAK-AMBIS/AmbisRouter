//! SSE→JSON handler — port `open-sse/handlers/chatCore/sseToJsonHandler.js` (Fase 4C-D).
//! Murni: accumulate SSE mentah → JSON body (Responses ATAU chat.completion).

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::chat_core::response_translate::{
    chat_completion_to_responses, convert_responses_stream_to_json, open_ai_completion_to_claude_message,
};
use crate::wire::Format;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Gabungkan isi Delta satu chunk OpenAI SSE ke akumulator chat.completion.
fn merge_openai_chunk(acc: &mut Value, chunk: &Value) {
    let Some(choice) = chunk.get("choices").and_then(|c| c.get(0)) else {
        return;
    };
    let delta = choice.get("delta").cloned().unwrap_or_else(|| json!({}));
    let target_choice = acc
        .get_mut("choices")
        .and_then(|c| c.as_array_mut())
        .and_then(|c| c.first_mut())
        .unwrap();

    if let Some(role) = delta.get("role").and_then(Value::as_str) {
        target_choice["message"]["role"] = json!(role);
    }
    if let Some(content) = delta.get("content").and_then(Value::as_str) {
        let existing = target_choice["message"]["content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        target_choice["message"]["content"] = json!(existing + content);
    }
    if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
        let existing = target_choice["message"]["reasoning_content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        target_choice["message"]["reasoning_content"] = json!(existing + reasoning);
    }
    if let Some(reasoning) = delta.get("reasoning").and_then(Value::as_str) {
        if target_choice["message"].get("reasoning_content").is_none() {
            let existing = target_choice["message"]["reasoning"]
                .as_str()
                .unwrap_or("")
                .to_string();
            target_choice["message"]["reasoning"] = json!(existing + reasoning);
        }
    }
    if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
        if target_choice["message"].get("tool_calls").is_none() {
            target_choice["message"]["tool_calls"] = json!([]);
        }
        let acc_tc = target_choice["message"]["tool_calls"].as_array_mut().unwrap();
        for tc in tool_calls {
            let index = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if index >= acc_tc.len() {
                acc_tc.push(json!({ "id": "", "type": "function", "function": { "name": "", "arguments": "" } }));
            }
            let entry = &mut acc_tc[index];
            if let Some(id) = tc.get("id").and_then(Value::as_str) {
                entry["id"] = json!(id);
            }
            if let Some(name) = tc.get("function").and_then(|f| f.get("name")).and_then(Value::as_str) {
                entry["function"]["name"] = json!(name);
            }
            if let Some(arguments) = tc.get("function").and_then(|f| f.get("arguments")).and_then(Value::as_str) {
                let existing = entry["function"]["arguments"].as_str().unwrap_or("").to_string();
                entry["function"]["arguments"] = json!(existing + arguments);
            }
        }
    }
    if let Some(finish) = choice.get("finish_reason") {
        if !finish.is_null() {
            target_choice["finish_reason"] = finish.clone();
        }
    }
}

/// `parseSSEToOpenAIResponse` — accumulate SSE → OpenAI chat.completion JSON.
pub fn parse_sse_to_openai_response(raw_sse: &str) -> Value {
    let mut acc = json!({
        "id": format!("chatcmpl-{}", now_ms()),
        "object": "chat.completion",
        "created": (now_ms() / 1000) as i64,
        "model": "unknown",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "" },
            "finish_reason": null,
        }],
    });

    for frame in raw_sse.split("\n\n") {
        for line in frame.lines() {
            let line = line.trim();
            if !line.starts_with("data:") {
                continue;
            }
            let data = line["data:".len()..].trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(chunk) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(model) = chunk.get("model").and_then(Value::as_str) {
                acc["model"] = json!(model);
            }
            if let Some(id) = chunk.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    acc["id"] = json!(id);
                }
            }
            if let Some(usage) = chunk.get("usage") {
                if usage.is_object() {
                    acc["usage"] = usage.clone();
                }
            }
            merge_openai_chunk(&mut acc, &chunk);
        }
    }
    acc
}

/// `chatCompletionToResponses` wrapper — sseToJson: chat.completion → Responses output.
pub fn chat_completion_to_responses_json(
    response_body: &Value,
    custom_tool_names: Option<&HashMap<String, String>>,
) -> Value {
    chat_completion_to_responses(response_body, custom_tool_names)
}

/// `handleForcedSSEToJson` — accumulate SSE mentah → JSON body untuk klien.
///
/// - `provider_format == OpenaiResponses` (codex): konversi Responses stream → JSON
///   Responses object (`convertResponsesStreamToJson`).
/// - selainnya (chat completions upstream): accumulate → chat.completion, lalu
///   translate per client_format: responses → chatCompletionToResponses,
///   claude → openAICompletionToClaudeMessage, else passthrough.
pub fn handle_forced_sse_to_json(
    raw_sse: &str,
    provider_format: Format,
    client_format: Format,
    custom_tool_names: Option<&HashMap<String, String>>,
) -> Value {
    if provider_format == Format::OpenaiResponses {
        return convert_responses_stream_to_json(raw_sse);
    }

    let parsed = parse_sse_to_openai_response(raw_sse);
    match client_format {
        Format::OpenaiResponses => chat_completion_to_responses(&parsed, custom_tool_names),
        Format::Claude => open_ai_completion_to_claude_message(&parsed),
        _ => parsed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sse_accumulates_text_and_finish() {
        let sse = "data: {\"id\":\"a\",\"model\":\"m\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"}}]}\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\" there\"},\"finish_reason\":\"stop\"}]}\n\n\
                   data: [DONE]\n\n";
        let body = parse_sse_to_openai_response(sse);
        assert_eq!(body["choices"][0]["message"]["content"], json!("hi there"));
        assert_eq!(body["choices"][0]["finish_reason"], json!("stop"));
    }
}