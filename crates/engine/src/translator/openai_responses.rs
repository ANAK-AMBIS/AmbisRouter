//! Pasangan openai ↔ openai-responses.
//!
//! Port dari `open-sse/translator/request/openai-responses.js` (v0.5.112):
//! `openaiResponsesToOpenAIRequest` dan `openaiToOpenAIResponsesRequest`.
//! Semua fungsi murni di atas `serde_json::Value`; tidak ada panic.

use serde_json::{Map, Value};

use super::responses_tools::{PreparedTools, ResponsesTools};
use super::{Pair, RequestContext, StreamState, TranslatedRequest};
use crate::wire::Format;

/// Kunci sementara di body hasil translasi; dilepas `convert_raw` sebelum body dikirim.
pub(super) const RESPONSES_TOOLS_KEY: &str = "_responsesTools";

// ===== batas & konstanta dari referensi =====

const MAX_TOOL_NAME_LEN: usize = 64;
const MAX_RESPONSES_CALL_ID_LEN: usize = 64;

/// Fallback id `call_<waktu>_<seq>` di referensi memakai `Date.now()`; di sini
/// dibuat deterministik memakai penghitung berurutan (aturan porting: tanpa jam sistem).
fn next_fallback_call_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("call_0_{n}")
}

/// `clampResponsesCallId`: id invalid → fallback deterministik; terlalu panjang → potong 64.
pub fn clamp_responses_call_id(id: Option<&str>) -> String {
    match id {
        Some(s) if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') => {
            if s.chars().count() > MAX_RESPONSES_CALL_ID_LEN {
                s.chars().take(MAX_RESPONSES_CALL_ID_LEN).collect()
            } else {
                s.to_string()
            }
        }
        _ => next_fallback_call_id(),
    }
}

/// `coerceResponsesArguments`: normalisasi `arguments` menjadi string JSON.
pub fn coerce_responses_arguments(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "{}".to_string(),
        Some(Value::String(s)) if s.is_empty() => "{}".to_string(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(_) => s.clone(),
            Err(_) => "{}".to_string(),
        },
        Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
    }
}

/// `coerceResponsesOutput`: normalisasi `output` tool result menjadi string.
pub fn coerce_responses_output(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        None | Some(Value::Null) => String::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|c| match c.get("text") {
                Some(Value::Null) | None => serde_json::to_string(c).unwrap_or_else(|_| "null".into()),
                Some(t) => value_to_js_string(t),
            })
            .collect::<Vec<_>>()
            .join(""),
        Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
    }
}

/// `String(x)` ala JS untuk nilai yang sudah dipastikan bukan null/undefined.
fn value_to_js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
    }
}

// ===== openai-responses → openai =====

/// Port `normalizeResponsesInput` (formats/responsesApi.js).
/// `None` berarti input tidak bisa dinormalisasi → pemanggil mengembalikan body apa adanya.
fn normalize_responses_input(input: &Value) -> Option<Vec<Value>> {
    match input {
        Value::String(s) => {
            let text = if s.is_empty() { "..." } else { s.as_str() };
            Some(vec![single_user_message(text)])
        }
        Value::Array(items) => {
            if items.is_empty() {
                Some(vec![single_user_message("...")])
            } else {
                Some(items.clone())
            }
        }
        Value::Object(_) => Some(vec![input.clone()]),
        _ => None,
    }
}

fn single_user_message(text: &str) -> Value {
    serde_json::json!({
        "role": "user",
        "content": [{ "type": "input_text", "text": text }]
    })
}

/// Port `extractReasoningText` (concerns/reasoning.js, cabang yang dipakai di sini).
fn extract_reasoning_text(item: &Value) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(summary) = item.get("summary").and_then(Value::as_array) {
        for s in summary {
            if let Some(t) = s.get("text").and_then(Value::as_str) {
                if !t.is_empty() {
                    parts.push(t);
                }
            }
        }
    }
    if let Some(content) = item.get("content").and_then(Value::as_array) {
        for c in content {
            if let Some(t) = c.get("text").and_then(Value::as_str) {
                if !t.is_empty() {
                    parts.push(t);
                }
            }
        }
    }
    parts.join("\n")
}

/// Konversi satu part konten pesan responses → blok OpenAI chat.
fn convert_content_part(c: &Value) -> Value {
    let ctype = c.get("type").and_then(Value::as_str).unwrap_or("");
    match ctype {
        "input_text" | "output_text" => {
            serde_json::json!({ "type": "text", "text": c.get("text").cloned().unwrap_or(Value::Null) })
        }
        "input_image" => {
            let image_url = c
                .get("image_url")
                .and_then(Value::as_str)
                .or_else(|| c.get("file_id").and_then(Value::as_str))
                .unwrap_or("");
            let detail = c.get("detail").and_then(Value::as_str).unwrap_or("auto");
            serde_json::json!({ "type": "image_url", "image_url": { "url": image_url, "detail": detail } })
        }
        _ => c.clone(),
    }
}

/// Port `openaiResponsesToOpenAIRequest`.
pub fn openai_responses_to_openai_request(model: &str, body: &Value, stream: bool) -> Value {
    let _ = (model, stream);
    let body = match body.as_object() {
        Some(o) => o,
        None => return body.clone(),
    };

    let mut result = body.clone();
    // Hanya translator yang boleh mengisi kunci ini.
    result.remove(RESPONSES_TOOLS_KEY);
    // Tanpa input, atau input bertipe aneh: body dilewatkan apa adanya.
    let input = body.get("input").unwrap_or(&Value::Null);
    let Some(items) = normalize_responses_input(input) else {
        return Value::Object(result);
    };
    let response_tools: Vec<Value> = body
        .get("tools")
        .into_iter()
        .chain(items.iter().filter(|i| i["type"] == "additional_tools").filter_map(|i| i.get("tools")))
        .filter_map(Value::as_array)
        .flatten()
        .cloned()
        .collect();
    let Some(mut prepared) = PreparedTools::new(response_tools, body.get("tool_choice")) else {
        return Value::Null;
    };
    result.insert("messages".into(), Value::Array(Vec::new()));
    let mut messages: Vec<Value> = Vec::new();

    // instructions → pesan system pertama.
    if let Some(instructions) = body.get("instructions").and_then(Value::as_str) {
        messages.push(serde_json::json!({ "role": "system", "content": instructions }));
    }

    let mut current_assistant_msg: Option<Value> = None;
    let mut pending_tool_results: Vec<Value> = Vec::new();
    let mut pending_reasoning = String::new();
    let mut pending_reasoning_encrypted = String::new();

    // Lampirkan buffer reasoning ke pesan assistant; kosongkan buffer setelahnya.
    fn attach_pending_reasoning(msg: &mut Map<String, Value>, text: &mut String, encrypted: &mut String) {
        if !text.is_empty() {
            msg.insert("reasoning_content".into(), Value::String(std::mem::take(text)));
        }
        if !encrypted.is_empty() {
            msg.insert("encrypted_content".into(), Value::String(std::mem::take(encrypted)));
        }
    }

    for item in &items {
        let item = match item.as_object() {
            Some(o) => o,
            None => continue,
        };
        let item_type = item
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                item.contains_key("role").then(|| "message".to_string())
            });

        match item_type.as_deref() {
            Some("message") => {
                // Flush pesan assistant yang menumpuk sebelum pesan baru.
                if let Some(prev) = current_assistant_msg.take() {
                    messages.push(prev);
                }
                let flushed = std::mem::take(&mut pending_tool_results);
                messages.extend(flushed);

                let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                let content = match item.get("content") {
                    Some(Value::Array(parts)) => {
                        Value::Array(parts.iter().map(convert_content_part).collect())
                    }
                    other => other.cloned().unwrap_or(Value::Null),
                };
                let mut msg = serde_json::json!({ "role": role, "content": content });
                if role == "assistant" {
                    attach_pending_reasoning(
                        msg.as_object_mut().unwrap(),
                        &mut pending_reasoning,
                        &mut pending_reasoning_encrypted,
                    );
                } else {
                    pending_reasoning.clear();
                    pending_reasoning_encrypted.clear();
                }
                messages.push(msg);
            }
            Some("function_call") | Some("custom_tool_call") => {
                let custom = item_type.as_deref() == Some("custom_tool_call");
                // Quirk #444 (dipertahankan): function_call tanpa nama dilewati tapi
                // tetap membuat assistant kosong dengan tool_calls:[].
                if current_assistant_msg.is_none() {
                    let mut msg = serde_json::json!({ "role": "assistant", "content": Value::Null, "tool_calls": [] });
                    attach_pending_reasoning(
                        msg.as_object_mut().unwrap(),
                        &mut pending_reasoning,
                        &mut pending_reasoning_encrypted,
                    );
                    current_assistant_msg = Some(msg);
                }

                let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                if item.get("name").and_then(Value::as_str).is_none()
                    || name.trim().is_empty()
                {
                    continue;
                }
                let name = prepared.flatten_name(item.get("namespace").and_then(Value::as_str), name);

                // arguments: custom tool dibungkus {input}; function_call dipakai apa adanya.
                let tool_input = if custom {
                    let raw = item.get("input").cloned().unwrap_or(Value::String(String::new()));
                    let input_str = match &raw {
                        Value::String(s) => s.clone(),
                        other => serde_json::to_string(other).unwrap_or_else(|_| "\"\"".into()),
                    };
                    Value::Object(
                        [("input".to_string(), Value::String(input_str))]
                            .into_iter()
                            .collect(),
                    )
                } else {
                    item.get("arguments").cloned().unwrap_or(Value::Null)
                };                let arguments = match &tool_input {
                    Value::String(s) => s.clone(),
                    Value::Null => "{}".to_string(),
                    other => serde_json::to_string(other).unwrap_or_else(|_| "{}".into()),
                };

                let call = serde_json::json!({
                    "id": item.get("call_id").cloned().unwrap_or(Value::Null),
                    "type": "function",
                    "function": { "name": name, "arguments": arguments }
                });
                if let Some(msg) = current_assistant_msg.as_mut() {
                    msg["tool_calls"]
                        .as_array_mut()
                        .expect("tool_calls selalu array")
                        .push(call);
                }
            }
            Some("function_call_output") | Some("custom_tool_call_output") => {
                // Flush assistant + tool results menumpuk, lalu pesan tool langsung.
                if let Some(prev) = current_assistant_msg.take() {
                    messages.push(prev);
                }
                let flushed = std::mem::take(&mut pending_tool_results);
                messages.extend(flushed);

                let output = match item.get("output") {
                    Some(v) => v,
                    None => continue, // JSON.stringify(undefined) menghilangkan key content.
                };
                let content = match output {
                    Value::String(s) => s.clone(),
                    other => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
                };
                messages.push(serde_json::json!({
                    "role": "tool",
                    "tool_call_id": item.get("call_id").cloned().unwrap_or(Value::Null),
                    "content": content
                }));
            }
            Some("reasoning") => {
                let txt = extract_reasoning_text(&Value::Object(item.clone()));
                if !txt.is_empty() {
                    pending_reasoning = if pending_reasoning.is_empty() {
                        txt
                    } else {
                        format!("{pending_reasoning}\n{txt}")
                    };
                }
                if let Some(enc) = item.get("encrypted_content").and_then(Value::as_str) {
                    if !enc.is_empty() {
                        pending_reasoning_encrypted = enc.to_string();
                    }
                }
            }
            _ => {}
        }
    }

    // Flush sisa.
    if let Some(prev) = current_assistant_msg.take() {
        messages.push(prev);
    }
    let flushed = std::mem::take(&mut pending_tool_results);
    messages.extend(flushed);
    result.insert("messages".into(), Value::Array(messages));

    // Konversi tools responses → chat completions.
    let mut responses_tools = ResponsesTools::default();
    if !prepared.tools.is_empty() {
        let mut converted: Vec<Value> = Vec::new();
        for tool in &prepared.tools {
            // Sudah format chat completions: diteruskan apa adanya.
            if tool.get("function").is_some() {
                converted.push(tool.clone());
                continue;
            }
            // Hosted tool (web_search dan sejenisnya) tidak bisa diwakili function.
            if !matches!(tool.get("type").and_then(Value::as_str), None | Some("function" | "custom")) {
                continue;
            }
            let name = match tool.get("name").and_then(Value::as_str) {
                Some(n) if !n.trim().is_empty() => n,
                // Hosted tool tanpa nama tidak bisa direpresentasikan → buang.
                _ => continue,
            };
            if tool.get("type").and_then(Value::as_str) == Some("custom") {
                responses_tools.custom.insert(name.to_string());
                let syntax = tool.pointer("/format/syntax").and_then(Value::as_str).unwrap_or("");
                let definition = tool
                    .pointer("/format/definition")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut desc_parts: Vec<&str> = Vec::new();
                let desc = tool.get("description").and_then(Value::as_str).unwrap_or("");
                desc_parts.push(desc);
                let format_hint = [syntax, definition]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n");
                if !format_hint.is_empty() {
                    desc_parts.push(&format_hint);
                }
                let description = desc_parts
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n\n");
                converted.push(serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": description,
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "input": {
                                    "type": "string",
                                    "description": "Raw freeform input for this custom tool"
                                }
                            },
                            "required": ["input"],
                            "additionalProperties": false
                        }
                    }
                }));
            } else {
                let description = tool.get("description").and_then(Value::as_str).unwrap_or("");
                let mut function = serde_json::json!({
                    "name": name,
                    "description": description,
                    "parameters": normalize_tool_parameters(tool.get("parameters"))
                });
                if let Some(strict) = tool.get("strict") {
                    function["strict"] = strict.clone();
                }
                converted.push(serde_json::json!({ "type": "function", "function": function }));
            }
        }
        result["tools"] = Value::Array(converted);
    }
    if let Some(choice) = prepared.tool_choice.take() {
        result.insert("tool_choice".into(), choice);
    }
    responses_tools.namespaces = prepared.namespaces;
    if !responses_tools.custom.is_empty() || !responses_tools.namespaces.is_empty() {
        result.insert(RESPONSES_TOOLS_KEY.into(), responses_tools.to_json());
    }

    // max_output_tokens → max_tokens (sekali).
    if let Some(mot) = result.get("max_output_tokens").cloned() {
        if result.get("max_tokens").is_none() {
            result.insert("max_tokens".into(), mot);
        }
        result.remove("max_output_tokens");
    }

    // Bersihkan field khusus responses.
    for key in ["input", "instructions", "include", "prompt_cache_key", "store", "reasoning", "client_metadata"] {
        result.remove(key);
    }
    if let Some(Value::Object(effort)) = body.get("reasoning") {
        if let Some(e) = effort.get("effort").and_then(Value::as_str) {
            result.insert("reasoning_effort".into(), Value::String(e.to_string()));
        }
    }

    Value::Object(result)
}

/// `normalizeToolParameters`: pastikan schema object punya `properties`.
fn normalize_tool_parameters(params: Option<&Value>) -> Value {
    match params {
        None | Some(Value::Null) => serde_json::json!({ "type": "object", "properties": {} }),
        Some(p) if p.get("type").and_then(Value::as_str) == Some("object") && p.get("properties").is_none() => {
            let mut out = p.clone();
            out["properties"] = serde_json::json!({});
            out
        }
        Some(p) => p.clone(),
    }
}

/// Evaluasi truthiness ala JS untuk nilai `input` pada gerbang `if (!body.input)`.
/// `null`, `false`, string kosong, angka 0 dianggap falsy.
fn is_js_falsy(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !*b,
        Value::String(s) => s.is_empty(),
        Value::Number(n) => n.as_f64().map(|f| f == 0.0).unwrap_or(false),
        _ => false,
    }
}

// ===== openai → openai-responses =====

/// Port `extractInstructionsText`: teks dari pesan system/developer untuk `instructions`.
fn extract_instructions_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|c| {
                c.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| c.get("content").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string()
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Port `buildReasoningInputItem`: item reasoning dari field assistant chat.
fn build_reasoning_input_item(msg: &Value) -> Option<Value> {
    let obj = msg.as_object()?;
    let encrypted = ["encrypted_content", "reasoning_encrypted_content"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .or_else(|| {
            obj.get("reasoning")
                .and_then(|r| r.get("encrypted_content"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_string();

    let summary_text = if let Some(rc) = obj.get("reasoning_content").and_then(Value::as_str) {
        (!rc.trim().is_empty()).then(|| rc.to_string())
    } else if let Some(r) = obj.get("reasoning").and_then(Value::as_str) {
        (!r.trim().is_empty()).then(|| r.to_string())
    } else if let Some(details) = obj.get("reasoning_details").and_then(Value::as_array) {
        let joined = details
            .iter()
            .map(|d| {
                d.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| d.get("content").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string()
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        (!joined.is_empty()).then(|| joined)
    } else {
        None
    };

    if encrypted.is_empty() && summary_text.is_none() {
        return None;
    }

    let mut item = serde_json::json!({ "type": "reasoning" });
    if let Some(text) = summary_text {
        item["summary"] = serde_json::json!([{ "type": "summary_text", "text": text }]);
    }
    if !encrypted.is_empty() {
        item["encrypted_content"] = Value::String(encrypted);
    }
    Some(item)
}

/// Port `openaiToOpenAIResponsesRequest`.
pub fn openai_to_openai_responses_request(model: &str, body: &Value, stream: bool) -> Value {
    let _ = stream;
    let body_obj = match body.as_object() {
        Some(o) => o,
        None => return body.clone(),
    };

    // Body sudah format responses (mis. Cursor CLI lewat /chat/completions dengan input[]).
    if let Some(input) = body_obj.get("input") {
        if !is_js_falsy(input) {
            let mut out = body_obj.clone();
            out.insert("model".into(), Value::String(model.to_string()));
            out.insert("stream".into(), Value::Bool(true));
            if out.get("max_output_tokens").is_none() {
                if let Some(mct) = out.remove("max_completion_tokens") {
                    out.insert("max_output_tokens".into(), mct);
                } else if let Some(mt) = out.remove("max_tokens") {
                    out.insert("max_output_tokens".into(), mt);
                }
            } else {
                out.remove("max_tokens");
                out.remove("max_completion_tokens");
            }
            return Value::Object(out);
        }
    }

    let mut result: Map<String, Value> = serde_json::json!({
        "model": model,
        "input": [],
        "stream": true,
        "store": false
    })
    .as_object()
    .cloned()
    .expect("literal objek");
    result.insert("input".into(), Value::Array(Vec::new()));

    let mut has_system_message = false;
    let empty = Vec::new();
    let messages = body_obj
        .get("messages")
        .and_then(Value::as_array)
        .unwrap_or(&empty);

    for msg in messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "system" | "developer" => {
                if !has_system_message {
                    let text = msg
                        .get("content")
                        .map(extract_instructions_text)
                        .unwrap_or_default();
                    result.insert("instructions".into(), Value::String(text));
                    has_system_message = true;
                }
            }
            "user" | "assistant" => {
                if role == "assistant" {
                    if let Some(reasoning_item) = build_reasoning_input_item(msg) {
                        result["input"].as_array_mut().unwrap().push(reasoning_item);
                    }
                }

                let content_type = if role == "user" { "input_text" } else { "output_text" };
                let content: Vec<Value> = match msg.get("content") {
                    Some(Value::String(s)) => {
                        vec![serde_json::json!({ "type": content_type, "text": s })]
                    }
                    Some(Value::Array(parts)) => parts
                        .iter()
                        .map(|c| {
                            let ctype = c.get("type").and_then(Value::as_str).unwrap_or("");
                            match ctype {
                                "text" => serde_json::json!({ "type": content_type, "text": c.get("text").cloned().unwrap_or(Value::Null) }),
                                "image_url" => {
                                    let url: Option<Value> = match c.get("image_url") {
                                        Some(Value::String(s)) => Some(Value::String(s.clone())),
                                        Some(obj) => obj.get("url").cloned(),
                                        None => None,
                                    };
                                    let detail = c
                                        .pointer("/image_url/detail")
                                        .and_then(Value::as_str)
                                        .unwrap_or("auto");
                                    serde_json::json!({
                                        "type": "input_image",
                                        "image_url": url,
                                        "detail": detail
                                    })
                                }
                                "input_image" => c.clone(),
                                _ => {
                                    // Tipe tak dikenal diserialisasi sebagai teks.
                                    let text = c
                                        .get("text")
                                        .or_else(|| c.get("content"))
                                        .cloned()
                                        .unwrap_or_else(|| serde_json::to_value(c).unwrap_or(Value::Null));
                                    let text = match &text {
                                        Value::String(s) => s.clone(),
                                        other => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
                                    };
                                    serde_json::json!({ "type": content_type, "text": text })
                                }
                            }
                        })
                        .collect(),
                    _ => Vec::new(),
                };

                if !content.is_empty() {
                    result["input"].as_array_mut().unwrap().push(serde_json::json!({
                        "type": "message",
                        "role": role,
                        "content": content
                    }));
                }

                if role == "assistant" {
                    if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
                        for tc in tool_calls {
                            // Quirk #444: function_call tanpa nama dilewati.
                            let name = tc
                                .pointer("/function/name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .unwrap_or("");
                            if name.is_empty() {
                                continue;
                            }
                            let name = name.chars().take(MAX_TOOL_NAME_LEN).collect::<String>();
                            result["input"].as_array_mut().unwrap().push(serde_json::json!({
                                "type": "function_call",
                                "call_id": clamp_responses_call_id(tc.get("id").and_then(Value::as_str)),
                                "name": name,
                                "arguments": coerce_responses_arguments(tc.pointer("/function/arguments"))
                            }));
                        }
                    }
                }
            }
            "tool" => {
                result["input"].as_array_mut().unwrap().push(serde_json::json!({
                    "type": "function_call_output",
                    "call_id": clamp_responses_call_id(msg.get("tool_call_id").and_then(Value::as_str)),
                    "output": coerce_responses_output(msg.get("content"))
                }));
            }
            _ => {}
        }
    }

    if !has_system_message {
        result.insert("instructions".into(), Value::String(String::new()));
    }

    // Konversi tools chat → responses.
    if let Some(tools) = body_obj.get("tools").and_then(Value::as_array) {
        let converted: Vec<Value> = tools
            .iter()
            .filter_map(|tool| {
                if tool.get("type").and_then(Value::as_str) != Some("function") {
                    return Some(tool.clone());
                }
                let name = tool
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if name.is_empty() {
                    return None;
                }
                let name = name.chars().take(MAX_TOOL_NAME_LEN).collect::<String>();
                let mut item = serde_json::json!({
                    "type": "function",
                    "name": name,
                    "description": tool.pointer("/function/description").and_then(Value::as_str).unwrap_or(""),
                    "parameters": normalize_tool_parameters(tool.pointer("/function/parameters"))
                });
                if let Some(strict) = tool.pointer("/function/strict") {
                    item["strict"] = strict.clone();
                }
                Some(item)
            })
            .collect();
        result.insert("tools".into(), Value::Array(converted));
    }

    // Passthrough parameter umum.
    let obj = &mut result;
    macro_rules! pass {
        ($key:literal) => {
            if let Some(v) = body_obj.get($key) {
                obj.insert($key.to_string(), v.clone());
            }
        };
    }
    pass!("temperature");
    if let Some(v) = body_obj
        .get("max_output_tokens")
        .or_else(|| body_obj.get("max_completion_tokens"))
        .or_else(|| body_obj.get("max_tokens"))
    {
        obj.insert("max_output_tokens".into(), v.clone());
    }
    pass!("top_p");
    pass!("reasoning");
    if let Some(effort) = body_obj.get("reasoning_effort") {
        obj.insert(
            "reasoning".into(),
            serde_json::json!({ "effort": effort, "summary": "auto" }),
        );
    }
    pass!("service_tier");
    pass!("prompt_cache_key");

    Value::Object(result)
}

// ===== pendaftaran pasangan =====

/// Pair openai-responses → openai.
pub struct ResponsesToOpenai;

impl Pair for ResponsesToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: openai_responses_to_openai_request(ctx.model, ctx.body, ctx.stream),
            ..Default::default()
        }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        super::responses_stream::responses_to_openai_frame(state, frame)
    }
}

/// Pair openai → openai-responses.
pub struct OpenaiToResponses;

impl Pair for OpenaiToResponses {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: openai_to_openai_responses_request(ctx.model, ctx.body, ctx.stream),
            ..Default::default()
        }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        super::responses_stream::openai_to_responses_frame(state, frame)
    }
}

/// Daftarkan kedua arah ke registry.
pub fn register_pairs(translator: &mut super::Translator) {
    translator.register(
        Format::OpenaiResponses,
        Format::Openai,
        Box::new(ResponsesToOpenai),
    );
    translator.register(
        Format::Openai,
        Format::OpenaiResponses,
        Box::new(OpenaiToResponses),
    );
}
