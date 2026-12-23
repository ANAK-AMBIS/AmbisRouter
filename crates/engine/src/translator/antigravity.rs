//! Pasangan antigravity ↔ openai.
//!
//! Port dari `open-sse/translator/request/antigravity-to-openai.js` (arah balik)
//! dan `open-sse/translator/request/openai-to-gemini.js` + `openai-to-claude.js`
//! untuk arah openai → antigravity (envelope Cloud Code).
//! Semua fungsi murni; id yang di referensi memakai `Date.now()`/`crypto.randomUUID`
//! dibuat deterministik (aturan porting).

use serde_json::{json, Map, Value};

use super::{Pair, RequestContext, TranslatedRequest};
use crate::config::runtime_config::{DEFAULT_MAX_TOKENS, DEFAULT_MIN_TOKENS};
use crate::wire::Format;

use super::openai_gemini::openai_to_gemini_cli_request;

/// `budgetToEffort` (concerns/thinking.js): thinkingBudget → reasoning_effort.
fn budget_to_effort(budget: f64) -> Option<&'static str> {
    if budget <= 0.0 {
        return None;
    }
    if budget <= 2048.0 {
        Some("low")
    } else if budget <= 16384.0 {
        Some("medium")
    } else {
        Some("high")
    }
}

/// `adjustMaxTokens` (formats/maxTokens.js) dengan ceiling default 64000.
fn adjust_max_tokens(body: &Value) -> f64 {
    let ceiling = DEFAULT_MAX_TOKENS as f64;
    let mut max_tokens = body
        .get("max_tokens")
        .and_then(Value::as_f64)
        .filter(|v| *v != 0.0)
        .unwrap_or(DEFAULT_MAX_TOKENS as f64);

    // Auto-naik saat tool calling supaya argumen tidak terpotong.
    let has_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|t| !t.is_empty())
        .unwrap_or(false);
    if has_tools && max_tokens < DEFAULT_MIN_TOKENS as f64 {
        max_tokens = DEFAULT_MIN_TOKENS as f64;
    }

    // Claude API menuntut max_tokens > thinking.budget_tokens.
    if let Some(budget) = body
        .pointer("/thinking/budget_tokens")
        .and_then(Value::as_f64)
        .filter(|v| *v != 0.0)
    {
        if max_tokens <= budget {
            max_tokens = budget + 1024.0;
        }
    }

    if max_tokens > ceiling {
        max_tokens = ceiling;
    }
    max_tokens
}

/// Angka → integer JSON bila bulat (meniru JSON.stringify JS).
fn number_like_js(v: f64) -> Value {
    if v.fract() == 0.0 && v.is_finite() {
        json!(v as i64)
    } else {
        json!(v)
    }
}

/// `collapseTextParts`: satu part text → string biasa.
fn collapse_text_parts(parts: &[Value]) -> Value {
    if parts.len() == 1 && parts[0].get("type").and_then(Value::as_str) == Some("text") {
        parts[0].get("text").cloned().unwrap_or(Value::Null)
    } else {
        Value::Array(parts.to_vec())
    }
}

/// `encodeDataUri`.
fn encode_data_uri(mime_type: &str, base64: &str) -> String {
    format!("data:{mime_type};base64,{base64}")
}

/// `extractText` dari systemInstruction (string atau {parts:[{text}]}).
fn extract_instruction_text(instruction: &Value) -> String {
    if let Some(s) = instruction.as_str() {
        return s.to_string();
    }
    if let Some(parts) = instruction.get("parts").and_then(Value::as_array) {
        return parts
            .iter()
            .map(|p| p.get("text").and_then(Value::as_str).unwrap_or(""))
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

/// `normalizeSchemaTypes`: lowercase `type` rekursif + buang `enumDescriptions`.
fn normalize_schema_types(schema: &Value) -> Value {
    if !schema.is_object() && !schema.is_array() {
        return schema.clone();
    }
    if let Some(arr) = schema.as_array() {
        return Value::Array(arr.iter().map(normalize_schema_types).collect());
    }
    let mut result = schema.as_object().cloned().unwrap_or_default();
    if let Some(t) = result.get("type").and_then(Value::as_str) {
        let lowered = t.to_lowercase();
        result.insert("type".into(), Value::String(lowered));
    }
    result.remove("enumDescriptions");
    if let Some(props) = result.get_mut("properties").and_then(Value::as_object_mut) {
        let normalized: Map<String, Value> = props
            .iter()
            .map(|(k, v)| (k.clone(), normalize_schema_types(v)))
            .collect();
        result.insert("properties".into(), Value::Object(normalized));
    }
    if let Some(items) = result.get_mut("items") {
        *items = normalize_schema_types(items);
    }
    Value::Object(result)
}

/// Konversi satu content antigravity → 0..n pesan OpenAI.
fn convert_content(content: &Value) -> Option<Vec<Value>> {
    let role_raw = content.get("role").and_then(Value::as_str).unwrap_or("");
    let role = match role_raw {
        "model" => "assistant",
        "user" => "user",
        other => other,
    };
    let parts = content.get("parts").and_then(Value::as_array)?;

    let mut text_parts: Vec<Value> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut tool_results: Vec<Value> = Vec::new();
    let mut reasoning_content = String::new();

    for part in parts {
        // Thinking content.
        if part.get("thought").and_then(Value::as_bool) == Some(true) {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    reasoning_content += text;
                }
            }
            continue;
        }
        // Text dengan thoughtSignature = teks biasa setelah thinking.
        if part.get("thoughtSignature").is_some() {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    text_parts.push(json!({ "type": "text", "text": text }));
                }
            }
            continue;
        }
        if let Some(text) = part.get("text") {
            // `part.text !== undefined && part.text !== ""`.
            if !text.is_null() && text.as_str() != Some("") {
                text_parts.push(json!({ "type": "text", "text": text }));
            }
        }
        if let Some(inline) = part.get("inlineData") {
            let mime = inline.get("mimeType").and_then(Value::as_str).unwrap_or("");
            let data = inline.get("data").and_then(Value::as_str).unwrap_or("");
            text_parts.push(json!({
                "type": "image_url",
                "image_url": { "url": encode_data_uri(mime, data) }
            }));
        }
        if let Some(call) = part.get("functionCall") {
            // Id deterministik dari nama bila tak ada, supaya functionResponse cocok.
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{}", call.get("name").and_then(Value::as_str).unwrap_or("")));
            tool_calls.push(json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": call.get("name").cloned().unwrap_or(Value::Null),
                    "arguments": serde_json::to_string(
                        call.get("args").filter(|a| !a.is_null()).unwrap_or(&json!({}))
                    ).unwrap_or_else(|_| "{}".into())
                }
            }));
        }
        if let Some(resp) = part.get("functionResponse") {
            let id = resp
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{}", resp.get("name").and_then(Value::as_str).unwrap_or("")));
            let payload = resp
                .pointer("/response/result")
                .or_else(|| resp.get("response"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            tool_results.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into())
            }));
        }
    }

    if !tool_results.is_empty() {
        let mut out = tool_results;
        if !tool_calls.is_empty() || !text_parts.is_empty() || !reasoning_content.is_empty() {
            let mut assistant = Map::new();
            assistant.insert("role".into(), json!("assistant"));
            if !text_parts.is_empty() {
                assistant.insert("content".into(), collapse_text_parts(&text_parts));
            }
            if !reasoning_content.is_empty() {
                assistant.insert("reasoning_content".into(), json!(reasoning_content));
            }
            if !tool_calls.is_empty() {
                assistant.insert("tool_calls".into(), Value::Array(tool_calls));
            }
            out.push(Value::Object(assistant));
        }
        return Some(out);
    }

    if !tool_calls.is_empty() {
        let mut msg = Map::new();
        msg.insert("role".into(), json!("assistant"));
        if !text_parts.is_empty() {
            msg.insert("content".into(), collapse_text_parts(&text_parts));
        }
        if !reasoning_content.is_empty() {
            msg.insert("reasoning_content".into(), json!(reasoning_content));
        }
        msg.insert("tool_calls".into(), Value::Array(tool_calls));
        return Some(vec![Value::Object(msg)]);
    }

    if !text_parts.is_empty() || !reasoning_content.is_empty() {
        let mut msg = Map::new();
        msg.insert("role".into(), json!(role));
        if !text_parts.is_empty() {
            msg.insert("content".into(), collapse_text_parts(&text_parts));
        }
        if !reasoning_content.is_empty() {
            msg.insert("reasoning_content".into(), json!(reasoning_content));
        }
        return Some(vec![Value::Object(msg)]);
    }
    None
}

/// Port `antigravityToOpenAIRequest`.
pub fn antigravity_to_openai_request(model: &str, body: &Value, stream: bool) -> Value {
    let req = body.get("request").filter(|r| !r.is_null()).unwrap_or(body);
    let mut result = json!({
        "model": model,
        "messages": [],
        "stream": stream
    });

    if let Some(config) = req.get("generationConfig") {
        if let Some(mot) = config.get("maxOutputTokens").and_then(Value::as_f64).filter(|v| *v != 0.0) {
            let temp_body = json!({ "max_tokens": number_like_js(mot), "tools": req.get("tools").cloned().unwrap_or(Value::Null) });
            result["max_tokens"] = number_like_js(adjust_max_tokens(&temp_body));
        }
        if let Some(t) = config.get("temperature") {
            if !t.is_null() {
                result["temperature"] = t.clone();
            }
        }
        if let Some(p) = config.get("topP") {
            if !p.is_null() {
                result["top_p"] = p.clone();
            }
        }
        if let Some(k) = config.get("topK") {
            if !k.is_null() {
                result["top_k"] = k.clone();
            }
        }
        if let Some(tc) = config.get("thinkingConfig") {
            let budget = tc
                .get("thinkingBudget")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if let Some(effort) = budget_to_effort(budget) {
                result["reasoning_effort"] = json!(effort);
            }
        }
    }

    if let Some(si) = req.get("systemInstruction").filter(|v| !v.is_null()) {
        let text = extract_instruction_text(si);
        if !text.is_empty() {
            result["messages"]
                .as_array_mut()
                .expect("messages array")
                .push(json!({ "role": "system", "content": text }));
        }
    }

    if let Some(contents) = req.get("contents").and_then(Value::as_array) {
        for content in contents {
            if let Some(mut converted) = convert_content(content) {
                result["messages"]
                    .as_array_mut()
                    .expect("messages array")
                    .append(&mut converted);
            }
        }
    }

    if let Some(tools) = req.get("tools").and_then(Value::as_array) {
        let mut converted: Vec<Value> = Vec::new();
        for tool in tools {
            if let Some(decls) = tool.get("functionDeclarations").and_then(Value::as_array) {
                for func in decls {
                    let params = func.get("parameters").map(normalize_schema_types);
                    let params = match params {
                        Some(p) if !p.is_null() => p,
                        _ => json!({ "type": "object", "properties": {} }),
                    };
                    converted.push(json!({
                        "type": "function",
                        "function": {
                            "name": func.get("name").cloned().unwrap_or(Value::Null),
                            "description": func.get("description").and_then(Value::as_str).unwrap_or(""),
                            "parameters": params
                        }
                    }));
                }
            }
        }
        result["tools"] = Value::Array(converted);
    }

    result
}

// ===== openai → antigravity =====

// ponytail: sanitizeGeminiFunctionName tidak dipakai di jalur Gemini-CLI karena
// pembersihan nama sudah dilakukan openai_gemini::openai_to_gemini_cli_request;
// fungsi tetap disalin untuk jalur Claude envelope (Fase 4). Matikan lint dead_code.
#[allow(dead_code)]
/// `sanitizeGeminiFunctionName`.
fn sanitize_gemini_function_name(name: &str) -> String {
    if name.is_empty() {
        return "_unknown".to_string();
    }
    let mut sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let first = sanitized.chars().next().unwrap_or('_');
    if !(first.is_ascii_alphabetic() || first == '_') {
        sanitized = format!("_{sanitized}");
    }
    sanitized.chars().take(64).collect()
}

/// Penghitung global untuk id deterministik (pengganti `Date.now()` referensi).
fn next_fallback_seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Id numerik sesi ala Antigravity. Referensi memakai `Date.now()`; di sini deterministik
/// dari hash sha256 sesi + penghitung, supaya fixture golden bisa direproduksi.
fn derive_session_id(seed: &str) -> String {
    use sha2::Digest;
    let n = next_fallback_seq();
    let digest = sha2::Sha256::digest(format!("{seed}:{n}").as_bytes());
    let num = u64::from_be_bytes(digest[0..8].try_into().expect("8 byte")) & 0x7fff_ffff_ffff_ffff;
    format!("-{num}")
}

/// `toNumericSessionId` (utils/sessionManager.js): id numerik diteruskan, selain itu
/// sha256 → int64 bertanda positif dengan prefiks "-".
fn to_numeric_session_id(session_id: Option<&str>) -> Option<String> {
    use sha2::Digest;
    let v = session_id?.trim();
    if v.is_empty() || v.len() > 256 {
        return None;
    }
    if v.chars().all(|c| c.is_ascii_digit()) || (v.starts_with('-') && v[1..].chars().all(|c| c.is_ascii_digit())) {
        return Some(v.to_string());
    }
    let digest = sha2::Sha256::digest(v.as_bytes());
    let n = u64::from_be_bytes(digest[0..8].try_into().expect("8 byte")) & 0x7fff_ffff_ffff_ffff;
    Some(format!("-{n}"))
}

/// `wrapInCloudCodeEnvelope` jalur antigravity. `request_id` disuntik pemanggil agar
/// deterministik (referensi memakai crypto.randomUUID). pub: dipakai ulang pasangan
/// gemini-cli (fallback session antigravity memakai counter global — di binari golden,
/// fixture gemini-cli adalah pemanggil pertama, jadi n=0 deterministik).
pub fn wrap_in_cloud_code_envelope(
    model: &str,
    gemini_cli: Value,
    credentials: Option<&Value>,
    request_id: &str,
) -> Value {
    build_cloud_code_envelope(model, gemini_cli, credentials, request_id, true)
}

/// `wrapInCloudCodeEnvelope(model, geminiCLI, credentials)` jalur gemini-cli:
/// userAgent `gemini-cli`, `safetySettings` dipertahankan, sessionId fallback
/// `generateSessionId()` acak → pemanggil menyuntik stub deterministik via
/// `_clientSessionId` passthrough (RequestContext tidak membawa credentials).
pub fn wrap_in_cloud_code_envelope_gemini_cli(
    model: &str,
    gemini_cli: Value,
    credentials: Option<&Value>,
    request_id: &str,
) -> Value {
    build_cloud_code_envelope(model, gemini_cli, credentials, request_id, false)
}

fn build_cloud_code_envelope(
    model: &str,
    gemini_cli: Value,
    credentials: Option<&Value>,
    request_id: &str,
    is_antigravity: bool,
) -> Value {
    let project_id = credentials
        .and_then(|c| c.get("projectId"))
        .and_then(Value::as_str)
        .unwrap_or("useful-fuze-00000")
        .to_string();

    let session_id = to_numeric_session_id(
        credentials
            .and_then(|c| c.get("_clientSessionId"))
            .and_then(Value::as_str),
    )
    .unwrap_or_else(|| {
        let seed = credentials
            .and_then(|c| c.get("email").and_then(Value::as_str).or_else(|| c.get("connectionId").and_then(Value::as_str)))
            .unwrap_or("");
        derive_session_id(seed)
    });

    let mut request = json!({
        "sessionId": session_id,
        "contents": gemini_cli.get("contents").cloned().unwrap_or_else(|| json!([])),
        "generationConfig": gemini_cli.get("generationConfig").cloned().unwrap_or_else(|| json!({})),
        "tools": gemini_cli.get("tools").cloned().unwrap_or(Value::Null)
    });
    if let Some(si) = gemini_cli.get("systemInstruction") {
        request["systemInstruction"] = si.clone();
    }
    if !is_antigravity {
        // Klien Gemini CLI mempertahankan safetySettings (antigravity membuangnya).
        // openai_to_gemini_base selalu mengisi safetySettings, jadi fallback jarang terpakai.
        request["safetySettings"] = gemini_cli
            .get("safetySettings")
            .cloned()
            .unwrap_or_else(|| json!([
                { "category": "HARM_CATEGORY_HATE_SPEECH", "threshold": "OFF" },
                { "category": "HARM_CATEGORY_DANGEROUS_CONTENT", "threshold": "OFF" },
                { "category": "HARM_CATEGORY_SEXUALLY_EXPLICIT", "threshold": "OFF" },
                { "category": "HARM_CATEGORY_HARASSMENT", "threshold": "OFF" },
                { "category": "HARM_CATEGORY_CIVIC_INTEGRITY", "threshold": "OFF" }
            ]));
    }
    let has_tools = gemini_cli
        .get("tools")
        .and_then(Value::as_array)
        .map(|t| !t.is_empty())
        .unwrap_or(false);
    if has_tools {
        request["toolConfig"] = json!({ "functionCallingConfig": { "mode": "VALIDATED" } });
    }

    json!({
        "project": project_id,
        "model": model,
        "userAgent": if is_antigravity { "antigravity" } else { "gemini-cli" },
        "requestId": request_id,
        "request": request
    })
}

/// Port `openaiToAntigravityRequest` (jalur Gemini; model Claude masih memakai jalur Gemini
/// di Fase ini — ponytail: jalur Claude butuh port penuh openai→claude, milik pasangan lain).
pub fn openai_to_antigravity_request(model: &str, body: &Value, stream: bool) -> Value {
    let _ = stream;
    let gemini_cli = openai_to_gemini_cli_request(model, body);
    // ponytail: cabang `isClaudeModel()` di referensi memakai openaiToClaudeRequestForAntigravity
    // + wrapInCloudCodeEnvelopeForClaude; ditunda sampai pasangan openai↔claude diport (Fase 4).
    // ponytail: kredensial (projectId/_clientSessionId/email) tidak ada di RequestContext;
    // envelope memakai default deterministik. Naikkan RequestContext saat Fase 3 wire.
    wrap_in_cloud_code_envelope(model, gemini_cli, None, "agent-00000000-0000-0000-0000-000000000000")
}

// ===== pendaftaran pasangan =====

/// Pair antigravity → openai.
pub struct AntigravityToOpenai;

impl Pair for AntigravityToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: antigravity_to_openai_request(ctx.model, ctx.body, ctx.stream),
            tool_name_map: Default::default(),
        }
    }
    fn frame(&self, state: &mut super::StreamState, frame: &Value) -> Option<Vec<Value>> {
        // Antigravity membungkus respons Gemini dalam `{ "response": {...} }`.
        let inner = frame.get("response").unwrap_or(frame);
        super::openai_gemini::gemini_to_openai_response(state, inner)
    }
}

/// Pair openai → antigravity.
pub struct OpenaiToAntigravity;

impl Pair for OpenaiToAntigravity {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: openai_to_antigravity_request(ctx.model, ctx.body, ctx.stream),
            tool_name_map: Default::default(),
        }
    }
    // ponytail: frame streaming openai→antigravity (envelope GenerateAssistantResponse)
    // belum diport; butuh state thoughtSignature store per tool call id. Fase 4.
}

/// Daftarkan kedua arah ke registry.
pub fn register_pairs(translator: &mut super::Translator) {
    translator.register(Format::Antigravity, Format::Openai, Box::new(AntigravityToOpenai));
    translator.register(Format::Openai, Format::Antigravity, Box::new(OpenaiToAntigravity));
}
