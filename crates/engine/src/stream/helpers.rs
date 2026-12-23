//! Helper stream — port `open-sse/utils/streamHelpers.js`.
//!
//! Parse baris SSE, deteksi konten berharga, perbaiki id, format output SSE,
//! jamin id tool_call stream punya id yang stabil.

use serde_json::{json, Map, Value};

use crate::wire::Format;

/// `parseSSELine` — parse satu baris SSE menjadi Value.
/// - `[DONE]` → `{"done":true}`
/// - Ollama: raw NDJSON (tanpa prefix `data:`)
/// - standar: wajib diawali `d` (`data:`), slice(5) di-trim lalu JSON.parse.
/// Mengembalikan `None` untuk baris non-data atau JSON rusak.
pub fn parse_sse_line(line: &str, format: Format) -> Option<Value> {
    if line.is_empty() {
        return None;
    }

    // NDJSON (Ollama): raw JSON tanpa prefix "data:".
    if format == Format::Ollama {
        let trimmed = line.trim();
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed).ok();
        }
        return None;
    }

    // Standar SSE: "data: {...}". charCodeAt(0) !== 100 ('d').
    if !line.starts_with('d') {
        return None;
    }
    let data = line[5..].trim();
    if data == "[DONE]" {
        return Some(json!({ "done": true }));
    }
    serde_json::from_str(data).ok()
}

/// `hasValuableContent` — cek apakah chunk punya konten berharga (bukan kosong).
pub fn has_valuable_content(chunk: &Value, format: Format) -> bool {
    // OpenAI.
    if format == Format::Openai {
        if let Some(choice) = chunk.get("choices").and_then(|c| c.get(0)) {
            if let Some(delta) = choice.get("delta") {
                let has_content = delta["content"].as_str().map(|s| !s.is_empty()).unwrap_or(false);
                let has_reasoning = delta["reasoning_content"].as_str().map(|s| !s.is_empty()).unwrap_or(false);
                let has_tool_calls = delta["tool_calls"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
                let has_finish = choice.get("finish_reason").map(|v| !v.is_null()).unwrap_or(false);
                let has_role = delta.get("role").is_some();
                return has_content || has_reasoning || has_tool_calls || has_finish || has_role;
            }
        }
    }

    // Claude.
    if format == Format::Claude {
        let is_content_block_delta = chunk["type"].as_str() == Some("content_block_delta");
        if is_content_block_delta {
            let has_text = chunk["delta"]["text"].as_str().map(|s| !s.is_empty()).unwrap_or(false);
            let has_thinking = chunk["delta"]["thinking"].as_str().map(|s| !s.is_empty()).unwrap_or(false);
            let has_input_json = chunk["delta"]["partial_json"].as_str().map(|s| !s.is_empty()).unwrap_or(false);
            if !has_text && !has_thinking && !has_input_json {
                return false;
            }
        }
        return true;
    }

    // Format lain: pertahankan semua chunk.
    true
}

/// `fixInvalidId` — perbaiki id yang generic/terlalu pendek.
/// Mengembalikan `true` bila diubah. `created` fallback dipakai saat extend_fields
/// tidak ada (padanan `Date.now().toString(36)`).
pub fn fix_invalid_id(parsed: &mut Value, now_ts: u64) -> bool {
    let id = parsed["id"].as_str();
    let invalid = match id {
        Some(s) => s == "chat" || s == "completion" || s.len() < 8,
        None => false,
    };
    if !invalid {
        return false;
    }
    let base36 = to_base36(now_ts);
    let fallback = parsed["extend_fields"]["requestId"]
        .as_str()
        .or_else(|| parsed["extend_fields"]["traceId"].as_str())
        .unwrap_or(&base36)
        .to_string();
    parsed["id"] = json!(format!("chatcmpl-{fallback}"));
    true
}

/// `Date.now().toString(36)` — base-36 tanpa padding.
pub fn to_base36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut buf = Vec::new();
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    buf.reverse();
    String::from_utf8(buf).unwrap()
}

/// `fallbackToolCallId` — id tool_call fallback saat provider menghilangkannya.
pub fn fallback_tool_call_id(index: Option<usize>, now_ts: u64) -> String {
    match index {
        Some(i) => format!("call_{i}_{}", to_base36(now_ts)),
        None => format!("call_{}", to_base36(now_ts)),
    }
}

/// `ensureStreamToolCallIds` — jamin tiap tool_call stream punya id stabil.
/// Mengembalikan `true` bila ada chunk yang diubah.
pub fn ensure_stream_tool_call_ids(
    chunk: &mut Value,
    seen_ids: &mut Map<String, Value>,
    now_ts: u64,
) -> bool {
    let Some(choices) = chunk.get_mut("choices").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for choice in choices.iter_mut() {
        let Some(calls) = choice.get_mut("delta").and_then(|d| d.get_mut("tool_calls")).and_then(Value::as_array_mut) else {
            continue;
        };
        for tc in calls.iter_mut() {
            if !tc.is_object() {
                continue;
            }
            if let Some(id) = tc["id"].as_str() {
                if !id.is_empty() {
                    if let Some(index) = tc["index"].as_u64() {
                        seen_ids.insert(index.to_string(), json!(id));
                    }
                    continue;
                }
            }
            let index = tc["index"].as_u64();
            let known = index.and_then(|i| seen_ids.get(&i.to_string())).cloned();
            let id = known.unwrap_or_else(|| json!(fallback_tool_call_id(index.map(|i| i as usize), now_ts)));
            tc["id"] = id.clone();
            if let Some(i) = index {
                seen_ids.insert(i.to_string(), id);
            }
            changed = true;
        }
    }
    changed
}

/// `cleanUsagePayload` — bersihkan field usage null / perf_metrics null, rekursif.
fn clean_usage_payload(payload: Value) -> Value {
    match payload {
        Value::Object(map) => {
            let mut cleaned = map;
            if cleaned.contains_key("usage") {
                if cleaned["usage"].is_null() {
                    cleaned.remove("usage");
                } else if cleaned["usage"].is_object()
                    && cleaned["usage"]["perf_metrics"].is_null()
                {
                    let mut usage = cleaned["usage"].as_object().unwrap().clone();
                    usage.remove("perf_metrics");
                    cleaned.insert("usage".into(), Value::Object(usage));
                }
            }
            if let Some(resp) = cleaned.get("response").cloned() {
                if resp.is_object() {
                    let cleaned_resp = clean_usage_payload(resp);
                    if cleaned_resp != cleaned["response"] {
                        cleaned.insert("response".into(), cleaned_resp);
                    }
                }
            }
            Value::Object(cleaned)
        }
        other => other,
    }
}

/// `formatSSE` — format Value menjadi frame SSE.
/// - null → `data: null\n\n`
/// - `{done:true}` → `data: [DONE]\n\n`
/// - `{event,data}` (Responses) → `event: {event}\ndata: {data}\n\n`
/// - sourceFormat claude & ada `type` → `event: {type}\ndata: {...}\n\n`
/// - default → `data: {...}\n\n`
///
/// ponytail: JSON.stringify referensi mempertahankan urutan insert key; serde_json
/// tanpa `preserve_order` memakai BTreeMap (alfabetis). Urutan byte tidak kontrak,
/// tapi isi JSON identik. Kalau butuh byte-persis, bangun map manual (lih.
/// `transport::chat_chunk_sse`).
pub fn format_sse(data: &Value, source_format: Format) -> String {
    if data.is_null() {
        return "data: null\n\n".to_string();
    }
    if data["done"].as_bool() == Some(true) {
        return "data: [DONE]\n\n".to_string();
    }
    // OpenAI Responses: `{event, data}`.
    if data["event"].is_string() && data["data"].is_object() {
        let event = data["event"].as_str().unwrap_or("");
        let cleaned = clean_usage_payload(data["data"].clone());
        return format!("event: {event}\ndata: {cleaned}\n\n");
    }
    let cleaned = clean_usage_payload(data.clone());
    // Claude: `{type}` → event framing.
    if source_format == Format::Claude && cleaned["type"].is_string() {
        let evt = cleaned["type"].as_str().unwrap_or("");
        return format!("event: {evt}\ndata: {cleaned}\n\n");
    }
    format!("data: {cleaned}\n\n")
}

/// `restoreToolNames` — restore nama tool alias → asli lewat tool_name_map.
/// Hanya aktif bila map tidak kosong (padanan `opencodeFingerprint.js`).
pub fn restore_tool_names(mut payload: Value, tool_name_map: &std::collections::HashMap<String, String>) -> Value {
    if tool_name_map.is_empty() {
        return payload;
    }
    if payload.is_array() {
        let items: Vec<Value> = payload.as_array().unwrap().iter().map(|i| restore_tool_names(i.clone(), tool_name_map)).collect();
        return Value::Array(items);
    }
    if !payload.is_object() {
        return payload;
    }

    // Claude content_block_start.
    if payload["type"].as_str() == Some("content_block_start") {
        let block = payload["content_block"].as_object().cloned();
        if let Some(mut b) = block {
            if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                if let Some(name) = b.get("name").and_then(Value::as_str) {
                    if let Some(orig) = tool_name_map.get(name) {
                        b.insert("name".into(), json!(orig));
                        payload["content_block"] = Value::Object(b);
                    }
                }
            }
        }
    }

    // Claude message content array.
    if let Some(content) = payload.get_mut("content").and_then(Value::as_array_mut) {
        for block in content.iter_mut() {
            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                if let Some(name) = block.get("name").and_then(Value::as_str) {
                    if let Some(orig) = tool_name_map.get(name) {
                        block["name"] = json!(orig);
                    }
                }
            }
        }
    }

    // OpenAI chat: choices[].delta/message[].tool_calls.
    if let Some(choices) = payload.get_mut("choices").and_then(Value::as_array_mut) {
        for choice in choices.iter_mut() {
            for holder in ["delta", "message"] {
                if let Some(delta) = choice.get_mut(holder).and_then(Value::as_object_mut) {
                    if let Some(calls) = delta.get_mut("tool_calls").and_then(Value::as_array_mut) {
                        for call in calls.iter_mut() {
                            if let Some(name) = call.get("function").and_then(|f| f.get("name")).and_then(Value::as_str) {
                                if let Some(orig) = tool_name_map.get(name) {
                                    call["function"]["name"] = json!(orig);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // OpenAI Responses output[].function_call.
    if let Some(output) = payload.get_mut("output").and_then(Value::as_array_mut) {
        for item in output.iter_mut() {
            if item.get("type").and_then(Value::as_str) == Some("function_call") {
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    if let Some(orig) = tool_name_map.get(name) {
                        item["name"] = json!(orig);
                    }
                }
            }
        }
    }

    // OpenAI Responses SSE item.function_call.
    if payload["item"]["type"].as_str() == Some("function_call") {
        if let Some(name) = payload["item"]["name"].as_str() {
            if let Some(orig) = tool_name_map.get(name) {
                payload["item"]["name"] = json!(orig);
            }
        }
    }

    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(s: &str) -> Format {
        s.parse().unwrap()
    }

    #[test]
    fn parse_sse_line_basic() {
        let v = parse_sse_line("data: {\"a\":1}", f("openai")).unwrap();
        assert_eq!(v, json!({"a": 1}));
    }

    #[test]
    fn parse_sse_line_done() {
        let v = parse_sse_line("data: [DONE]", f("openai")).unwrap();
        assert_eq!(v, json!({ "done": true }));
    }

    #[test]
    fn parse_sse_line_rejects_non_data() {
        assert!(parse_sse_line("event: x", f("openai")).is_none());
        assert!(parse_sse_line("", f("openai")).is_none());
    }

    #[test]
    fn format_sse_responses_event() {
        let v = json!({ "event": "response.completed", "data": { "type": "response.completed" } });
        let out = format_sse(&v, f("openai-responses"));
        assert!(out.starts_with("event: response.completed\n"), "got {out}");
        assert!(out.ends_with("\n\n"));
    }

    #[test]
    fn format_sse_done_sentinel() {
        let out = format_sse(&json!({ "done": true }), f("openai"));
        assert_eq!(out, "data: [DONE]\n\n");
    }

    #[test]
    fn format_sse_claude_event_framing() {
        let v = json!({ "type": "content_block_delta", "delta": { "text": "hi" } });
        let out = format_sse(&v, f("claude"));
        assert!(out.starts_with("event: content_block_delta\n"));
    }

    #[test]
    fn ensure_stream_tool_call_ids_mints_on_new_index() {
        let mut chunk = json!({
            "choices": [ { "delta": { "tool_calls": [ { "index": 3, "function": { "name": "f", "arguments": "{}" } } ] } } ]
        });
        let mut seen = Map::new();
        let changed = ensure_stream_tool_call_ids(&mut chunk, &mut seen, 1000);
        assert!(changed);
        let id = chunk["choices"][0]["delta"]["tool_calls"][0]["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("call_3_"), "got {id}");
        // Same index reuses id.
        let mut chunk2 = json!({ "choices": [ { "delta": { "tool_calls": [ { "index": 3, "function": { "name": "f", "arguments": "{}" } } ] } } ] });
        let changed2 = ensure_stream_tool_call_ids(&mut chunk2, &mut seen, 9999);
        // Id dipakai ulang (stabil), tapi chunk tetap diubah karena menerima id.
        assert!(changed2);
        assert_eq!(chunk2["choices"][0]["delta"]["tool_calls"][0]["id"], json!(id));
    }
}