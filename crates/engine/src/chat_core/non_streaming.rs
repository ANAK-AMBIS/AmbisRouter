//! Non-streaming response translate — port `open-sse/handlers/chatCore/nonStreamingHandler.js`
//! (Fase 4C-C). Murni: translate body provider format → format klien.

use serde_json::{json, Map, Value};

use crate::chat_core::response_translate::{
    chat_completion_to_responses, ollama_body_to_openai, open_ai_completion_to_claude_message,
    schema,
};
use crate::wire::Format;

/// `extractCustomToolInput` dari nonStreamingHandler.js.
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

/// `openAICompletionToResponses` — port penuh (tool_calls + status).
fn open_ai_completion_to_responses(response_body: &Value, custom_tool_names: Option<&std::collections::HashMap<String, String>>) -> Value {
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
    let status = match choice.get("finish_reason").and_then(Value::as_str) {
        Some("tool_calls") | Some("stop") | None => "completed".to_string(),
        Some(other) => other.to_string(),
    };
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
        "status": status,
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

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `translateNonStreamingResponse` — translate body non-streaming provider → klien.
/// `provider_format` = format upstream (targetFormat), `client_format` = format klien
/// (sourceFormat). Bila sama → passthrough.
pub fn translate_non_streaming_response(
    response_body: &Value,
    provider_format: Format,
    client_format: Format,
    custom_tool_names: Option<&std::collections::HashMap<String, String>>,
) -> Value {
    if provider_format == client_format {
        return response_body.clone();
    }
    // Provider Claude → klien OpenAI chat.
    if provider_format == Format::Claude {
        return claude_to_openai(response_body);
    }
    // Provider Ollama → klien OpenAI chat.
    if provider_format == Format::Ollama {
        return ollama_body_to_openai(response_body);
    }
    // Provider Gemini → klien OpenAI chat.
    if matches!(provider_format, Format::Gemini | Format::Antigravity | Format::GeminiCli | Format::Vertex) {
        return gemini_to_openai(response_body);
    }
    // Provider OpenAI Chat Completions → klien Responses API.
    if provider_format == Format::Openai && client_format == Format::OpenaiResponses {
        return open_ai_completion_to_responses(response_body, custom_tool_names);
    }
    // Provider OpenAI Chat Completions → klien Claude.
    if provider_format == Format::Openai && client_format == Format::Claude {
        return open_ai_completion_to_claude_message(response_body);
    }
    response_body.clone()
}

/// Cabang Claude → OpenAI (dari nonStreamingHandler.js).
fn claude_to_openai(response_body: &Value) -> Value {
    // Sudah OpenAI (choices) atau content non-array → berbeda format.
    if response_body.get("choices").is_some()
        || response_body.get("content").map(|c| !c.is_array()).unwrap_or(false)
    {
        return response_body.clone();
    }

    let mut text_content = String::new();
    let mut thinking_content = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    if let Some(content) = response_body.get("content").and_then(Value::as_array) {
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let raw = block.get("text").and_then(Value::as_str).unwrap_or("");
                    // Strip markdown code block markers (kimi wraps JSON).
                    let trimmed = raw.trim_start();
                    let text = trimmed
                        .strip_prefix("```json")
                        .or_else(|| trimmed.strip_prefix("```"))
                        .map(|r| r.trim().trim_end_matches("```").trim_end())
                        .unwrap_or(raw);
                    text_content.push_str(text);
                }
                Some("thinking") => {
                    thinking_content.push_str(block.get("thinking").and_then(Value::as_str).unwrap_or(""));
                }
                Some("tool_use") => {
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    tool_calls.push(json!({
                        "id": block.get("id").and_then(Value::as_str).unwrap_or(""),
                        "type": "function",
                        "function": {
                            "name": block.get("name").and_then(Value::as_str).unwrap_or(""),
                            "arguments": serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_string()),
                        }
                    }));
                }
                _ => {}
            }
        }
    }

    let mut message = Map::new();
    message.insert("role".into(), json!("assistant"));
    if !text_content.is_empty() {
        message.insert("content".into(), json!(text_content));
    }
    if !thinking_content.is_empty() {
        message.insert("reasoning_content".into(), json!(thinking_content));
    }
    if !tool_calls.is_empty() {
        message.insert("tool_calls".into(), json!(tool_calls));
    }
    if message.get("content").is_none() && message.get("tool_calls").is_none() {
        message.insert("content".into(), json!(""));
    }

    let mut finish_reason = response_body.get("stop_reason").and_then(Value::as_str).unwrap_or("stop").to_string();
    if finish_reason == "end_turn" {
        finish_reason = "stop".to_string();
    } else if finish_reason == "tool_use" {
        finish_reason = "tool_calls".to_string();
    }

    let usage = response_body.get("usage").cloned().unwrap_or_else(|| json!({}));
    let input = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output = usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);

    json!({
        "id": format!("chatcmpl-{}", response_body.get("id").and_then(Value::as_str).unwrap_or(&format!("{}", now_ms()))),
        "object": "chat.completion",
        "created": (now_ms() / 1000) as i64,
        "model": response_body.get("model").and_then(Value::as_str).unwrap_or("claude"),
        "choices": [{ "index": 0, "message": Value::Object(message), "finish_reason": finish_reason }],
        "usage": {
            "prompt_tokens": input,
            "completion_tokens": output,
            "total_tokens": input + output,
        },
    })
}

/// Cabang Gemini → OpenAI.
fn gemini_to_openai(response_body: &Value) -> Value {
    let response = response_body.get("response").cloned().unwrap_or_else(|| response_body.clone());
    let candidate = response.get("candidates").and_then(|c| c.get(0));
    let Some(candidate) = candidate else {
        return response_body.clone();
    };
    let content = candidate.get("content").cloned().unwrap_or_else(|| json!({}));
    let usage = response.get("usageMetadata").or_else(|| response_body.get("usageMetadata")).cloned();

    let mut text_content = String::new();
    let mut reasoning_content = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    if let Some(parts) = content.get("parts").and_then(Value::as_array) {
        for (i, part) in parts.iter().enumerate() {
            if part.get("thought").and_then(serde_json::Value::as_bool) == Some(true) {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    reasoning_content.push_str(text);
                }
            } else if part.get("text").is_some() {
                text_content.push_str(part.get("text").and_then(Value::as_str).unwrap_or(""));
            }
            if let Some(fc) = part.get("functionCall") {
                tool_calls.push(json!({
                    "id": format!("call_{}_{}_{}", fc.get("name").and_then(Value::as_str).unwrap_or(""), now_ms(), i),
                    "type": "function",
                    "function": {
                        "name": fc.get("name").and_then(Value::as_str).unwrap_or(""),
                        "arguments": serde_json::to_string(&fc.get("args").cloned().unwrap_or_else(|| json!({}))).unwrap_or_else(|_| "{}".to_string()),
                    }
                }));
            }
            let inline = part.get("inlineData").or_else(|| part.get("inline_data"));
            if let Some(data) = inline.and_then(|d| d.get("data")).and_then(Value::as_str) {
                let mime = inline.and_then(|d| d.get("mimeType"))
                    .or_else(|| inline.and_then(|d| d.get("mime_type")))
                    .and_then(Value::as_str)
                    .unwrap_or("image/png");
                text_content.push_str(&format!("\n![image](data:{mime};base64,{data})\n"));
            }
        }
    }

    let mut message = Map::new();
    message.insert("role".into(), json!("assistant"));
    if !text_content.is_empty() {
        message.insert("content".into(), json!(text_content));
    }
    if !reasoning_content.is_empty() {
        message.insert("reasoning_content".into(), json!(reasoning_content));
    }
    if !tool_calls.is_empty() {
        message.insert("tool_calls".into(), json!(tool_calls));
    }
    if message.get("content").is_none() && message.get("tool_calls").is_none() {
        message.insert("content".into(), json!(""));
    }

    let mut finish_reason = candidate.get("finishReason").and_then(Value::as_str).unwrap_or("stop").to_lowercase();
    if finish_reason == "stop" && !tool_calls.is_empty() {
        finish_reason = "tool_calls".to_string();
    }

    let mut result = json!({
        "id": format!("chatcmpl-{}", response.get("responseId").and_then(Value::as_str).unwrap_or(&format!("{}", now_ms()))),
        "object": "chat.completion",
        "created": response.get("createTime")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i64>().ok())
            .map(|ms| ms / 1000)
            .unwrap_or_else(|| (now_ms() / 1000) as i64),
        "model": response.get("modelVersion").and_then(Value::as_str).unwrap_or("gemini"),
        "choices": [{ "index": 0, "message": Value::Object(message), "finish_reason": finish_reason }],
    });

    if let Some(u) = usage {
        if u.is_object() {
            let prompt = u.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0)
                + u.get("thoughtsTokenCount").and_then(Value::as_u64).unwrap_or(0);
            let completion = u.get("candidatesTokenCount").and_then(Value::as_u64).unwrap_or(0);
            let mut usage_out = json!({
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "total_tokens": u.get("totalTokenCount").and_then(Value::as_u64).unwrap_or(prompt + completion),
            });
            let thoughts = u.get("thoughtsTokenCount").and_then(Value::as_u64).unwrap_or(0);
            if thoughts > 0 {
                usage_out["completion_tokens_details"] = json!({ "reasoning_tokens": thoughts });
            }
            result["usage"] = usage_out;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_format_returns_unchanged() {
        let body = json!({ "choices": [] });
        assert_eq!(
            translate_non_streaming_response(&body, Format::Openai, Format::Openai, None),
            body
        );
    }
}