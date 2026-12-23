//! Translator Kiro: openai→kiro, claude→kiro (direct), kiro→openai, kiro→claude.
//!
//! `Pair` request (`openai_to_kiro_request`, `claude_to_kiro_request`) membentuk
//! payload `GenerateAssistantResponse`; frame kiro→openai menangani event Kiro
//! mentah (`assistantResponseEvent` dll.) dan kiro→claude menangani chunk
//! OpenAI-shape hasil executor Kiro. Nama tool yang disanitasi dipulihkan lewat
//! `tool_name_map` pada state.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use super::kiro_constants::{
    apply_kiro_thinking_override, build_kiro_additional_model_request_fields_for_model,
    build_thinking_system_prefix, resolve_default_profile_arn, resolve_kiro_model_intent,
    resolve_kiro_thinking_budget, uses_kiro_native_gpt_effort, KiroModelIntent,
};
use super::kiro_conversation::{
    canonicalize_kiro_conversation, kiro_empty_user_content, normalize_kiro_tool_specs,
};
use super::kiro_session::{
    apply_kiro_session_replay, resolve_continuation_id, resolve_session_identity, ReplayInput,
};
use super::shared::{parse_data_uri, text_of};
use super::shared_stream::{
    build_chunk, fallback_tool_call_id, reasoning_delta, to_openai_finish, to_openai_usage,
    usage_cache_fields,
};
use super::{Pair, RequestContext, StreamState, TranslatedRequest};

const DEFAULT_IMAGE_MIME: &str = "image/png";
/// `openai-to-kiro.js:309` — maxTokens di-hardcode (bug referensi, dipertahankan).
const KIRO_MAX_TOKENS: i64 = 32_000;

// ---------------------------------------------------------------------------
// 1. Konversi messages → history + currentMessage
// ---------------------------------------------------------------------------

struct Converted {
    history: Vec<Value>,
    current_message: Value,
}

struct Pending {
    user_content: Vec<String>,
    assistant_content: Vec<String>,
    tool_results: Vec<Value>,
    images: Vec<Value>,
    role: Option<String>,
}

impl Pending {
    fn new() -> Self {
        Self {
            user_content: Vec::new(),
            assistant_content: Vec::new(),
            tool_results: Vec::new(),
            images: Vec::new(),
            role: None,
        }
    }

    fn reset(&mut self) {
        self.user_content.clear();
        self.assistant_content.clear();
        self.tool_results.clear();
        self.images.clear();
    }
}

fn is_system_role(role: &str) -> bool {
    role == "system"
}

/// Tag `<instructions>`: model Claude memperlakukan ini sebagai arahan utama.
fn wrap_instructions(content: &str) -> String {
    format!("<instructions>\n{content}\n</instructions>")
}

fn image_from_media_type(media_type: &str, bytes: &str) -> Value {
    let format = media_type.split('/').nth(1).unwrap_or(media_type);
    json!({ "format": format, "source": { "bytes": bytes } })
}

/// Parse argumen tool call; JSON rusak tidak boleh melempar seluruh request.
fn parse_tool_arguments(arguments: Option<&Value>) -> Value {
    match arguments {
        Some(Value::String(s)) => {
            let parsed = serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}));
            if parsed.is_object() {
                parsed
            } else {
                json!({})
            }
        }
        Some(other) if other.is_object() => other.clone(),
        _ => json!({}),
    }
}

/// Flush pesan yang sedang ditumpuk ke history. Peran berurutan dengan jenis
/// sama digabung di pending (atau di `merge` akhir), history tetap bergantian.
fn flush_pending(pending: &mut Pending, history: &mut Vec<Value>) {
    if pending.role.as_deref() == Some("user") {
        let joined = pending.user_content.join("\n\n").trim().to_string();
        let content = if joined.is_empty() {
            kiro_empty_user_content(!pending.tool_results.is_empty()).to_string()
        } else {
            joined
        };
        let mut user_input = Map::new();
        user_input.insert("content".into(), Value::String(content));
        if !pending.images.is_empty() {
            user_input.insert("images".into(), Value::Array(pending.images.clone()));
        }
        if !pending.tool_results.is_empty() {
            user_input.insert(
                "userInputMessageContext".into(),
                json!({ "toolResults": pending.tool_results.clone() }),
            );
        }
        history.push(json!({ "userInputMessage": Value::Object(user_input) }));
        pending.reset();
    } else if pending.role.as_deref() == Some("assistant") {
        let joined = pending.assistant_content.join("\n\n").trim().to_string();
        let content = if joined.is_empty() { "...".to_string() } else { joined };
        history.push(json!({ "assistantResponseMessage": { "content": content } }));
        pending.assistant_content.clear();
    }
}

/// Ekstrak teks + images + tool_result dari blok konten OpenAI (user turn).
fn extract_openai_user_blocks(
    content: &[Value],
    pending: &mut Pending,
) -> String {
    let mut text_parts: Vec<String> = Vec::new();
    for block in content {
        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if block_type == "text" || block.get("text").is_some_and(|t| !t.as_str().unwrap_or("").is_empty() || t.is_string()) {
            let text = text_of(block.get("text").unwrap_or(&Value::Null));
            text_parts.push(text);
        } else if block_type == "image_url" {
            let url = block
                .get("image_url")
                .and_then(|iu| iu.get("url"))
                .and_then(|u| u.as_str())
                .unwrap_or("");
            match parse_data_uri(url) {
                Some((mime, base64)) => {
                    pending.images.push(image_from_media_type(&mime, &base64));
                }
                None if url.starts_with("http://") || url.starts_with("https://") => {
                    // Kiro hanya menerima base64 — fallback ke teks URL.
                    text_parts.push(format!("[Image: {url}]"));
                }
                None => {}
            }
        } else if block_type == "image" {
            // Bentuk Claude: source.type = "base64".
            let source = block.get("source");
            if source.and_then(|s| s.get("type")).and_then(|t| t.as_str()) == Some("base64") {
                let data = source
                    .and_then(|s| s.get("data"))
                    .and_then(|d| d.as_str())
                    .unwrap_or("");
                if !data.is_empty() {
                    let media_type = source
                        .and_then(|s| s.get("media_type"))
                        .and_then(|m| m.as_str())
                        .unwrap_or(DEFAULT_IMAGE_MIME);
                    pending.images.push(image_from_media_type(media_type, data));
                }
            }
        }
    }
    // Blok tool_result (bentuk Claude yang dibawa lewat openai pivot).
    for block in content {
        if block.get("type").and_then(|t| t.as_str()) != Some("tool_result") {
            continue;
        }
        let text = match block.get("content") {
            Some(Value::Array(parts)) => parts
                .iter()
                .map(|c| c.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let status = if block.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false) {
            "error"
        } else {
            "success"
        };
        pending.tool_results.push(json!({
            "toolUseId": block.get("tool_use_id").cloned().unwrap_or(Value::Null),
            "status": status,
            "content": [{ "text": text }],
        }));
    }
    text_parts.join("\n")
}

/// Konversi pesan OpenAI → history + currentMessage Kiro.
/// Aturan: system/tool/user → peran user; peran berurutan digabung.
fn convert_openai_messages(messages: &[Value], model_id: &str) -> Converted {
    let mut history: Vec<Value> = Vec::new();
    let mut current_message = Value::Null;
    let mut pending = Pending::new();
    let mut current_role: Option<String> = None;

    for msg in messages {
        let raw_role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let was_system = is_system_role(raw_role);
        let role = match raw_role {
            "system" | "tool" => "user",
            other => other,
        };

        if current_role.is_some() && current_role.as_deref() != Some(role) {
            flush_pending(&mut pending, &mut history);
        }
        current_role = Some(role.to_string());
        pending.role = current_role.clone();

        if role == "user" {
            let content = match msg.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(blocks)) => extract_openai_user_blocks(blocks, &mut pending),
                _ => String::new(),
            };

            // Pesan role "tool" (normalisasi OpenAI) jadi toolResults.
            if raw_role == "tool" {
                let tool_content = match msg.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                };
                let is_error = msg
                    .get("is_error")
                    .and_then(|e| e.as_bool())
                    .unwrap_or(false)
                    || msg.get("status").and_then(|s| s.as_str()) == Some("error");
                pending.tool_results.push(json!({
                    "toolUseId": msg.get("tool_call_id").cloned().unwrap_or(Value::Null),
                    "status": if is_error { "error" } else { "success" },
                    "content": [{ "text": tool_content }],
                }));
            } else if !content.is_empty() {
                pending.user_content.push(if was_system { wrap_instructions(&content) } else { content });
            }
        } else if role == "assistant" {
            let mut text_content = String::new();
            let mut tool_uses: Vec<Value> = Vec::new();
            match msg.get("content") {
                Some(Value::Array(blocks)) => {
                    let mut texts: Vec<String> = Vec::new();
                    for block in blocks {
                        if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                            texts.push(text_of(block.get("text").unwrap_or(&Value::Null)));
                        } else if block.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                            tool_uses.push(block.clone());
                        }
                    }
                    text_content = texts.join("\n").trim().to_string();
                }
                Some(Value::String(s)) => text_content = s.trim().to_string(),
                _ => {}
            }

            if let Some(calls) = msg.get("tool_calls").and_then(|t| t.as_array()) {
                if !calls.is_empty() {
                    tool_uses = calls.to_vec();
                }
            }

            if !text_content.is_empty() {
                pending.assistant_content.push(text_content);
            }

            if !tool_uses.is_empty() {
                flush_pending(&mut pending, &mut history);
                if let Some(last) = history.last_mut() {
                    if last.get("assistantResponseMessage").is_some() {
                        let uses: Vec<Value> = tool_uses
                            .iter()
                            .map(|tc| {
                                if tc.get("function").is_some() {
                                    json!({
                                        "toolUseId": tc.get("id").cloned().unwrap_or(Value::Null),
                                        "name": tc.get("function").and_then(|f| f.get("name")).cloned().unwrap_or(Value::Null),
                                        "input": parse_tool_arguments(tc.get("function").and_then(|f| f.get("arguments"))),
                                    })
                                } else {
                                    json!({
                                        "toolUseId": tc.get("id").cloned().unwrap_or(Value::Null),
                                        "name": tc.get("name").cloned().unwrap_or(Value::Null),
                                        "input": tc.get("input").cloned().unwrap_or_else(|| json!({})),
                                    })
                                }
                            })
                            .collect();
                        if let Some(asst) =
                            last.get_mut("assistantResponseMessage").and_then(|a| a.as_object_mut())
                        {
                            asst.insert("toolUses".into(), Value::Array(uses));
                        }
                    }
                }
                current_role = None;
                pending.role = None;
            }
        }
    }

    if current_role.is_some() {
        flush_pending(&mut pending, &mut history);
    }
    finish_conversion(history, pending, current_message, model_id)
}

/// Ekstrak blok konten Claude untuk user turn (text/image/tool_result).
fn extract_claude_user_blocks(content: &[Value], pending: &mut Pending) {
    for block in content {
        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if block_type == "text" {
            pending.user_content.push(text_of(block.get("text").unwrap_or(&Value::Null)));
        } else if block_type == "image" {
            let source = block.get("source");
            if source.and_then(|s| s.get("type")).and_then(|t| t.as_str()) == Some("base64") {
                let media_type = source
                    .and_then(|s| s.get("media_type"))
                    .and_then(|m| m.as_str())
                    .unwrap_or(DEFAULT_IMAGE_MIME);
                let data = source
                    .and_then(|s| s.get("data"))
                    .and_then(|d| d.as_str())
                    .unwrap_or("");
                pending.images.push(image_from_media_type(media_type, data));
            }
        } else if block_type == "tool_result" {
            let result_content = match block.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(parts)) => {
                    // Gambar hasil tool (screenshot) dibawa sebagai user images;
                    // tool result Kiro hanya teks.
                    let mut has_image = false;
                    for c in parts {
                        if c.get("type").and_then(|t| t.as_str()) == Some("image")
                            && c.get("source").and_then(|s| s.get("type")).and_then(|t| t.as_str()) == Some("base64")
                        {
                            has_image = true;
                            let image_type = c
                                .get("source")
                                .and_then(|s| s.get("media_type"))
                                .and_then(|m| m.as_str())
                                .unwrap_or(DEFAULT_IMAGE_MIME);
                            let data = c
                                .get("source")
                                .and_then(|s| s.get("data"))
                                .and_then(|d| d.as_str())
                                .unwrap_or("");
                            pending.images.push(image_from_media_type(image_type, data));
                        }
                    }
                    let texts: Vec<&str> = parts
                        .iter()
                        .filter(|c| c.get("type").and_then(|t| t.as_str()) == Some("text"))
                        .filter_map(|c| c.get("text").and_then(|t| t.as_str()))
                        .collect();
                    if !texts.is_empty() {
                        texts.join("\n")
                    } else if has_image {
                        "(image attached)".to_string()
                    } else {
                        text_of(block.get("content").unwrap_or(&Value::Null))
                    }
                }
                Some(other) if !other.is_null() => text_of(other),
                _ => String::new(),
            };
            let status = if block.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false) {
                "error"
            } else {
                "success"
            };
            pending.tool_results.push(json!({
                "toolUseId": block.get("tool_use_id").cloned().unwrap_or(Value::Null),
                "status": status,
                "content": [{ "text": result_content }],
            }));
        }
    }
}

/// Konversi pesan Claude → history + currentMessage Kiro (rute direct).
fn convert_claude_messages(messages: &[Value], model_id: &str) -> Converted {
    let mut history: Vec<Value> = Vec::new();
    let mut current_message = Value::Null;
    let mut pending = Pending::new();
    let mut current_role: Option<String> = None;

    for msg in messages {
        let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("");
        if current_role.is_some() && current_role.as_deref() != Some(role) {
            flush_pending(&mut pending, &mut history);
        }
        current_role = Some(role.to_string());
        pending.role = current_role.clone();

        if role == "user" {
            match msg.get("content") {
                Some(Value::String(s)) => pending.user_content.push(s.clone()),
                Some(Value::Array(blocks)) => extract_claude_user_blocks(blocks, &mut pending),
                _ => {}
            }
        } else if role == "assistant" {
            let mut text_content = String::new();
            let mut tool_uses: Vec<Value> = Vec::new();
            match msg.get("content") {
                Some(Value::String(s)) => text_content = s.clone(),
                Some(Value::Array(blocks)) => {
                    for block in blocks {
                        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if block_type == "text" {
                            text_content.push_str(text_of(block.get("text").unwrap_or(&Value::Null)).as_str());
                        } else if block_type == "tool_use" {
                            tool_uses.push(json!({
                                "toolUseId": block.get("id").cloned().unwrap_or(Value::Null),
                                "name": block.get("name").cloned().unwrap_or(Value::Null),
                                "input": block.get("input").cloned().unwrap_or_else(|| json!({})),
                            }));
                        }
                    }
                }
                _ => {}
            }
            if !text_content.is_empty() {
                pending.assistant_content.push(text_content);
            }
            if !tool_uses.is_empty() {
                flush_pending(&mut pending, &mut history);
                if let Some(last) = history.last_mut() {
                    if last.get("assistantResponseMessage").is_some() {
                        if let Some(asst) =
                            last.get_mut("assistantResponseMessage").and_then(|a| a.as_object_mut())
                        {
                            asst.insert("toolUses".into(), Value::Array(tool_uses.clone()));
                        }
                    }
                }
                current_role = None;
                pending.role = None;
            }
        }
    }

    if current_role.is_some() {
        flush_pending(&mut pending, &mut history);
    }
    finish_conversion(history, pending, current_message, model_id)
}

/// Tahap akhir konversi yang sama untuk kedua jalur: pop currentMessage,
/// bersihkan context kosong, isi modelId, gabung user berurutan.
fn finish_conversion(
    mut history: Vec<Value>,
    pending: Pending,
    mut current_message: Value,
    model_id: &str,
) -> Converted {
    // Pop userInputMessage terakhir sebagai currentMessage (lewati assistant
    // di ekor).
    for index in (0..history.len()).rev() {
        if history[index].get("userInputMessage").is_some() {
            current_message = history.remove(index);
            break;
        }
    }

    for item in &mut history {
        if let Some(user) = item.get_mut("userInputMessage").and_then(|u| u.as_object_mut()) {
            let empty_ctx = user
                .get("userInputMessageContext")
                .and_then(|c| c.as_object())
                .is_some_and(|c| c.is_empty());
            if empty_ctx {
                user.remove("userInputMessageContext");
            }
            let missing = user
                .get("modelId")
                .and_then(|m| m.as_str())
                .is_none_or(|m| m.is_empty());
            if missing {
                user.insert("modelId".into(), Value::String(model_id.to_string()));
            }
        }
    }

    // Gabung user berurutan (Kiro mewajibkan bergantian user/assistant); context
    // digabung agar toolResults/images tidak hilang.
    let mut merged: Vec<Value> = Vec::new();
    for current in history {
        let is_user = current.get("userInputMessage").is_some();
        let prev_is_user = merged
            .last()
            .is_some_and(|p| p.get("userInputMessage").is_some());
        if is_user && prev_is_user {
            let current_ctx = current
                .get("userInputMessage")
                .and_then(|u| u.get("userInputMessageContext"))
                .cloned();
            if let Some(prev) = merged.last_mut() {
                if let (Some(prev_user), Some(current_user)) = (
                    prev.get_mut("userInputMessage").and_then(|u| u.as_object_mut()),
                    current.get("userInputMessage").and_then(|u| u.as_object()),
                ) {
                    let content = current_user
                        .get("content")
                        .and_then(|c| c.as_str())
                        .unwrap_or("")
                        .to_string();
                    let prev_content =
                        prev_user.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
                    prev_user.insert(
                        "content".into(),
                        Value::String(format!("{prev_content}\n\n{content}")),
                    );
                    if let Some(ctx) = current_ctx.and_then(|c| c.as_object().cloned()) {
                        let prev_ctx = prev_user
                            .entry("userInputMessageContext".to_string())
                            .or_insert_with(|| json!({}));
                        if let Some(prev_map) = prev_ctx.as_object_mut() {
                            for key in ["toolResults", "tools"] {
                                if let Some(Value::Array(items)) = ctx.get(key) {
                                    if !items.is_empty() {
                                        let list = prev_map
                                            .entry(key.to_string())
                                            .or_insert_with(|| json!([]));
                                        list.as_array_mut()
                                            .expect("array")
                                            .extend(items.iter().cloned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } else {
            merged.push(current);
        }
    }

    // CurrentMessage null (input hanya assistant) → minimal supaya tools/content
    // tetap bisa disisipkan.
    if current_message.is_null() {
        current_message = json!({ "userInputMessage": { "content": "", "modelId": model_id } });
    }

    Converted { history: merged, current_message }
}

// ---------------------------------------------------------------------------
// 2. Payload builder bersama (openai & claude → kiro)
// ---------------------------------------------------------------------------

fn profile_arn(credentials: &Value) -> Option<String> {
    let specific = credentials.get("providerSpecificData");
    let auth_method = specific
        .and_then(|s| s.get("authMethod"))
        .and_then(|a| a.as_str())
        .unwrap_or("");
    let account_bound = auth_method == "api_key"
        || auth_method == "idc"
        || auth_method == "external_idp";
    let resolved = specific
        .and_then(|s| s.get("profileArn"))
        .and_then(|p| p.as_str())
        .unwrap_or("");
    if account_bound {
        // api_key/idc/external_idp: ARN default milik akun lain → 403.
        return Some(resolved.to_string());
    }
    Some(
        if resolved.is_empty() {
            resolve_default_profile_arn(auth_method).to_string()
        } else {
            resolved.to_string()
        },
    )
}

/// Baca `rawHeaders` (object JSON dengan key apa pun kapitalisasinya).
fn header_lookup(headers: Option<&Value>, name: &str) -> Option<String> {
    let map = headers?.as_object()?;
    map.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| value.as_str())
        .map(str::to_string)
}

/// Bangun payload Kiro lengkap dari hasil konversi messages.
/// `system_extra` = instruksi system format sumber (Claude `system`), yang di
/// jalur openai sudah dibungkus `<instructions>` per pesan.
/// `headers` = credential `rawHeaders` (JSON object), `None` bila tidak ada.
/// Return `Some(TranslatedRequest)` bila percakapan valid; `None` = gagal lokal.
fn build_kiro_payload(
    model: &str,
    body: &Value,
    credentials: &Value,
    converted: Converted,
    system_extra: Option<String>,
) -> Option<TranslatedRequest> {
    let intent: KiroModelIntent = resolve_kiro_model_intent(model);
    let upstream_model = intent.upstream.clone();

    let thinking_body = apply_kiro_thinking_override(body, intent.thinking_override.as_ref());
    let thinking_budget = resolve_kiro_thinking_budget(
        &thinking_body,
        credentials.get("rawHeaders"),
        &intent.model,
    );
    let additional_model_request_fields =
        build_kiro_additional_model_request_fields_for_model(&thinking_body, &upstream_model);
    let uses_native_gpt_effort = uses_kiro_native_gpt_effort(&thinking_body, &upstream_model);

    let tools = body.get("tools").cloned().unwrap_or_else(|| json!([]));
    let (tool_specs, name_map) = normalize_kiro_tool_specs(&tools);

    // The system prompt travels inside the first user turn (contentPrefix):
    // CodeWhisperer menolak `systemPrompt` top-level dengan 400.
    let mut system_prompt_parts: Vec<String> = Vec::new();
    if thinking_budget.is_some() && !uses_native_gpt_effort {
        system_prompt_parts.push(build_thinking_system_prefix(thinking_budget.unwrap_or(16_000)));
    }
    if intent.agentic {
        system_prompt_parts.push(agentic_system_prompt());
    }
    if let Some(extra) = system_extra {
        if !extra.is_empty() {
            system_prompt_parts.push(extra);
        }
    }
    let system_prompt = system_prompt_parts
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let timestamp = super::kiro_session::now_iso();
    let current_time_context = format!("[Context: Current time is {timestamp}]");
    let content_prefix = [system_prompt.as_str(), current_time_context.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .join("\n\n");

    let session_identity = resolve_session_identity(
        credentials.get("rawHeaders"),
        body,
        credentials
            .get("connectionId")
            .and_then(|c| c.as_str())
            .unwrap_or(""),
    );
    let conversation_id = session_identity.session_id.clone();
    let _continuation_id = resolve_continuation_id(session_identity.ephemeral);

    let replay = apply_kiro_session_replay(ReplayInput {
        conversation_id: &conversation_id,
        connection_id: credentials
            .get("connectionId")
            .and_then(|c| c.as_str())
            .unwrap_or(""),
        model_id: &upstream_model,
        system_prompt: &system_prompt,
        content_prefix: &content_prefix,
        current_content_prefix: &current_time_context,
        history: &converted.history,
        current_message: &converted.current_message,
        persist: !session_identity.ephemeral,
    });

    let canonical = canonicalize_kiro_conversation(
        &replay.history,
        &replay.current_message,
        &upstream_model,
        &tool_specs,
        &name_map,
    );
    // Kanonisasi sudah menjalankan perbaikan kedua; bila masih invalid, gagal
    // lokal (400 tanpa upstream call) — Kiro menjawab 400 REQUEST_BODY_INVALID.
    if !canonical.valid {
        return None;
    }
    let replay_current = canonical
        .current_message
        .get("userInputMessage")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let mut user_input = Map::new();
    user_input.insert(
        "content".into(),
        Value::String(
            replay_current
                .get("content")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_string(),
        ),
    );
    user_input.insert("modelId".into(), Value::String(upstream_model.clone()));
    user_input.insert("origin".into(), Value::String("AI_EDITOR".into()));
    if let Some(images) = replay_current.get("images").filter(|i| i.as_array().is_some_and(|a| !a.is_empty())) {
        user_input.insert("images".into(), images.clone());
    }
    if let Some(ctx) = replay_current.get("userInputMessageContext").filter(|c| c.is_object()) {
        user_input.insert("userInputMessageContext".into(), ctx.clone());
    }

    let mut conversation_state = Map::new();
    conversation_state.insert("chatTriggerType".into(), Value::String("MANUAL".into()));
    conversation_state.insert("conversationId".into(), Value::String(conversation_id));
    conversation_state.insert(
        "currentMessage".into(),
        json!({ "userInputMessage": Value::Object(user_input) }),
    );
    conversation_state.insert("history".into(), Value::Array(canonical.history));

    let mut payload = Map::new();
    payload.insert("conversationState".into(), Value::Object(conversation_state));
    if let Some(arn) = profile_arn(credentials) {
        if !arn.is_empty() {
            payload.insert("profileArn".into(), Value::String(arn));
        }
    }
    if let Some(fields) = additional_model_request_fields {
        payload.insert("additionalModelRequestFields".into(), fields);
    }

    let temperature = body.get("temperature").cloned().unwrap_or(Value::Null);
    let top_p = body.get("top_p").cloned().unwrap_or(Value::Null);
    if KIRO_MAX_TOKENS != 0 || !temperature.is_null() || !top_p.is_null() {
        let mut config = Map::new();
        config.insert("maxTokens".into(), json!(KIRO_MAX_TOKENS));
        if !temperature.is_null() {
            config.insert("temperature".into(), temperature);
        }
        if !top_p.is_null() {
            config.insert("topP".into(), top_p);
        }
        payload.insert("inferenceConfig".into(), Value::Object(config));
    }

    // ponytail: hint `_kiroUpstreamModel` (non-enumerable di referensi) tidak
    // bisa dikirim via TranslatedRequest (field sudah terkunci) — executor
    // membaca modelId pertama conversationState untuk routing upstream.

    // Nama tool Kiro sudah disanitasi; simpan peta balik supaya tool call
    // mengalir kembali dengan nama milik klien.
    let mut tool_name_map: HashMap<String, String> = HashMap::new();
    for (original, sanitized) in &name_map {
        if original != sanitized {
            tool_name_map.insert(sanitized.clone(), original.clone());
        }
    }
    Some(TranslatedRequest { body: Value::Object(payload), tool_name_map })
}

fn agentic_system_prompt() -> String {
    // Disalin persis dari KIRO_AGENTIC_SYSTEM_PROMPT (potongan di atas).
    concat!(
        "# CRITICAL: CHUNKED WRITE PROTOCOL (MANDATORY)\n",
        "\n",
        "You MUST follow these rules for ALL file operations. Violation causes server timeouts and task failure.\n",
        "\n",
        "## ABSOLUTE LIMITS\n",
        "- **MAXIMUM 350 LINES** per single write/edit operation - NO EXCEPTIONS\n",
        "- **RECOMMENDED 300 LINES** or less for optimal performance\n",
        "- **NEVER** write entire files in one operation if >300 lines\n",
        "\n",
        "## MANDATORY CHUNKED WRITE STRATEGY\n",
        "\n",
        "### For NEW FILES (>300 lines total):\n",
        "1. FIRST: Write initial chunk (first 250-300 lines) using write_to_file/fsWrite\n",
        "2. THEN: Append remaining content in 250-300 line chunks using file append operations\n",
        "3. REPEAT: Continue appending until complete\n",
        "\n",
        "### For EDITING EXISTING FILES:\n",
        "1. Use surgical edits (apply_diff/targeted edits) - change ONLY what's needed\n",
        "2. NEVER rewrite entire files - use incremental modifications\n",
        "3. Split large refactors into multiple small, focused edits\n",
        "\n",
        "### For LARGE CODE GENERATION:\n",
        "1. Generate in logical sections (imports, types, functions separately)\n",
        "2. Write each section as a separate operation\n",
        "3. Use append operations for subsequent sections\n",
        "\n",
        "## EXAMPLES OF CORRECT BEHAVIOR\n",
        "\n",
        "CORRECT: Writing a 600-line file\n",
        "- Operation 1: Write lines 1-300 (initial file creation)\n",
        "- Operation 2: Append lines 301-600\n",
        "\n",
        "CORRECT: Editing multiple functions\n",
        "- Operation 1: Edit function A\n",
        "- Operation 2: Edit function B\n",
        "\n",
        "WRONG: Writing 500 lines in single operation -> TIMEOUT\n",
        "WRONG: Rewriting entire file to change 5 lines -> TIMEOUT\n",
        "WRONG: Generating massive code blocks without chunking -> TIMEOUT\n",
        "\n",
        "## WHY THIS MATTERS\n",
        "- Server has 2-3 minute timeout for operations\n",
        "- Large writes exceed timeout and FAIL completely\n",
        "- Chunked writes are FASTER and more RELIABLE\n",
        "- Failed writes waste time and require retry\n",
        "\n",
        "REMEMBER: When in doubt, write LESS per operation. Multiple small operations > one large operation."
    )
    .to_string()
}

// ---------------------------------------------------------------------------
// 3. Kiro → OpenAI (event mentah Kiro)
// ---------------------------------------------------------------------------

/// Parse event SSE Kiro: `event:xxx` / `data:xxx` → (eventType, data JSON).
/// Data non-JSON diperlakukan sebagai `{ "text": payload }`.
fn parse_kiro_sse(chunk: &Value) -> Option<(String, Value)> {
    let raw = chunk.as_str()?;
    let mut event_type = String::new();
    let mut event_data = String::new();
    for line in raw.split('\n') {
        if let Some(rest) = line.strip_prefix("event:") {
            event_type = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix(":event-type:") {
            event_type = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("data:") {
            event_data = rest.trim().to_string();
        } else if line.starts_with(":content-type:") {
            // lewati header content-type
        } else if !line.trim().is_empty() && !line.starts_with(':') {
            event_data = line.trim().to_string();
        }
    }
    if event_data.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(&event_data) {
        Ok(mut data) => {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("_eventType".into(), Value::String(event_type.clone()));
            }
            Some((event_type, data))
        }
        Err(_) => Some((event_type.clone(), json!({ "text": event_data, "_eventType": event_type }))),
    }
}

/// Pulihkan nama tool dari peta balik di state.
fn restore_tool_name(state: &StreamState, name: &str) -> String {
    state
        .tool_name_map
        .get(name)
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

/// Satu event Kiro → chunk OpenAI. Referensi menyimpan `responseId`, `created`,
/// `chunkIndex`, `hadToolUse`, dan `usage` di state streaming.
pub fn kiro_to_openai_frame(state: &mut StreamState, chunk: &Value) -> Option<Value> {
    if chunk.is_null() {
        return None;
    }

    // Chunk sudah OpenAI (transform executor): kembalikan dengan nama tool
    // milik klien dipulihkan.
    if chunk.get("object").and_then(|o| o.as_str()) == Some("chat.completion.chunk")
        && chunk.get("choices").is_some_and(|c| c.is_array())
    {
        if state.tool_name_map.is_empty() {
            return Some(chunk.clone());
        }
        let mut out = chunk.clone();
        if let Some(choices) = out.get_mut("choices").and_then(|c| c.as_array_mut()) {
            for choice in choices {
                let calls = choice
                    .get("delta")
                    .and_then(|d| d.get("tool_calls"))
                    .and_then(|t| t.as_array())
                    .cloned();
                if let Some(calls) = calls {
                    let restored: Vec<Value> = calls
                        .iter()
                        .map(|tc| {
                            let name = tc
                                .get("function")
                                .and_then(|f| f.get("name"))
                                .and_then(|n| n.as_str())
                                .unwrap_or("");
                            if name.is_empty() {
                                return tc.clone();
                            }
                            let mut tc = tc.clone();
                            let mut function = tc.get("function").cloned().unwrap_or_else(|| json!({}));
                            function["name"] = Value::String(restore_tool_name(state, name));
                            tc["function"] = function;
                            tc
                        })
                        .collect();
                    choice["delta"]["tool_calls"] = Value::Array(restored);
                }
            }
        }
        return Some(out);
    }

    let (event_type, mut data) = if chunk.is_string() {
        parse_kiro_sse(chunk)?
    } else {
        let event = chunk
            .get("_eventType")
            .or_else(|| chunk.get("event"))
            .and_then(|e| e.as_str())
            .unwrap_or("")
            .to_string();
        (event, chunk.clone())
    };

    if state.message_id.is_none() {
        // Id stream Kiro: timestamp pemanggil tidak tersedia di trait; gunakan
        // counter state (deterministik per stream).
        state.message_id = Some(format!("chatcmpl-kiro-{}", state.tool_call_index));
        // ponytail: `created` = epoch diisi executor; referensi memakai
        // Date.now() per stream. 0 = nilai netral yang aman diserialisasi.
        state.gemini_tool_call_count = 0;
    }
    // ponytail: created = epoch harus diisi executor (sama seperti openai_gemini).
    let created = 0i64;
    let meta = json!({
        "id": state.message_id.clone().unwrap_or_default(),
        "created": created,
        "model": state.model.clone().unwrap_or_else(|| "kiro".into()),
    });

    let event_from_data = data
        .get("_eventType")
        .and_then(|e| e.as_str())
        .unwrap_or("")
        .to_string();
    let event_type = if event_from_data.is_empty() { event_type.clone() } else { event_from_data };

    if event_type == "assistantResponseEvent" || data.get("assistantResponseEvent").is_some() {
        let content = data
            .get("assistantResponseEvent")
            .and_then(|e| e.get("content"))
            .or_else(|| data.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or("");
        if content.is_empty() {
            return None;
        }
        // tool_call_index dipakai ulang sebagai penghitung chunk per stream.
        let with_role = state.tool_call_index == 0;
        let mut delta = Map::new();
        if with_role {
            delta.insert("role".into(), Value::String("assistant".into()));
        }
        delta.insert("content".into(), Value::String(content.to_string()));
        state.tool_call_index += 1;
        return Some(build_chunk(&meta, Value::Object(delta), None));
    }

    // Reasoning/thinking: event reasoningContentEvent muncul saat request
    // menyalakan thinking via tag system `<thinking_mode>enabled</thinking_mode>`.
    if event_type == "reasoningContentEvent" || data.get("reasoningContentEvent").is_some() {
        let reasoning = data.get("reasoningContentEvent").unwrap_or(&data);
        let content = if reasoning.is_string() {
            text_of(reasoning)
        } else {
            reasoning
                .get("text")
                .or_else(|| reasoning.get("content"))
                .or_else(|| data.get("content"))
                .map(text_of)
                .unwrap_or_default()
        };
        if content.is_empty() {
            return None;
        }
        let with_role = state.tool_call_index == 0;
        state.tool_call_index += 1;
        return Some(build_chunk(&meta, reasoning_delta(&content, with_role), None));
    }

    if event_type == "toolUseEvent" || data.get("toolUseEvent").is_some() {
        state.gemini_tool_call_count += 1; // penanda had-tool-use per stream
        let tool_use = data.get("toolUseEvent").unwrap_or(&data);
        let tool_call_id = tool_use
            .get("toolUseId")
            .and_then(|t| t.as_str())
            .unwrap_or("");
        let tool_call_id = if tool_call_id.is_empty() {
            fallback_tool_call_id(created as u64, None)
        } else {
            tool_call_id.to_string()
        };
        let raw_name = tool_use.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let tool_name = restore_tool_name(state, raw_name);
        let tool_input = tool_use.get("input").cloned().unwrap_or_else(|| json!({}));
        let with_role = state.tool_call_index == 0;
        let mut delta = Map::new();
        if with_role {
            delta.insert("role".into(), Value::String("assistant".into()));
        }
        delta.insert(
            "tool_calls".into(),
            json!([{
                "index": 0,
                "id": tool_call_id,
                "type": "function",
                "function": { "name": tool_name, "arguments": text_of(&tool_input) },
            }]),
        );
        state.tool_call_index += 1;
        return Some(build_chunk(&meta, Value::Object(delta), None));
    }

    if event_type == "messageStopEvent" || event_type == "done" || data.get("messageStopEvent").is_some() {
        // tool_calls saat tool dipakai turn ini, selain itu stop (Kiro tidak
        // punya reason eksplisit).
        let finish = to_openai_finish(
            if state.gemini_tool_call_count > 0 { "tool_use" } else { "stop" },
            "kiro",
        );
        let mut chunk_out = build_chunk(&meta, json!({}), Some(&finish));
        if let Some(usage) = &state.usage {
            chunk_out["usage"] = usage.clone();
        }
        return Some(chunk_out);
    }

    if event_type == "usageEvent" || data.get("usageEvent").is_some() {
        let usage_raw = data.get("usageEvent").unwrap_or(&data);
        if let Some(usage) = to_openai_usage(usage_raw, "kiro") {
            state.usage = Some(usage);
        }
        return None;
    }

    // Jenis event tak dikenal — lewati.
    None
}

// ---------------------------------------------------------------------------
// 4. Kiro → Claude (chunk OpenAI-shape hasil executor Kiro)
// ---------------------------------------------------------------------------

fn stop_thinking_block(state: &mut KiroClaudeState, results: &mut Vec<Value>) {
    if !state.thinking_block_started {
        return;
    }
    results.push(json!({
        "type": "content_block_stop",
        "index": state.thinking_block_index,
    }));
    state.thinking_block_started = false;
}

fn stop_text_block(state: &mut KiroClaudeState, results: &mut Vec<Value>) {
    if !state.text_block_started || state.text_block_closed {
        return;
    }
    state.text_block_closed = true;
    results.push(json!({
        "type": "content_block_stop",
        "index": state.text_block_index,
    }));
    state.text_block_started = false;
}

fn convert_finish_reason(reason: &str) -> String {
    match reason {
        "stop" => "end_turn".into(),
        "length" => "max_tokens".into(),
        "tool_calls" => "tool_use".into(),
        _ => "end_turn".into(),
    }
}

/// State tambahan untuk kiro→claude (di luar `StreamState` engine). Disimpan
/// sebagai JSON opaque supaya signature trait tidak berubah.
#[derive(Debug, Default)]
pub struct KiroClaudeState {
    pub usage: Option<Value>,
    pub message_start_sent: bool,
    pub message_id: String,
    pub model: String,
    pub next_block_index: usize,
    pub thinking_block_started: bool,
    pub thinking_block_index: usize,
    pub text_block_started: bool,
    pub text_block_closed: bool,
    pub text_block_index: usize,
    pub tool_calls: Vec<(usize, String, String, usize)>, // (idx, id, name, blockIndex)
    pub tool_arg_buffers: Vec<(usize, String)>,
    pub finish_reason: Option<String>,
    pub tool_name_map: HashMap<String, String>,
}

impl KiroClaudeState {
    pub fn new(tool_name_map: HashMap<String, String>) -> Self {
        Self {
            usage: None,
            message_start_sent: false,
            message_id: String::new(),
            model: String::new(),
            next_block_index: 0,
            thinking_block_started: false,
            thinking_block_index: 0,
            text_block_started: false,
            text_block_closed: false,
            text_block_index: 0,
            tool_calls: Vec::new(),
            tool_arg_buffers: Vec::new(),
            finish_reason: None,
            tool_name_map,
        }
    }
}

fn restore_tool_name_map(state: &KiroClaudeState, name: &str) -> String {
    state.tool_name_map.get(name).cloned().unwrap_or_else(|| name.to_string())
}

/// Satu chunk OpenAI (dari executor Kiro) → events Claude.
pub fn kiro_to_claude_frame(state: &mut KiroClaudeState, chunk: &Value) -> Option<Vec<Value>> {
    let data = if chunk.is_string() {
        let trimmed = chunk.as_str()?.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return None;
        }
        let payload = trimmed.strip_prefix("data:").unwrap_or(trimmed).trim();
        serde_json::from_str::<Value>(payload).ok()?
    } else {
        chunk.clone()
    };

    let choice = data.get("choices")?.get(0)?.clone();
    let delta = choice.get("delta").cloned().unwrap_or_else(|| json!({}));
    let mut results: Vec<Value> = Vec::new();

    // Track usage bila chunk membawanya.
    if let Some(usage) = data.get("usage").filter(|u| u.is_object()) {
        let prompt_tokens = usage.get("prompt_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
        let output_tokens = usage.get("completion_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
        let mut usage_value = json!({ "input_tokens": prompt_tokens, "output_tokens": output_tokens });
        // Klien Claude membaca cache_read/cache_creation untuk harga turn dan
        // ukuran prompt cache. Kedua ejaan diterima karena executor Kiro
        // mengirim bentuk Chat dan passthrough memakai bentuk details bersarang.
        let (cache_read, cache_creation) = usage_cache_fields(usage);
        if let Some(value) = cache_read.filter(|v| v.fract() == 0.0) {
            usage_value["cache_read_input_tokens"] = json!(value as i64);
        }
        if let Some(value) = cache_creation.filter(|v| v.fract() == 0.0) {
            usage_value["cache_creation_input_tokens"] = json!(value as i64);
        }
        state.usage = Some(usage_value);
    }

    // Chunk pertama → message_start.
    if !state.message_start_sent {
        state.message_start_sent = true;
        let id = data
            .get("id")
            .and_then(|i| i.as_str())
            .map(|s| s.replace("chatcmpl-", ""))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("msg_kiro_{}", state.next_block_index));
        state.message_id = id;
        state.model = data
            .get("model")
            .and_then(|m| m.as_str())
            .unwrap_or("kiro")
            .to_string();
        state.next_block_index = 0;
        results.push(json!({
            "type": "message_start",
            "message": {
                "id": state.message_id,
                "type": "message",
                "role": "assistant",
                "model": state.model,
                "content": [],
                "stop_reason": Value::Null,
                "stop_sequence": Value::Null,
                "usage": { "input_tokens": 0, "output_tokens": 0 },
            },
        }));
    }

    // Reasoning/thinking (Kiro reasoningContentEvent → reasoning_content).
    let reasoning_content = delta
        .get("reasoning_content")
        .or_else(|| delta.get("reasoning"))
        .and_then(|r| r.as_str())
        .unwrap_or("")
        .to_string();
    if !reasoning_content.is_empty() {
        stop_text_block(state, &mut results);
        if !state.thinking_block_started {
            state.thinking_block_index = state.next_block_index;
            state.next_block_index += 1;
            state.thinking_block_started = true;
            results.push(json!({
                "type": "content_block_start",
                "index": state.thinking_block_index,
                "content_block": { "type": "thinking", "thinking": "" },
            }));
        }
        results.push(json!({
            "type": "content_block_delta",
            "index": state.thinking_block_index,
            "delta": { "type": "thinking_delta", "thinking": reasoning_content },
        }));
    }

    // Teks biasa.
    let content = delta.get("content").and_then(|c| c.as_str()).unwrap_or("");
    if !content.is_empty() {
        stop_thinking_block(state, &mut results);
        if !state.text_block_started {
            state.text_block_index = state.next_block_index;
            state.next_block_index += 1;
            state.text_block_started = true;
            state.text_block_closed = false;
            results.push(json!({
                "type": "content_block_start",
                "index": state.text_block_index,
                "content_block": { "type": "text", "text": "" },
            }));
        }
        results.push(json!({
            "type": "content_block_delta",
            "index": state.text_block_index,
            "delta": { "type": "text_delta", "text": content },
        }));
    }

    // Tool calls.
    if let Some(calls) = delta.get("tool_calls").and_then(|t| t.as_array()) {
        for tc in calls {
            let index = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
            if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                stop_thinking_block(state, &mut results);
                stop_text_block(state, &mut results);
                let tool_block_index = state.next_block_index;
                state.next_block_index += 1;
                let name = tc
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                let name = restore_tool_name_map(state, name);
                state.tool_calls.push((index, id.to_string(), name.clone(), tool_block_index));
                results.push(json!({
                    "type": "content_block_start",
                    "index": tool_block_index,
                    "content_block": { "type": "tool_use", "id": id, "name": name, "input": {} },
                }));
            }
            if let Some(arguments) = tc
                .get("function")
                .and_then(|f| f.get("arguments"))
                .and_then(|a| a.as_str())
                .filter(|a| !a.is_empty())
            {
                if let Some(entry) = state.tool_calls.iter_mut().find(|(idx, _, _, _)| *idx == index) {
                    let idx = entry.0;
                    if let Some(buffer) = state.tool_arg_buffers.iter_mut().find(|(i, _)| *i == idx) {
                        buffer.1.push_str(arguments);
                    } else {
                        state.tool_arg_buffers.push((idx, arguments.to_string()));
                    }
                }
            }
        }
    }

    // Finish.
    if let Some(finish_reason) = choice.get("finish_reason").and_then(|f| f.as_str()).filter(|f| !f.is_empty()) {
        stop_thinking_block(state, &mut results);
        stop_text_block(state, &mut results);

        for (idx, _id, _name, block_index) in &state.tool_calls {
            if let Some((_, buffered)) = state.tool_arg_buffers.iter().find(|(i, _)| i == idx) {
                results.push(json!({
                    "type": "content_block_delta",
                    "index": block_index,
                    "delta": { "type": "input_json_delta", "partial_json": buffered },
                }));
            }
            results.push(json!({ "type": "content_block_stop", "index": block_index }));
        }

        state.finish_reason = Some(finish_reason.to_string());
        let final_usage = state.usage.clone().unwrap_or_else(|| json!({ "input_tokens": 0, "output_tokens": 0 }));
        results.push(json!({
            "type": "message_delta",
            "delta": { "stop_reason": convert_finish_reason(finish_reason) },
            "usage": final_usage,
        }));
        results.push(json!({ "type": "message_stop" }));
    }

    if results.is_empty() {
        None
    } else {
        Some(results)
    }
}

/// Kiro → Claude non-streaming (helper defensif untuk pemanggil non-streaming
/// yang menyerahkan completion OpenAI-shape teragregasi).
pub fn kiro_to_claude_non_streaming(data: &Value) -> Value {
    let mut content: Vec<Value> = Vec::new();
    let choice = data.get("choices").and_then(|c| c.get(0)).cloned().unwrap_or_else(|| json!({}));
    let message = choice.get("message").cloned().unwrap_or_else(|| json!({}));

    if let Some(text) = message.get("content").and_then(|c| c.as_str()).filter(|c| !c.is_empty()) {
        content.push(json!({ "type": "text", "text": text }));
    }
    if let Some(calls) = message.get("tool_calls").and_then(|t| t.as_array()) {
        for tc in calls {
            let input = match tc.get("function").and_then(|f| f.get("arguments")) {
                Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({})),
                Some(other) if !other.is_null() => other.clone(),
                _ => json!({}),
            };
            content.push(json!({
                "type": "tool_use",
                "id": tc.get("id").cloned().unwrap_or(Value::Null),
                "name": tc.get("function").and_then(|f| f.get("name")).cloned().unwrap_or(Value::Null),
                "input": input,
            }));
        }
    }

    let usage = data.get("usage").cloned().unwrap_or_else(|| json!({}));
    let mut usage_value = json!({
        "input_tokens": usage.get("prompt_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
        "output_tokens": usage.get("completion_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
    });
    let (cache_read, cache_creation) = usage_cache_fields(&usage);
    if let Some(value) = cache_read.filter(|v| v.fract() == 0.0) {
        usage_value["cache_read_input_tokens"] = json!(value as i64);
    }
    if let Some(value) = cache_creation.filter(|v| v.fract() == 0.0) {
        usage_value["cache_creation_input_tokens"] = json!(value as i64);
    }

    json!({
        "id": format!("msg_kiro_{}", data.get("id").and_then(|i| i.as_str()).unwrap_or("0")),
        "type": "message",
        "role": "assistant",
        "content": content,
        "model": data.get("model").and_then(|m| m.as_str()).unwrap_or("kiro"),
        "stop_reason": convert_finish_reason(
            choice.get("finish_reason").and_then(|f| f.as_str()).unwrap_or("stop"),
        ),
        "usage": usage_value,
    })
}

// ---------------------------------------------------------------------------
// 5. Implementasi `Pair`
// ---------------------------------------------------------------------------

/// Daftarkan 4 pasangan Kiro ke registry.
pub fn register_pairs(translator: &mut super::Translator) {
    use super::Format;
    translator.register(Format::Openai, Format::Kiro, Box::new(OpenaiToKiro));
    translator.register(Format::Kiro, Format::Openai, Box::new(KiroToOpenai));
    translator.register(Format::Claude, Format::Kiro, Box::new(ClaudeToKiro));
    translator.register(Format::Kiro, Format::Claude, Box::new(KiroToClaude));
}

/// `openai → kiro` (request saja; response lewat `kiro_to_openai_frame`).
///
/// ponytail: `RequestContext` engine tidak membawa kredensial/header, jadi
/// profil ARN memakai default builder-id dan identitas sesi bersandar ke field
/// body (`session_id`/`prompt_cache_key`/`conversation_id`) — sama semantiknya
/// dengan referensi saat header tidak tersedia. `credentials` sengaja `&Value::Null`.
pub struct OpenaiToKiro;

impl Pair for OpenaiToKiro {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        let messages = ctx
            .body
            .get("messages")
            .and_then(|m| m.as_array())
            .cloned()
            .unwrap_or_default();
        let converted = convert_openai_messages(&messages, ctx.model);
        // Percakapan yang tetap invalid setelah kanonisasi gagal lokal (400 di
        // referensi); body null + tool_name_map kosong adalah sinyal 400 tanpa
        // upstream call.
        build_kiro_payload(ctx.model, ctx.body, &Value::Null, converted, None)
            .unwrap_or(TranslatedRequest { body: Value::Null, tool_name_map: HashMap::new() })
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        kiro_to_openai_frame(state, frame).map(|chunk| vec![chunk])
    }
}

/// `claude → kiro` (direct, tanpa pivot openai).
pub struct ClaudeToKiro;

impl Pair for ClaudeToKiro {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        let messages = ctx
            .body
            .get("messages")
            .and_then(|m| m.as_array())
            .cloned()
            .unwrap_or_default();
        let converted = convert_claude_messages(&messages, ctx.model);
        let system_extra = extract_claude_system_text(ctx.body.get("system"));
        build_kiro_payload(ctx.model, ctx.body, &Value::Null, converted, Some(system_extra))
            .unwrap_or(TranslatedRequest { body: Value::Null, tool_name_map: HashMap::new() })
    }
}

/// `kiro → openai` (frame event Kiro → chunk OpenAI).
pub struct KiroToOpenai;

impl Pair for KiroToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        // ponytail: pasangan ini hanya mengubah frame respons; body diteruskan
        // apa adanya seperti pasangan tanpa translasi request di referensi.
        TranslatedRequest { body: ctx.body.clone(), tool_name_map: HashMap::new() }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        kiro_to_openai_frame(state, frame).map(|chunk| vec![chunk])
    }
}

/// `kiro → claude` (chunk OpenAI-shape → events Claude).
pub struct KiroToClaude;

impl Pair for KiroToClaude {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        // ponytail: hanya translasi frame; body diteruskan apa adanya.
        TranslatedRequest { body: ctx.body.clone(), tool_name_map: HashMap::new() }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        let tool_name_map = state.tool_name_map.clone();
        let kiro = state
            .kiro_claude
            .get_or_insert_with(|| Box::new(KiroClaudeState::new(tool_name_map)));
        kiro_to_claude_frame(kiro, frame)
    }
}

/// `extractClaudeSystemText()` — system string atau array blok teks.
pub fn extract_claude_system_text(system: Option<&Value>) -> String {
    let Some(system) = system else {
        return String::new();
    };
    match system {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|s| {
                if s.is_string() {
                    text_of(s)
                } else {
                    s.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string()
                }
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::shared::trim_code_points;
    use super::*;

    #[test]
    fn openai_basic_becomes_conversation_state() {
        let body = json!({ "messages": [{ "role": "user", "content": "hello" }] });
        let ctx = RequestContext { model: "claude-sonnet-4.5", body: &body, stream: true, provider: "kiro" };
        let out = OpenaiToKiro.request(&ctx);
        assert_eq!(out.body["conversationState"]["chatTriggerType"], json!("MANUAL"));
        assert!(out.body["conversationState"]["currentMessage"]["userInputMessage"]["content"]
            .as_str()
            .unwrap()
            .contains("hello"));
        assert!(out.body["profileArn"].is_string());
        assert_eq!(out.body["inferenceConfig"]["maxTokens"], json!(32000));
    }

    #[test]
    fn tool_name_roundtrip_preserved() {
        // Nama berulang underscore legal tidak diubah; karakter illegal → map balik.
        let tools = json!([
            { "type": "function", "function": { "name": "mcp__gitea__search_repos", "description": "Search Gitea" } },
        ]);
        let (specs, name_map) = normalize_kiro_tool_specs(&tools);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0]["toolSpecification"]["name"], json!("mcp__gitea__search_repos"));
        assert_eq!(name_map.get("mcp__gitea__search_repos").unwrap(), "mcp__gitea__search_repos");

        let tools = json!([
            { "type": "function", "function": { "name": "my.tool/search" } },
            { "type": "function", "function": { "name": "my_tool_search" } },
        ]);
        let (specs, name_map) = normalize_kiro_tool_specs(&tools);
        assert_eq!(specs[0]["toolSpecification"]["name"], json!("my_tool_search"));
        assert_eq!(specs[1]["toolSpecification"]["name"], json!("my_tool_search_2"));
        assert_eq!(name_map.get("my.tool/search").unwrap(), "my_tool_search");
        assert_eq!(name_map.get("my_tool_search").unwrap(), "my_tool_search_2");
    }

    #[test]
    fn malformed_tool_arguments_do_not_panic() {
        let body = json!({
            "messages": [
                { "role": "user", "content": "go" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "c1", "type": "function", "function": { "name": "f", "arguments": "{not json" } },
                ] },
                { "role": "tool", "tool_call_id": "c1", "content": "r" },
            ],
        });
        let ctx = RequestContext { model: "claude-sonnet-4.5", body: &body, stream: true, provider: "kiro" };
        let out = OpenaiToKiro.request(&ctx);
        assert!(out.body.get("conversationState").is_some());
    }

    #[test]
    fn kiro_event_to_openai_chunk() {
        let mut state = StreamState::default();
        let chunk = kiro_to_openai_frame(
            &mut state,
            &json!({ "assistantResponseEvent": { "content": "Hi" } }),
        )
        .expect("chunk");
        assert_eq!(chunk["choices"][0]["delta"]["content"], json!("Hi"));
        assert_eq!(chunk["choices"][0]["delta"]["role"], json!("assistant"));
    }

    #[test]
    fn restores_tool_name_in_openai_frame() {
        let mut state = StreamState::default();
        state.tool_name_map.insert("my_tool_search".into(), "my.tool/search".into());
        let chunk = kiro_to_openai_frame(
            &mut state,
            &json!({ "toolUseEvent": { "toolUseId": "call_123", "name": "my_tool_search", "input": { "q": "test" } } }),
        )
        .expect("chunk");
        assert_eq!(chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["name"], json!("my.tool/search"));
    }

    #[test]
    fn kiro_chunk_to_claude_events() {
        let mut state = KiroClaudeState::new(HashMap::new());
        let events = kiro_to_claude_frame(
            &mut state,
            &json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "model": "claude-sonnet-4.5",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hi" }, "finish_reason": null }],
            }),
        )
        .expect("events");
        let types: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        assert!(types.contains(&"message_start"));
        assert!(types.contains(&"content_block_start"));
        assert!(types.contains(&"content_block_delta"));
        let delta = events.iter().find(|e| e["type"] == json!("content_block_delta")).unwrap();
        assert_eq!(delta["delta"], json!({ "type": "text_delta", "text": "Hi" }));
    }

    #[test]
    fn claude_system_travels_in_first_user_turn() {
        // Dua giliran user dipisah assistant → history[0] adalah msg0 yang
        // dibekukan replay; system + konteks waktu menempel di sana, giliran
        // berikutnya hanya membawa konteks waktu.
        let body = json!({
            "system": "system-only instruction",
            "messages": [
                { "role": "user", "content": "hello" },
                { "role": "assistant", "content": "hi" },
                { "role": "user", "content": "again" },
            ],
        });
        let ctx = RequestContext { model: "claude-sonnet-4.5", body: &body, stream: true, provider: "kiro" };
        let out = ClaudeToKiro.request(&ctx);
        let first = out.body["conversationState"]["history"][0]["userInputMessage"]["content"]
            .as_str()
            .unwrap();
        assert!(first.contains("system-only instruction"));
        assert!(first.contains("Current time"));
        let current = out.body["conversationState"]["currentMessage"]["userInputMessage"]["content"]
            .as_str()
            .unwrap();
        assert!(current.contains("Current time"));
        assert!(!current.contains("system-only instruction"), "system hanya di msg0");
        assert!(out.body.get("systemPrompt").is_none());
    }

    #[test]
    fn thinking_suffix_injects_legacy_tag() {
        // Giliran tunggal: system (termasuk tag thinking) menempel di
        // currentMessage lewat contentPrefix.
        let body = json!({ "messages": [{ "role": "user", "content": "hi" }] });
        let ctx = RequestContext { model: "claude-sonnet-4.5-thinking", body: &body, stream: true, provider: "kiro" };
        let out = ClaudeToKiro.request(&ctx);
        let content = out.body["conversationState"]["currentMessage"]["userInputMessage"]["content"]
            .as_str()
            .unwrap();
        assert!(content.contains("<thinking_mode>enabled</thinking_mode>"));
        assert!(content.contains("hi"));
    }

    #[test]
    fn claude_orphan_tool_result_flattens_to_text() {
        let body = json!({
            "tools": [{ "name": "f", "description": "fn", "input_schema": { "type": "object", "properties": {} } }],
            "messages": [
                { "role": "user", "content": "go" },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "ghost", "content": "salvage me" }] },
            ],
        });
        let ctx = RequestContext { model: "claude-sonnet-4.5", body: &body, stream: true, provider: "kiro" };
        let out = ClaudeToKiro.request(&ctx);
        let content = out.body["conversationState"]["currentMessage"]["userInputMessage"]["content"]
            .as_str()
            .unwrap();
        assert!(content.contains("salvage me"));
        let results = out.body["conversationState"]["currentMessage"]["userInputMessage"]
            .get("userInputMessageContext")
            .and_then(|c| c.get("toolResults"));
        assert!(results.is_none());
    }

    #[test]
    fn trim_code_points_respects_chars_not_bytes() {
        assert_eq!(trim_code_points("ééé", 2), "éé");
    }
}
