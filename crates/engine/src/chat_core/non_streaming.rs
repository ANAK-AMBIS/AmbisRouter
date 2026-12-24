//! Non-streaming response translate — port `open-sse/handlers/chatCore/nonStreamingHandler.js`
//! (Fase 4C-C). Murni: translate body provider format → format klien.

use serde_json::{json, Map, Value};

use crate::chat_core::response_translate::{
    chat_completion_to_responses, ollama_body_to_openai, open_ai_completion_to_claude_message,
};
use crate::stream::canonicalize_usage;
use crate::translator::responses_stream::responses_usage_to_openai;
use crate::translator::responses_tools::ResponsesTools;
use crate::wire::Format;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `translateNonStreamingResponse` — body JSON provider → bentuk klien, lewat chat.completion.
/// Format yang sama diteruskan apa adanya.
pub fn translate_non_streaming_response(
    response_body: &Value,
    provider_format: Format,
    client_format: Format,
    responses_tools: &ResponsesTools,
) -> Value {
    if provider_format == client_format {
        return response_body.clone();
    }
    openai_completion_to_client(
        to_openai_completion(response_body, provider_format),
        client_format,
        responses_tools,
    )
}

/// Body JSON provider → chat.completion.
pub fn to_openai_completion(response_body: &Value, provider_format: Format) -> Value {
    match provider_format {
        Format::Claude => claude_to_openai(response_body),
        Format::Ollama => ollama_body_to_openai(response_body),
        Format::Gemini | Format::Antigravity | Format::GeminiCli | Format::Vertex => {
            gemini_to_openai(response_body)
        }
        Format::OpenaiResponses => responses_to_openai(response_body),
        _ => response_body.clone(),
    }
}

/// chat.completion → bentuk klien.
pub fn openai_completion_to_client(
    completion: Value,
    client_format: Format,
    responses_tools: &ResponsesTools,
) -> Value {
    match client_format {
        Format::OpenaiResponses => chat_completion_to_responses(&completion, responses_tools),
        Format::Claude => open_ai_completion_to_claude_message(&completion),
        _ => completion,
    }
}

/// Usage kanonik → bentuk chat OpenAI, dengan rincian cache dan reasoning.
pub fn canonical_to_chat_usage(usage: &Value) -> Value {
    let mut out = json!({
        "prompt_tokens": usage["prompt_tokens"],
        "completion_tokens": usage["completion_tokens"],
        "total_tokens": usage["total_tokens"],
    });
    let some = |key: &str| usage[key].as_u64().filter(|n| *n > 0);
    if let Some(cached) = some("cached_tokens") {
        out["prompt_tokens_details"]["cached_tokens"] = json!(cached);
    }
    if let Some(created) = some("cache_creation_input_tokens") {
        out["prompt_tokens_details"]["cache_creation_tokens"] = json!(created);
    }
    if let Some(reasoning) = some("reasoning_tokens") {
        out["completion_tokens_details"]["reasoning_tokens"] = json!(reasoning);
    }
    out
}

/// Cabang Responses → OpenAI.
fn responses_to_openai(response_body: &Value) -> Value {
    let Some(output) = response_body["output"].as_array() else {
        return response_body.clone();
    };
    let texts = |parts: &Value| -> String {
        parts.as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect()
    };
    let (mut text, mut reasoning, mut tool_calls) = (String::new(), String::new(), Vec::new());
    for item in output {
        match item["type"].as_str() {
            Some("message") => text.push_str(&texts(&item["content"])),
            Some("reasoning") => reasoning.push_str(&texts(&item["summary"])),
            Some(kind @ ("function_call" | "custom_tool_call")) => {
                let arguments = if kind == "custom_tool_call" {
                    json!({ "input": item["input"] }).to_string()
                } else {
                    item["arguments"].as_str().unwrap_or("{}").to_string()
                };
                tool_calls.push(json!({
                    "id": item["call_id"], "type": "function",
                    "function": { "name": item["name"], "arguments": arguments },
                }));
            }
            _ => {}
        }
    }
    let finish = match response_body.pointer("/incomplete_details/reason").and_then(Value::as_str) {
        Some("content_filter") => "content_filter",
        Some(_) => "length",
        None if !tool_calls.is_empty() => "tool_calls",
        None => "stop",
    };
    let mut message = json!({ "role": "assistant", "content": text });
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    json!({
        "id": format!("chatcmpl-{}", response_body["id"].as_str().unwrap_or("").trim_start_matches("resp_")),
        "object": "chat.completion",
        "created": response_body["created_at"].as_i64().unwrap_or((now_ms() / 1000) as i64),
        "model": response_body["model"].as_str().unwrap_or("unknown"),
        "choices": [{ "index": 0, "message": message, "finish_reason": finish }],
        "usage": responses_usage_to_openai(&response_body["usage"]),
    })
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
                    text_content.push_str(block["text"].as_str().unwrap_or(""));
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

    let finish_reason = match response_body["stop_reason"].as_str() {
        Some("tool_use") => "tool_calls",
        Some("max_tokens" | "model_context_window_exceeded") => "length",
        Some("refusal") => "content_filter",
        _ => "stop",
    };
    let usage = canonicalize_usage(&response_body["usage"]).unwrap_or_else(|| {
        json!({ "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0 })
    });

    json!({
        "id": format!("chatcmpl-{}", response_body.get("id").and_then(Value::as_str).unwrap_or(&format!("{}", now_ms()))),
        "object": "chat.completion",
        "created": (now_ms() / 1000) as i64,
        "model": response_body.get("model").and_then(Value::as_str).unwrap_or("claude"),
        "choices": [{ "index": 0, "message": Value::Object(message), "finish_reason": finish_reason }],
        "usage": canonical_to_chat_usage(&usage),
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
    } else if finish_reason == "max_tokens" {
        finish_reason = "length".to_string();
    } else if finish_reason != "stop" {
        // SAFETY, RECITATION, BLOCKLIST, dan sejenisnya.
        finish_reason = "content_filter".to_string();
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
            translate_non_streaming_response(&body, Format::Openai, Format::Openai, &ResponsesTools::default()),
            body
        );
    }
}