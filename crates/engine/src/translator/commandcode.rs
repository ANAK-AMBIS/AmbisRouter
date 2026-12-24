//! Pasangan openai ↔ commandcode.
//!
//! Port dari `open-sse/translator/request/openai-to-commandcode.js` (222 baris)
//! dan `open-sse/translator/response/commandcode-to-openai.js` (183 baris), plus
//! `toCommandCodeSessionUuid` (`shared/commandCodeHeaders.js`).
//! Semua fungsi murni di atas `serde_json::Value`; tidak ada panic.

use std::collections::HashMap;

use serde_json::{json, Map, Value};
use sha2::Digest;

use super::shared::parse_data_uri;
use super::shared_stream::{
    build_chunk, fallback_tool_call_id, reasoning_delta, to_openai_finish, to_openai_usage,
};
use super::{Pair, RequestContext, StreamState, TranslatedRequest};
use crate::wire::Format;

// ===== konstanta dari referensi =====

/// `DEFAULT_MAX_TOKENS` (`config/runtimeConfig.js`).
const DEFAULT_MAX_TOKENS: i64 = 64000;
/// 9router mengirim folder kerjanya sendiri; di sini nama netral, supaya nama pengguna dan
/// folder di komputer ini tidak ikut terkirim.
const COMMAND_CODE_WORKING_DIR: &str = "/workspace";

/// `flattenText`: null → "", string apa adanya, array bagian teks digabung "\n",
/// selain itu `String(content)` (serialisasi JSON).
fn flatten_text(content: &Value) -> String {
    match content {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut out: Vec<String> = Vec::new();
            for part in parts {
                match part {
                    Value::String(s) => out.push(s.clone()),
                    Value::Object(obj) => {
                        if let Some(Value::String(t)) = obj.get("text") {
                            out.push(t.clone());
                        }
                    }
                    _ => {}
                }
            }
            out.join("\n")
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

/// Kebenaran ala JS (`||`): false, 0, "", null dianggap falsy; object/array selalu truthy.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0 && f.is_finite()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `toNativeImageBlock`: image_url / image data-URI / source base64 → blok image
/// commandcode. `None` bila bukan gambar yang dikenali.
fn to_native_image_block(part: &Value) -> Option<Value> {
    let obj = part.as_object()?;
    let kind = obj.get("type").and_then(Value::as_str);

    if kind == Some("image_url") {
        let url = match obj.get("image_url") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Object(u)) => u.get("url").and_then(Value::as_str).map(str::to_string),
            _ => None,
        }?;
        let (mime, base64) = parse_data_uri(&url)?;
        return Some(json!({
            "type": "image",
            "image": format!("data:{mime};base64,{base64}"),
            "mimeType": mime,
            "mediaType": mime,
        }));
    }

    if kind == Some("image") || kind == Some("claude-image") {
        if let Some(Value::String(image)) = obj.get("image") {
            if image.starts_with("data:") {
                let mime = obj
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
                    .or_else(|| parse_data_uri(image).map(|(m, _)| m))
                    .unwrap_or_else(|| "image/png".to_string());
                return Some(json!({
                    "type": "image",
                    "image": image,
                    "mimeType": mime,
                    "mediaType": mime,
                }));
            }
        }
        if let Some(source) = obj.get("source") {
            if source.get("type").and_then(Value::as_str) == Some("base64") {
                if let Some(Value::String(data)) = source.get("data") {
                    let mime = source
                        .get("media_type")
                        .and_then(Value::as_str)
                        .filter(|m| !m.is_empty())
                        .unwrap_or("image/png");
                    return Some(json!({
                        "type": "image",
                        "image": format!("data:{mime};base64,{data}"),
                        "mimeType": mime,
                        "mediaType": mime,
                    }));
                }
            }
        }
    }

    None
}

/// `toContentBlocks`: konten openai bebas → array blok `{type:"text"|"image"}`.
fn to_content_blocks(content: &Value) -> Vec<Value> {
    let text_block = |text: &str| json!({ "type": "text", "text": text });
    match content {
        Value::Null => vec![text_block("")],
        Value::String(s) => vec![text_block(s)],
        Value::Array(parts) => {
            let mut blocks: Vec<Value> = Vec::new();
            for part in parts {
                match part {
                    Value::String(s) => blocks.push(text_block(s)),
                    Value::Object(obj) => {
                        if obj.get("type").and_then(Value::as_str) == Some("text")
                            && obj.get("text").map(|t| t.is_string()).unwrap_or(false)
                        {
                            blocks.push(text_block(obj.get("text").and_then(Value::as_str).unwrap_or("")));
                            continue;
                        }
                        if let Some(image) = to_native_image_block(part) {
                            blocks.push(image);
                        } else if obj.get("text").map(|t| t.is_string()).unwrap_or(false) {
                            blocks.push(text_block(obj.get("text").and_then(Value::as_str).unwrap_or("")));
                        }
                    }
                    _ => {}
                }
            }
            if blocks.is_empty() {
                vec![text_block("")]
            } else {
                blocks
            }
        }
        other => vec![text_block(&serde_json::to_string(other).unwrap_or_default())],
    }
}

fn tool_call_name(call: &Value) -> Option<&str> {
    call.pointer("/function/name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| call["name"].as_str().filter(|name| !name.is_empty()))
}

/// Argumen tool sebagai object; teks yang bukan object tetap dibawa, tidak dibuang.
fn tool_input(arguments: &Value) -> Value {
    let text = match arguments {
        Value::Null => return json!({}),
        Value::String(text) => text,
        other => return other.clone(),
    };
    if text.trim().is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(text) {
        Ok(parsed) if parsed.is_object() || parsed.is_array() => parsed,
        Ok(parsed) => json!({ "value": parsed }),
        Err(_) => json!({ "raw": text }),
    }
}

/// `convertMessages`: system dikumpulkan terpisah (params.system), tool →
/// tool-result, assistant → reasoning/text/tool-call, selain itu user.
fn convert_messages(messages: &Value) -> (Vec<Value>, String) {
    let mut out: Vec<Value> = Vec::new();
    let mut system_texts: Vec<String> = Vec::new();

    let items = messages.as_array().cloned().unwrap_or_default();
    // Hasil tool standar tidak menyebut nama tool, sedangkan Command Code mewajibkannya.
    let tool_names: HashMap<&str, &str> = items
        .iter()
        .filter(|m| m["role"] == "assistant")
        .filter_map(|m| m["tool_calls"].as_array())
        .flatten()
        .filter_map(|call| Some((call["id"].as_str()?, tool_call_name(call)?)))
        .collect();
    for m in &items {
        let Some(obj) = m.as_object() else { continue };
        let role = obj.get("role").and_then(Value::as_str).unwrap_or("");

        if role == "system" {
            let text = flatten_text(obj.get("content").unwrap_or(&Value::Null));
            if !text.is_empty() {
                system_texts.push(text);
            }
            continue;
        }

        if role == "tool" {
            let value = match obj.get("content") {
                Some(Value::String(s)) => s.clone(),
                other => flatten_text(other.unwrap_or(&Value::Null)),
            };
            let filled = |key: &str| m[key].as_str().filter(|s| !s.is_empty());
            let call_id = filled("tool_call_id").unwrap_or("");
            let name = filled("name").or_else(|| tool_names.get(call_id).copied()).unwrap_or("unknown");
            let failed = js_truthy(&m["is_error"]) || m["status"] == "error";
            out.push(json!({
                "role": "tool",
                "content": [{
                    "type": "tool-result",
                    "toolCallId": call_id,
                    "toolName": name,
                    "output": { "type": if failed { "error-text" } else { "text" }, "value": value },
                }],
            }));
            continue;
        }

        if role == "assistant" {
            let mut blocks: Vec<Value> = Vec::new();
            let rc = obj
                .get("reasoning_content")
                .filter(|v| js_truthy(v))
                .or_else(|| obj.get("thought").filter(|v| js_truthy(v)))
                .or_else(|| obj.get("reasoning").filter(|v| js_truthy(v)))
                .map(flatten_text)
                .unwrap_or_default();
            if !rc.trim().is_empty() {
                blocks.push(json!({ "type": "reasoning", "text": rc }));
            }
            let text = flatten_text(obj.get("content").unwrap_or(&Value::Null));
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            if let Some(tool_calls) = obj.get("tool_calls").and_then(Value::as_array) {
                for tc in tool_calls {
                    blocks.push(json!({
                        "type": "tool-call",
                        "toolCallId": tc["id"].as_str().unwrap_or(""),
                        "toolName": tool_call_name(tc).unwrap_or(""),
                        "input": tool_input(
                            tc.pointer("/function/arguments").filter(|a| !a.is_null()).unwrap_or(&tc["input"]),
                        ),
                    }));
                }
            }
            out.push(json!({
                "role": "assistant",
                "content": if blocks.is_empty() { vec![json!({ "type": "text", "text": "" })] } else { blocks },
            }));
            continue;
        }

        out.push(json!({
            "role": "user",
            "content": to_content_blocks(obj.get("content").unwrap_or(&Value::Null)),
        }));
    }

    (out, system_texts.join("\n\n"))
}

/// `convertTools`: tools openai/anthropic → `{name, description, input_schema}`;
/// kosong/tak dikenal → `None` (field tools tidak disisipkan).
fn convert_tools(tools: &Value) -> Option<Vec<Value>> {
    let items = tools.as_array()?;
    if items.is_empty() {
        return None;
    }
    let mut result: Vec<Value> = Vec::new();
    for t in items {
        let Some(obj) = t.as_object() else { continue };
        // Key undefined di referensi dibuang JSON.stringify — di sini hanya
        // disisipkan bila ada di sumber (Value::Null eksplisit tetap null).
        let mut item = Map::new();
        let function = obj.get("function").and_then(Value::as_object);
        if obj.get("type").and_then(Value::as_str) == Some("function") && function.is_some() {
            let function = function.unwrap();
            if let Some(name) = function.get("name") {
                item.insert("name".into(), name.clone());
            }
            if let Some(desc) = function.get("description") {
                item.insert("description".into(), desc.clone());
            }
            item.insert(
                "input_schema".into(),
                function
                    .get("parameters")
                    .filter(|v| js_truthy(v))
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object" })),
            );
        } else if obj.get("name").map(js_truthy).unwrap_or(false) {
            let schema = obj
                .get("input_schema")
                .filter(|v| js_truthy(v))
                .or_else(|| obj.get("parameters").filter(|v| js_truthy(v)));
            if let Some(schema) = schema {
                item.insert("name".into(), obj["name"].clone());
                if let Some(desc) = obj.get("description") {
                    item.insert("description".into(), desc.clone());
                }
                item.insert("input_schema".into(), schema.clone());
            }
        }
        if !item.is_empty() {
            result.push(Value::Object(item));
        }
    }
    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

/// `toCommandCodeSessionUuid` (`shared/commandCodeHeaders.js` 48-53):
/// id sesi klien → uuid v4-lookalike deterministik dari sha256; kosong →
/// `randomUUID()` acak di referensi → string kosong di sini (ponytail: executor
/// mengisi uuid acak; translator murni tidak boleh nondeterministik).
pub(crate) fn to_command_code_session_uuid(session_id: Option<&str>) -> String {
    let Some(session_id) = session_id.filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let digest = sha2::Sha256::digest(session_id.as_bytes());
    let h: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let nibble = h.as_bytes()[16] as char;
    let variant = ((nibble.to_digit(16).unwrap_or(0) & 0x3) | 0x8) as u32;
    format!(
        "{}-{}-4{}-{}{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        char::from_digit(variant, 16).unwrap_or('0'),
        &h[17..20],
        &h[20..32],
    )
}

/// `openaiToCommandCodeRequest`. `date`/`environment`/kredensial disuntik agar
/// deterministik (referensi memakai `new Date()`, `process.platform`, dan
/// `credentials` yang tidak ada di `RequestContext`).
pub fn openai_to_commandcode_request(model: &str, body: &Value, stream: bool) -> Value {
    openai_to_commandcode_request_with(
        model,
        body,
        stream,
        None,
        "2026-12-02",
        COMMAND_CODE_WORKING_DIR,
        "win32",
    )
}

/// Versi penuh dengan injeksi deterministik untuk test emas.
pub fn openai_to_commandcode_request_with(
    model: &str,
    body: &Value,
    stream: bool,
    credentials: Option<&Value>,
    date: &str,
    working_dir: &str,
    environment: &str,
) -> Value {
    let (messages, system) = convert_messages(body.get("messages").unwrap_or(&Value::Null));

    let max_tokens = body
        .get("max_tokens")
        .filter(|v| !v.is_null())
        .or_else(|| body.get("max_output_tokens").filter(|v| !v.is_null()))
        .cloned()
        .unwrap_or_else(|| json!(DEFAULT_MAX_TOKENS));
    let temperature = body
        .get("temperature")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(0.3));

    let mut params = json!({
        "model": model,
        "messages": messages,
        "stream": stream, // referensi: stream !== false (default true)
        "max_tokens": max_tokens,
        "temperature": temperature,
    });
    if !system.is_empty() {
        params["system"] = json!(system);
    }
    if let Some(tools) = convert_tools(body.get("tools").unwrap_or(&Value::Null)) {
        params["tools"] = Value::Array(tools);
    }
    if body.get("top_p").map(|v| !v.is_null()).unwrap_or(false) {
        params["top_p"] = body["top_p"].clone();
    }
    let effort = ["/reasoning_effort", "/output_config/effort", "/reasoning/effort"]
        .iter()
        .find_map(|path| body.pointer(path).filter(|e| !e.is_null()))
        .and_then(Value::as_str)
        .filter(|effort| !effort.is_empty());
    if let Some(effort) = effort {
        params["reasoning_effort"] = json!(effort);
    }

    let thread_id = to_command_code_session_uuid(
        credentials
            .and_then(|c| c.get("_clientSessionId"))
            .and_then(Value::as_str),
    );

    json!({
        // Stabil per sesi (dipakai executor sebagai x-session-id).
        "threadId": thread_id,
        "memory": null,
        "taste": null,
        "skills": null,
        "permissionMode": "standard",
        "config": {
            "workingDir": working_dir,
            "date": date,
            "environment": environment,
            "structure": [],
            "isGitRepo": false,
            "currentBranch": "",
            "mainBranch": "",
            "gitStatus": "",
            "recentCommits": [],
        },
        "params": params,
    })
}

// ===== commandcode → openai (frame) =====

/// Satu event NDJSON commandcode → 0..n chunk OpenAI. State antar-frame hidup di
/// `StreamState` (`commandcode_*` + `message_id`/`model`/`usage`).
pub fn commandcode_to_openai_frame(state: &mut StreamState, chunk: &Value) -> Option<Vec<Value>> {
    if chunk.is_null() {
        return None;
    }
    // Chunk OpenAI yang sudah jadi: diteruskan apa adanya.
    if chunk.get("object").and_then(Value::as_str) == Some("chat.completion.chunk") {
        return Some(vec![chunk.clone()]);
    }

    // Baris string dari upstream (toleransi framing "data: {...}").
    let event_value: Value = match chunk {
        Value::String(line) => {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let json_line = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
            if json_line.is_empty() || json_line == "[DONE]" {
                return None;
            }
            match serde_json::from_str(json_line) {
                Ok(event) => event,
                Err(_) => return None,
            }
        }
        other => other.clone(),
    };

    let Some(event) = event_value.as_object() else { return None };
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    if event_type.is_empty() {
        return None;
    }

    ensure_state(state, event.get("model"));
    let mut out: Vec<Value> = Vec::new();

    match event_type {
        "text-delta" => {
            let text = event
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| event.get("delta").and_then(Value::as_str))
                .unwrap_or("");
            if !text.is_empty() {
                let delta = if state.commandcode_chunk_index == 0 {
                    json!({ "role": "assistant", "content": text })
                } else {
                    json!({ "content": text })
                };
                state.commandcode_chunk_index += 1;
                out.push(make_chunk(state, delta, None));
            }
        }
        "reasoning-delta" => {
            let text = event.get("text").and_then(Value::as_str).unwrap_or("");
            if !text.is_empty() {
                // reasoning_content ala deepseek-reasoner.
                let delta = reasoning_delta(text, state.commandcode_chunk_index == 0);
                state.commandcode_chunk_index += 1;
                out.push(make_chunk(state, delta, None));
            }
        }
        "tool-input-start" => {
            let id = event
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| event.get("toolCallId").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| fallback_tool_call_id(0, Some(state.commandcode_tool_index)));
            let idx = match state.commandcode_tool_index_by_id.get(&id) {
                Some(idx) => *idx,
                None => {
                    let idx = state.commandcode_tool_index;
                    state.commandcode_tool_index += 1;
                    state.commandcode_tool_index_by_id.insert(id.clone(), idx);
                    idx
                }
            };
            let role_json = if state.commandcode_chunk_index == 0 { json!("assistant") } else { Value::Null };
            let delta = strip_null_role(json!({
                "role": role_json,
                "tool_calls": [{
                    "index": idx,
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": event.get("toolName").and_then(Value::as_str).unwrap_or(""),
                        "arguments": "",
                    },
                }],
            }));
            state.commandcode_chunk_index += 1;
            out.push(make_chunk(state, delta, None));
        }
        "tool-input-delta" => {
            let id = event
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| event.get("toolCallId").and_then(Value::as_str))
                .unwrap_or("");
            let Some(idx) = state.commandcode_tool_index_by_id.get(id) else {
                return None;
            };
            // Tidak menaikkan chunkIndex — delta argumen menyusul tool-input-start.
            let delta = json!({
                "tool_calls": [{
                    "index": idx,
                    "function": {
                        "arguments": event
                            .get("delta")
                            .and_then(Value::as_str)
                            .or_else(|| event.get("inputTextDelta").and_then(Value::as_str))
                            .unwrap_or(""),
                    },
                }],
            });
            out.push(make_chunk(state, delta, None));
        }
        "tool-call" => {
            // Panggilan final — hanya bila tool-input-* tidak pernah terlihat.
            let id = event.get("toolCallId").and_then(Value::as_str).unwrap_or("");
            if state.commandcode_tool_index_by_id.contains_key(id) {
                return None;
            }
            let idx = state.commandcode_tool_index;
            state.commandcode_tool_index += 1;
            state.commandcode_tool_index_by_id.insert(id.to_string(), idx);
            let args = match event.get("input") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Null) | None => "{}".to_string(),
                Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "{}".into()),
            };
            let role_json = if state.commandcode_chunk_index == 0 { json!("assistant") } else { Value::Null };
            let delta = strip_null_role(json!({
                "role": role_json,
                "tool_calls": [{
                    "index": idx,
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": event.get("toolName").and_then(Value::as_str).unwrap_or(""),
                        "arguments": args,
                    },
                }],
            }));
            state.commandcode_chunk_index += 1;
            out.push(make_chunk(state, delta, None));
        }
        "finish-step" => {
            state.commandcode_finish_reason = Some(to_openai_finish(
                event.get("finishReason").and_then(Value::as_str).unwrap_or(""),
                "commandcode",
            ));
            if let Some(usage) = event.get("usage").filter(|u| !u.is_null()) {
                state.usage = Some(usage.clone());
            }
            // Senyap: tidak mengeluarkan chunk.
        }
        "finish" => {
            let finish_reason = state
                .commandcode_finish_reason
                .clone()
                .unwrap_or_else(|| {
                    to_openai_finish(
                        event.get("finishReason").and_then(Value::as_str).unwrap_or("stop"),
                        "commandcode",
                    )
                });
            let final_chunk = make_chunk(state, json!({}), Some(&finish_reason));
            let total_usage = event
                .get("totalUsage")
                .filter(|v| !v.is_null())
                .or_else(|| state.usage.as_ref());
            if let Some(usage) = total_usage.and_then(|u| to_openai_usage(u, "commandcode")) {
                let mut with_usage = final_chunk;
                with_usage["usage"] = usage;
                out.push(with_usage);
            } else {
                out.push(final_chunk);
            }
        }
        // ponytail: event "error" di referensi melempar Error agar stream
        // downstream ditandai error; Pair::frame tidak punya kanal error, jadi
        // frame dibuang (None). Naikkan ke Result saat Fase 3 wire.
        "error" => return None,
        // start, start-step, reasoning-start/end, text-start/end,
        // provider-metadata, message-metadata: senyap, tanpa konten klien.
        _ => {}
    }

    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Hapus key "role" bila null (padanan spread `{...(chunkIndex ? {role} : {})}`).
fn strip_null_role(mut delta: Value) -> Value {
    if delta.get("role").map(Value::is_null).unwrap_or(false) {
        delta.as_object_mut().expect("delta object").remove("role");
    }
    delta
}

/// `ensureState`: id/created stub deterministik (referensi memakai `Date.now()`;
/// executor mengisi id/created asli saat Fase 3 wire).
fn ensure_state(state: &mut StreamState, model: Option<&Value>) {
    if state.message_id.is_none() {
        state.message_id = Some("chatcmpl-commandcode".to_string());
    }
    if state.model.is_none() {
        state.model = Some(
            model
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "commandcode".to_string()),
        );
    }
}

fn make_chunk(state: &StreamState, delta: Value, finish_reason: Option<&str>) -> Value {
    build_chunk(
        &json!({
            "id": state.message_id.clone().unwrap_or_default(),
            "created": 0,
            "model": state.model.clone().unwrap_or_else(|| "commandcode".into()),
        }),
        delta,
        finish_reason,
    )
}

// ===== pendaftaran pasangan =====

/// Pair openai → commandcode.
pub struct OpenaiToCommandcode;

impl Pair for OpenaiToCommandcode {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        // translateRequest: captureThinking pada body ASLI, translasi, lalu
        // applyThinking("commandcode") menulis params.reasoning_effort.
        let intent = super::openai_claude::capture_thinking(ctx.body);
        // Id percakapan, tanggal, dan platform di sini nilai fixture golden;
        // `chat_core::endpoint` menggantinya dengan yang asli sebelum dikirim.
        let mut body = openai_to_commandcode_request_with(
            ctx.model,
            ctx.body,
            ctx.stream,
            Some(&json!({
                "_clientSessionId": "f89cb8eb-26e6-4c76-af7e-12c1c1fa0c051796195321228"
            })),
            "2026-12-02",
            COMMAND_CODE_WORKING_DIR,
            "win32",
        );
        super::openai_claude::apply_thinking(
            "commandcode",
            ctx.model,
            &mut body,
            ctx.provider,
            intent.as_ref(),
        );
        TranslatedRequest { body, ..Default::default() }
    }
    // ponytail: frame streaming openai→commandcode belum diport (openai request
    // harus direkam ulang sebagai event AI SDK v5). Fase 4.
}

/// Pair commandcode → openai (frame NDJSON event).
pub struct CommandcodeToOpenai;

impl Pair for CommandcodeToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        // Referensi mendaftarkan arah ini tanpa translasi request (null); Pair
        // trait butuh request → passthrough (idiom pasangan request-only).
        TranslatedRequest {
            body: ctx.body.clone(),
            ..Default::default()
        }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        commandcode_to_openai_frame(state, frame)
    }
}

/// Daftarkan kedua arah ke registry.
pub fn register_pairs(translator: &mut super::Translator) {
    translator.register(Format::Openai, Format::Commandcode, Box::new(OpenaiToCommandcode));
    translator.register(Format::Commandcode, Format::Openai, Box::new(CommandcodeToOpenai));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_errors_and_loose_arguments_are_kept() {
        let body = json!({
            "messages": [
                { "role": "assistant", "content": null, "reasoning_content": " ", "tool_calls": [
                    { "id": "a", "function": { "name": "run", "arguments": "bukan json" } },
                    { "id": "b", "name": "count", "input": "3" },
                ] },
                { "role": "tool", "tool_call_id": "b", "content": "gagal", "is_error": true },
                { "role": "tool", "tool_call_id": "z", "content": "?" },
            ],
            "output_config": { "effort": "high" },
        });
        let out = openai_to_commandcode_request("m", &body, true);
        let messages = &out["params"]["messages"];
        assert_eq!(messages[0]["content"][0]["input"], json!({ "raw": "bukan json" }));
        assert_eq!(messages[0]["content"][1]["toolName"], "count");
        assert_eq!(messages[0]["content"][1]["input"], json!({ "value": 3 }));
        assert_eq!(messages[1]["content"][0]["toolName"], "count");
        assert_eq!(messages[1]["content"][0]["output"]["type"], "error-text");
        assert_eq!(messages[2]["content"][0]["toolName"], "unknown");
        assert_eq!(out["params"]["reasoning_effort"], "high");
    }

    #[test]
    fn session_uuid_matches_reference() {
        assert_eq!(
            to_command_code_session_uuid(Some(
                "f89cb8eb-26e6-4c76-af7e-12c1c1fa0c051796195321228"
            )),
            "e9ac0536-9807-49f1-8531-11f4e5f720ba"
        );
        assert_eq!(to_command_code_session_uuid(None), "");
        assert_eq!(to_command_code_session_uuid(Some("")), "");
    }

    #[test]
    fn request_full_body_matches_fixture() {
        let body = serde_json::from_str::<Value>(include_str!(
            "../../tests/golden/cases/request-openai-to-commandcode-full-body.json"
        ))
        .unwrap();
        let input = &body["input"];
        let out = openai_to_commandcode_request_with(
            input["model"].as_str().unwrap(),
            &input["body"],
            input["stream"].as_bool().unwrap(),
            Some(&input["credentials"]),
            "2026-12-02",
            COMMAND_CODE_WORKING_DIR,
            "win32",
        );
        assert_eq!(out, body["expected"]["ok"]);
    }

    #[test]
    fn frame_maps_text_reasoning_tool_finish() {
        let mut state = StreamState::default();
        let text = commandcode_to_openai_frame(&mut state, &json!({"type":"text-delta","text":"halo"})).unwrap();
        assert_eq!(text[0]["choices"][0]["delta"], json!({ "role": "assistant", "content": "halo" }));

        let reasoning = commandcode_to_openai_frame(&mut state, &json!({"type":"reasoning-delta","text":"berpikir"})).unwrap();
        assert_eq!(reasoning[0]["choices"][0]["delta"], json!({ "reasoning_content": "berpikir" }));

        let tool = commandcode_to_openai_frame(&mut state, &json!({"type":"tool-input-start","id":"t1","toolName":"add"})).unwrap();
        assert_eq!(tool[0]["choices"][0]["delta"]["tool_calls"][0]["id"], json!("t1"));

        let arg = commandcode_to_openai_frame(&mut state, &json!({"type":"tool-input-delta","id":"t1","delta":"{\"a\":1}"})).unwrap();
        assert_eq!(arg[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"], json!("{\"a\":1}"));

        commandcode_to_openai_frame(&mut state, &json!({"type":"finish-step","finishReason":"tool-calls"}));
        let finish = commandcode_to_openai_frame(
            &mut state,
            &json!({"type":"finish","totalUsage":{"inputTokens":10,"outputTokens":5}}),
        )
        .unwrap();
        assert_eq!(finish[0]["choices"][0]["finish_reason"], json!("tool_calls"));
        assert_eq!(finish[0]["usage"]["total_tokens"], json!(15));
    }

    #[test]
    fn frame_ignores_noise_and_passthrough_openai() {
        let mut state = StreamState::default();
        assert!(commandcode_to_openai_frame(&mut state, &json!("")).is_none());
        assert!(commandcode_to_openai_frame(&mut state, &json!("[DONE]")).is_none());
        assert!(commandcode_to_openai_frame(&mut state, &json!({"type":"start"})).is_none());
        assert!(commandcode_to_openai_frame(&mut state, &json!({"type":"error","message":"boom"})).is_none());
        let passthrough = commandcode_to_openai_frame(
            &mut state,
            &json!({"object":"chat.completion.chunk","choices":[]}),
        )
        .unwrap();
        assert_eq!(passthrough[0]["object"], json!("chat.completion.chunk"));
    }
}
