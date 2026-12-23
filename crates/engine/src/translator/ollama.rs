//! Translator Ollama: openai→ollama, ollama→openai.
//!
//! Format `/api/chat`: `messages` + `options` (temperature/num_predict/top_p),
//! konten string, multimodal pindah ke `message.images[]` (base64 mentah tanpa
//! prefix `data:`), dan role `tool` tetap `tool` dengan `tool_name`. Mapping
//! response NDJSON: chunk `done=true` memuat usage; tidak ada field `created`
//! di payload Kiro/Ollama stream.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use super::shared::{parse_data_uri, safe_parse_json, text_of};
use super::shared_stream::{build_chunk, fallback_tool_call_id, to_openai_finish, to_openai_usage};
use super::{Pair, RequestContext, StreamState, TranslatedRequest};

// ---------------------------------------------------------------------------
// 1. openai → ollama (request)
// ---------------------------------------------------------------------------

/// Konten harus string; blok `text` digabung dengan `\n`.
fn normalize_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            let text_parts: Vec<String> = blocks
                .iter()
                .filter(|block| {
                    block.get("type").and_then(|t| t.as_str()) == Some("text")
                        && block.get("text").and_then(|t| t.as_str()).is_some_and(|t| !t.is_empty())
                })
                .map(|block| text_of(block.get("text").unwrap_or(&Value::Null)))
                .collect();
            text_parts.join("\n")
        }
        _ => String::new(),
    }
}

/// Ambil base64 mentah dari blok `image_url` (data URI); URL jarak jauh diabaikan.
fn extract_images_from_content(content: &Value) -> Vec<String> {
    let Some(blocks) = content.as_array() else {
        return Vec::new();
    };
    let mut images = Vec::new();
    for block in blocks {
        if block.get("type").and_then(|t| t.as_str()) != Some("image_url") {
            continue;
        }
        let url = match block.get("image_url") {
            Some(Value::String(s)) => s.clone(),
            Some(obj) => obj
                .get("url")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string(),
            _ => String::new(),
        };
        if url.is_empty() {
            continue;
        }
        if let Some((_mime, base64)) = parse_data_uri(&url) {
            images.push(base64);
        }
    }
    images
}

/// Normalisasi pesan OpenAI → Ollama:
/// - konten string
/// - pesan `tool`: `tool_call_id` → `tool_name` (peta dari assistant `tool_calls`)
/// - pesan assistant `tool_calls` dikonversi ke bentuk Ollama (arguments object)
fn normalize_messages(messages: &Value) -> Value {
    let Some(items) = messages.as_array() else {
        return messages.clone();
    };

    let mut result: Vec<Value> = Vec::new();
    let mut tool_call_map: HashMap<String, String> = HashMap::new();

    // Pass pertama: peta tool_call_id → tool_name dari pesan assistant.
    for msg in items {
        if msg.get("role").and_then(|r| r.as_str()) == Some("assistant") {
            if let Some(calls) = msg.get("tool_calls").and_then(|t| t.as_array()) {
                for tc in calls {
                    let id = tc.get("id").and_then(|i| i.as_str()).unwrap_or("");
                    let name = tc
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|n| n.as_str())
                        .unwrap_or("");
                    if !id.is_empty() && !name.is_empty() {
                        tool_call_map.insert(id.to_string(), name.to_string());
                    }
                }
            }
        }
    }

    // Pass kedua: konversi pesan.
    for msg in items {
        let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("");

        // Pesan hasil tool (OpenAI → Ollama).
        if role == "tool" {
            let tool_result = normalize_content(msg.get("content").unwrap_or(&Value::Null));
            if tool_result.is_empty() {
                continue;
            }
            let tool_name = msg
                .get("tool_call_id")
                .and_then(|i| i.as_str())
                .and_then(|id| tool_call_map.get(id))
                .cloned()
                .or_else(|| msg.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .unwrap_or_else(|| "unknown_tool".to_string());
            result.push(json!({
                "role": "tool",
                "tool_name": tool_name,
                "content": tool_result,
            }));
            continue;
        }

        // Pesan assistant dengan tool_calls.
        if role == "assistant" && msg.get("tool_calls").is_some() {
            let content = normalize_content(msg.get("content").unwrap_or(&Value::Null));
            let ollama_calls: Vec<Value> = msg
                .get("tool_calls")
                .and_then(|t| t.as_array())
                .map(|calls| {
                    calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "type": "function",
                                "function": {
                                    "index": tc.get("index").and_then(|i| i.as_i64()).unwrap_or(0),
                                    "name": tc.get("function").and_then(|f| f.get("name")).cloned().unwrap_or_else(|| json!("")),
                                    "arguments": safe_parse_json(
                                        tc.get("function").and_then(|f| f.get("arguments")).unwrap_or(&Value::Null),
                                        json!({}),
                                    ),
                                },
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            result.push(json!({
                "role": "assistant",
                "content": content,
                "tool_calls": ollama_calls,
            }));
            continue;
        }

        // Pesan normal.
        let content_value = msg.get("content").unwrap_or(&Value::Null);
        let content = normalize_content(content_value);
        let images = extract_images_from_content(content_value);

        // Lewati pesan kosong (kecuali assistant).
        if content.is_empty() && role != "assistant" {
            continue;
        }

        let mut out = Map::new();
        out.insert("role".into(), Value::String(role.to_string()));
        out.insert("content".into(), Value::String(content));
        if !images.is_empty() {
            out.insert("images".into(), Value::Array(images.into_iter().map(Value::String).collect()));
        }
        result.push(Value::Object(out));
    }

    Value::Array(result)
}

/// `openaiToOllamaRequest()`: `/api/chat` — model, messages, stream, options,
/// tools (bentuk OpenAI didukung), dan tool_choice.
pub fn openai_to_ollama_request(model: &str, body: &Value, stream: bool) -> Value {
    let mut result = Map::new();
    result.insert("model".into(), Value::String(model.to_string()));
    result.insert("messages".into(), normalize_messages(body.get("messages").unwrap_or(&Value::Null)));
    result.insert("stream".into(), Value::Bool(stream));

    let mut options = Map::new();
    if let Some(temperature) = body.get("temperature").filter(|v| !v.is_null()) {
        options.insert("temperature".into(), temperature.clone());
    }
    // Ollama memakai `num_predict`, bukan `max_tokens`.
    if let Some(max_tokens) = body.get("max_tokens").filter(|v| !v.is_null()) {
        options.insert("num_predict".into(), max_tokens.clone());
    }
    if let Some(top_p) = body.get("top_p").filter(|v| !v.is_null()) {
        options.insert("top_p".into(), top_p.clone());
    }
    if !options.is_empty() {
        result.insert("options".into(), Value::Object(options));
    }

    // Ollama mendukung tools dalam format OpenAI.
    if let Some(tools) = body.get("tools").filter(|t| t.is_array()) {
        result.insert("tools".into(), tools.clone());
    }
    if let Some(tool_choice) = body.get("tool_choice").filter(|t| !t.is_null()) {
        result.insert("tool_choice".into(), tool_choice.clone());
    }

    Value::Object(result)
}

// ---------------------------------------------------------------------------
// 2. ollama → openai (response)
// ---------------------------------------------------------------------------

/// Konversi `tool_calls` Ollama → OpenAI: arguments object → JSON string.
fn convert_tool_calls(tool_calls: &Value) -> Value {
    let calls = tool_calls.as_array().cloned().unwrap_or_default();
    let mapped: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(i, tc)| {
            let index = tc
                .get("function")
                .and_then(|f| f.get("index"))
                .and_then(|v| v.as_i64())
                .unwrap_or(i as i64);
            let id = tc.get("id").and_then(|v| v.as_str()).map(str::to_string);
            let arguments = match tc.get("function").and_then(|f| f.get("arguments")) {
                Some(Value::String(s)) => Value::String(s.clone()),
                Some(other) if !other.is_null() => Value::String(text_of(other)),
                _ => Value::String("{}".into()),
            };
            json!({
                "index": index,
                "id": id.unwrap_or_else(|| fallback_tool_call_id(0, Some(i))),
                "type": "function",
                "function": {
                    "name": tc.get("function").and_then(|f| f.get("name")).cloned().unwrap_or_else(|| json!("")),
                    "arguments": arguments,
                },
            })
        })
        .collect();
    Value::Array(mapped)
}

/// Satu baris NDJSON Ollama → chunk OpenAI streaming.
pub fn ollama_to_openai_frame(state: &mut StreamState, chunk: &Value) -> Option<Value> {
    if !chunk.is_object() {
        return None;
    }

    if state.message_id.is_none() {
        state.message_id = Some(format!("chatcmpl-ollama-{}", state.tool_call_index));
        state.model.get_or_insert_with(|| {
            chunk
                .get("model")
                .and_then(|m| m.as_str())
                .unwrap_or("ollama")
                .to_string()
        });
    }
    // ponytail: Ollama tidak mengirim field `created`; epoch diisi executor
    // (sama seperti openai_gemini). 0 = nilai netral yang aman diserialisasi.
    let created = 0i64;
    let meta = json!({
        "id": state.message_id.clone().unwrap_or_default(),
        "created": created,
        "model": state.model.clone().unwrap_or_else(|| "ollama".into()),
    });

    // Chunk final done=true.
    if chunk.get("done").and_then(|d| d.as_bool()).unwrap_or(false) {
        let usage = to_openai_usage(chunk, "ollama").unwrap_or_else(|| json!({}));
        let reason = chunk.get("done_reason").and_then(|r| r.as_str()).unwrap_or("");
        let mut finish = to_openai_finish(reason, "ollama");
        if reason == "tool_calls" || state.gemini_tool_call_count > 0 {
            finish = "tool_calls".into();
        }
        let mut done_chunk = build_chunk(&meta, json!({}), Some(&finish));
        done_chunk["usage"] = usage;
        return Some(done_chunk);
    }

    // Chunk konten.
    let message = chunk.get("message")?;
    let content = message.get("content").and_then(|c| c.as_str()).unwrap_or("");
    let thinking = message.get("thinking").and_then(|t| t.as_str()).unwrap_or("");
    let tool_calls = message.get("tool_calls").and_then(|t| t.as_array());

    // Lewati chunk kosong.
    if content.is_empty() && thinking.is_empty() && tool_calls.is_none() {
        return None;
    }

    let mut delta = Map::new();
    if !content.is_empty() {
        delta.insert("content".into(), Value::String(content.to_string()));
    }
    if !thinking.is_empty() {
        delta.insert("reasoning_content".into(), Value::String(thinking.to_string()));
    }
    if let Some(calls) = tool_calls {
        state.gemini_tool_call_count += 1; // penanda had-tool-use per stream
        delta.insert("tool_calls".into(), convert_tool_calls(&Value::Array(calls.to_vec())));
    }

    Some(build_chunk(&meta, Value::Object(delta), None))
}

/// Body non-streaming Ollama → `chat.completion` OpenAI.
pub fn ollama_body_to_openai(body: &Value, stream_meta: &StreamState) -> Value {
    let message_in = body.get("message").cloned().unwrap_or_else(|| json!({}));
    let content = message_in.get("content").and_then(|c| c.as_str()).unwrap_or("");
    let thinking = message_in.get("thinking").and_then(|t| t.as_str()).unwrap_or("");
    let tool_calls = message_in.get("tool_calls").and_then(|t| t.as_array());

    let mut message = Map::new();
    message.insert("role".into(), Value::String("assistant".into()));
    if !content.is_empty() {
        message.insert("content".into(), Value::String(content.to_string()));
    }
    if !thinking.is_empty() {
        message.insert("reasoning_content".into(), Value::String(thinking.to_string()));
    }
    if let Some(calls) = tool_calls {
        if !calls.is_empty() {
            message.insert("tool_calls".into(), convert_tool_calls(&Value::Array(calls.to_vec())));
        }
    }
    if !message.contains_key("content") && !message.contains_key("tool_calls") {
        message.insert("content".into(), Value::String(String::new()));
    }

    let reason = body.get("done_reason").and_then(|r| r.as_str()).unwrap_or("");
    let mut finish = to_openai_finish(reason, "ollama");
    if tool_calls.is_some_and(|c| !c.is_empty()) {
        finish = "tool_calls".into();
    }

    // ponytail: Ollama tidak mengirim `created`; epoch diisi executor.
    let created = 0i64;
    let meta = json!({
        "id": stream_meta.message_id.clone().unwrap_or_default(),
        "created": created,
        "model": body.get("model").and_then(|m| m.as_str()).unwrap_or("ollama"),
    });
    let mut out = json!({
        "id": meta["id"],
        "object": "chat.completion",
        "created": meta["created"],
        "model": meta["model"],
        "choices": [{ "index": 0, "message": Value::Object(message), "finish_reason": finish }],
        "usage": to_openai_usage(body, "ollama").unwrap_or_else(|| json!({})),
    });
    out
}

// ---------------------------------------------------------------------------
// 3. Implementasi `Pair`
// ---------------------------------------------------------------------------

/// Daftarkan 2 pasangan Ollama ke registry.
pub fn register_pairs(translator: &mut super::Translator) {
    use super::Format;
    translator.register(Format::Openai, Format::Ollama, Box::new(OpenaiToOllama));
    translator.register(Format::Ollama, Format::Openai, Box::new(OllamaToOpenai));
}

/// `openai → ollama` (request saja; response lewat `OllamaToOpenai`).
pub struct OpenaiToOllama;

impl Pair for OpenaiToOllama {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: openai_to_ollama_request(ctx.model, ctx.body, ctx.stream),
            tool_name_map: HashMap::new(),
        }
    }
}

/// `ollama → openai` (baris NDJSON → chunk OpenAI).
pub struct OllamaToOpenai;

impl Pair for OllamaToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        // ponytail: hanya translasi frame; body diteruskan apa adanya.
        TranslatedRequest { body: ctx.body.clone(), tool_name_map: HashMap::new() }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        ollama_to_openai_frame(state, frame).map(|chunk| vec![chunk])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_content_and_options() {
        let body = json!({
            "messages": [
                { "role": "system", "content": "You are helpful." },
                { "role": "user", "content": [
                    { "type": "text", "text": "What's in this image?" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,IMGDATA", "detail": "high" } },
                ] },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_1", "type": "function", "function": { "name": "get_weather", "arguments": "{\"city\":\"NYC\"}" } },
                ] },
                { "role": "tool", "tool_call_id": "call_1", "content": "sunny" },
            ],
            "tools": [{ "type": "function", "function": { "name": "get_weather", "description": "Get weather", "parameters": { "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] } } }],
            "temperature": 0.7,
        });
        let out = openai_to_ollama_request("llama3.1", &body, true);
        assert_eq!(out["model"], json!("llama3.1"));
        assert_eq!(out["stream"], json!(true));
        assert_eq!(out["options"], json!({ "temperature": 0.7 }));
        assert_eq!(out["messages"][0], json!({ "role": "system", "content": "You are helpful." }));
        assert_eq!(
            out["messages"][1],
            json!({ "role": "user", "content": "What's in this image?", "images": ["IMGDATA"] })
        );
        assert_eq!(
            out["messages"][2]["tool_calls"][0],
            json!({
                "type": "function",
                "function": { "index": 0, "name": "get_weather", "arguments": { "city": "NYC" } },
            })
        );
        assert_eq!(
            out["messages"][3],
            json!({ "role": "tool", "tool_name": "get_weather", "content": "sunny" })
        );
        assert_eq!(out["tools"][0]["function"]["name"], json!("get_weather"));
    }

    #[test]
    fn max_tokens_maps_to_num_predict() {
        let body = json!({ "messages": [{ "role": "user", "content": "hi" }], "max_tokens": 128, "top_p": 0.9 });
        let out = openai_to_ollama_request("llama3.1", &body, false);
        assert_eq!(out["options"], json!({ "num_predict": 128, "top_p": 0.9 }));
        assert_eq!(out["stream"], json!(false));
    }

    #[test]
    fn ndjson_chunk_to_openai_chunk() {
        let mut state = StreamState::default();
        let chunk = ollama_to_openai_frame(
            &mut state,
            &json!({ "model": "llama3.1", "message": { "role": "assistant", "content": "Hi" }, "done": false }),
        )
        .expect("chunk");
        assert_eq!(chunk["object"], json!("chat.completion.chunk"));
        assert_eq!(chunk["choices"][0]["delta"]["content"], json!("Hi"));
        assert!(chunk["choices"][0]["finish_reason"].is_null());
        // Tidak ada field `created` dari Ollama; meta diisi state engine.
        assert_eq!(chunk["model"], json!("llama3.1"));
    }

    #[test]
    fn done_chunk_carries_usage_and_finish() {
        let mut state = StreamState::default();
        let chunk = ollama_to_openai_frame(
            &mut state,
            &json!({ "model": "llama3.1", "done": true, "done_reason": "stop", "prompt_eval_count": 12, "eval_count": 7 }),
        )
        .expect("chunk");
        assert_eq!(chunk["choices"][0]["finish_reason"], json!("stop"));
        assert_eq!(chunk["usage"]["prompt_tokens"], json!(12));
        assert_eq!(chunk["usage"]["completion_tokens"], json!(7));
        assert_eq!(chunk["usage"]["total_tokens"], json!(19));
    }

    #[test]
    fn tool_calls_stream_as_openai_delta() {
        let mut state = StreamState::default();
        let chunk = ollama_to_openai_frame(
            &mut state,
            &json!({ "model": "m", "message": { "role": "assistant", "content": "", "tool_calls": [
                { "function": { "name": "get_weather", "arguments": { "city": "NYC" } } },
            ] }, "done": false }),
        )
        .expect("chunk");
        let call = &chunk["choices"][0]["delta"]["tool_calls"][0];
        assert_eq!(call["function"]["name"], json!("get_weather"));
        assert_eq!(call["function"]["arguments"], json!("{\"city\":\"NYC\"}"));
        assert!(state.gemini_tool_call_count > 0, "finish_reason jadi tool_calls di chunk done");
    }

    #[test]
    fn non_streaming_body_to_completion() {
        let state = StreamState::default();
        let out = ollama_body_to_openai(
            &json!({
                "model": "llama3.1",
                "message": { "role": "assistant", "content": "ok", "thinking": "hmm" },
                "done_reason": "stop",
                "prompt_eval_count": 3,
                "eval_count": 2,
            }),
            &state,
        );
        assert_eq!(out["object"], json!("chat.completion"));
        assert_eq!(out["choices"][0]["message"]["content"], json!("ok"));
        assert_eq!(out["choices"][0]["message"]["reasoning_content"], json!("hmm"));
        assert_eq!(out["choices"][0]["finish_reason"], json!("stop"));
        assert_eq!(out["usage"]["total_tokens"], json!(5));
    }

    #[test]
    fn empty_tool_result_dropped() {
        let messages = json!([
            { "role": "tool", "tool_call_id": "x", "content": "" },
            { "role": "user", "content": "hi" },
        ]);
        let out = normalize_messages(&messages);
        assert_eq!(out.as_array().unwrap().len(), 1);
    }
}
