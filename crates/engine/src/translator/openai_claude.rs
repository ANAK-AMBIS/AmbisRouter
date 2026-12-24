//! Pasangan openai ↔ claude (pair-1-openai-claude).
//!
//! Port dari referensi (v0.5.112):
//! - `open-sse/translator/request/openai-to-claude.js` → `openai_to_claude_request`
//! - `open-sse/translator/request/claude-to-openai.js` → `claude_to_openai_request`
//! - pipeline `translateRequest` (`translator/index.js`): pre-steps → direct
//!   translate → `applyThinking` → post-format (`filterToOpenAIFormat` /
//!   `prepareClaudeRequest` + `ensureTrailingUserTurn`)
//! - post-steps `chatCore.js`: `stripThinkingSuffix` + `stripContinuityFields` +
//!   `dedupeTools`
//! - concern: `toolCall.js`, `thinkingUnified.js`, `formats/claude.js`,
//!   `formats/openai.js`, `formats/maxTokens.js`, `utils/toolDeduper.js`
//!
//! Semua fungsi murni di atas `serde_json::Value`; tidak ada panic. Streaming
//! (`frame`) belum diport — lihat komentar `ponytail` pada struct Pair.

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use super::kiro_constants::{parse_suffix, SuffixOverride};
use super::shared_stream::{build_chunk, reasoning_delta, to_openai_finish, to_openai_usage};
use super::{Pair, RequestContext, StreamState, TranslatedRequest};
use crate::capabilities::{get_capabilities_for_model, get_thinking_levels, Capabilities};
use crate::config::runtime_config::{DEFAULT_MAX_TOKENS, DEFAULT_MIN_TOKENS};
use crate::registry::Registry;
use crate::wire::Format;

// ===== blok (`translator/schema`) — konstanta yang benar-benar dipakai =====

const BLOCK_TEXT: &str = "text";

/// `VALID_OPENAI_CONTENT_TYPES` (`schema/blocks.js`).
const VALID_OPENAI_CONTENT_TYPES: [&str; 6] =
    ["text", "image_url", "image", "input_audio", "audio_url", "file"];

/// `DEFAULT_THINKING_CLAUDE_SIGNATURE` (`config/defaultThinkingSignature.js`).
const DEFAULT_THINKING_CLAUDE_SIGNATURE: &str = "EpwGCkYIChgCKkCzVUuRrg7CcglSUWEef4rH6o35g9UYS8ZPe0/VomQTBsFx6sttYNj5l8GqgW6ejuHyYqpFToxIbZl0bw17l5dJEgzCnqDO0Z8fRlMrNgsaDLS1cnCjC53KBqE0CCIwAADQdo1eO+7qPAmo8J4WR3JPmr92S97kmvr5K1iPMiOpkZNj8mEXW8uzBoOJs/9ZKoMFiqHJ3UObwaJDqFOW70E9oCwDoc6jesaWVAEdN5vWfKMpIkjFJjECdjIdkxyJNJ8Ib8yXVal3qwE7uThoPRqSZDdHB5mmwPEjWE/90cSYCbtX2YsJki1265CabBb8/QEkODXg4kgRrL+c8e8rRXz/dr1RswvaPuzEdGKHRNi9UooNUeOK4/ebx1KkP9YZttyohN9GWqlts36kOoW0Cfie/ABDgF9g534BPth/sstxDM6d79QlRmh6NxizyTF74DXJI34u0M4tTRchqE5pAq85SgdJaa+dix1yJPMji8m6nZkwJbscJb9rdc2MKyKWjz8QL2+rTSSuZ2F1k1qSsW0xNcI7qLcI12Vncfn/VqY6YOIZy/saZBR0ezXvN6g+UYbuIdyVg7AyIFZt3nbrO7/kmOEb2VKzygwklHGEIJHfFgMpH3JSrAzbZIowVHOF7VaJ+KXRFDCFin7hHTOiOsdg+1ij1mML9Z/x/9CP4b7OUcaQm1llDZPSHc6rZMNL3DdB+fW5YfmNgKU35S+7AMtA10nVILzDAk1UV4T2K9Do09JlI6rjOs9UuULlIN2Z0eE8YTlANR6uQcw7lMcdfqYE8tke4rDKc2dDiaS5vVe45VewICNpdXGN11yw8QqH7p27CR1HtN30e0tHXOR3bIwWk/Yb6O5fTaKG6Ri8e5ZCPvdD9HqepVi188nM0iTjJqL58F3ni04ECIhcbyaQWnuTes1Kw4CMwiZDLQkk8Hgz7HkUOf1btQTF/0nhD7ry0n0hAEg2PaDM3V6TjOjf4hEldRmeqERcQF1PfgKb6ZM12rlIIfUqKACczWJSzTV158+47HX36o0cgux6nFlv/DE+sEiRVxgB";

const TRAILING_USER_PLACEHOLDER: &str = "Continue.";

// ===== helper kecil =====

/// `String(x)` ala JS untuk angka (meniru JSON.stringify JS: integer tanpa desimal).
fn number_like_js(v: f64) -> Value {
    if v.fract() == 0.0 && v.is_finite() {
        json!(v as i64)
    } else {
        json!(v)
    }
}

/// Hapus key dari object JSON (no-op untuk tipe lain).
fn remove_key(value: &mut Value, key: &str) {
    if let Some(map) = value.as_object_mut() {
        map.remove(key);
    }
}

/// Truthiness ala JS: null/undefined, `false`, `0`, `""` → falsy; lainnya truthy.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0 && f.is_finite()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Baca key sebagai string.
fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// `{ type, ...rest }` destructuring JS: sisakan map tanpa `key`.
fn without_key(value: &Value, key: &str) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = map.clone();
            out.remove(key);
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `extractTextContent(content, separator)` (`formats/gemini.js`).
fn extract_text_content(content: &Value, separator: &str) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text"))
            .map(|t| match t {
                Value::String(s) => s.clone(),
                other => text_js(other),
            })
            .collect::<Vec<_>>()
            .join(separator),
        _ => String::new(),
    }
}

/// JS `String(value)` untuk nilai non-null; null/undefined → string kosong
/// (pemakaian di sini selalu didahului gate truthiness ala JS).
fn text_js(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// `collapseTextParts` (`concerns/message.js`).
fn collapse_text_parts(parts: &[Value]) -> Value {
    if parts.len() == 1 && parts[0]["type"] == BLOCK_TEXT && parts[0].get("cache_control").is_none() {
        parts[0].get("text").cloned().unwrap_or(Value::Null)
    } else {
        Value::Array(parts.to_vec())
    }
}

/// `encodeDataUri` (`concerns/image.js`).
fn encode_data_uri(mime_type: &str, base64: &str) -> String {
    format!("data:{mime_type};base64,{base64}")
}

/// `parseDataUri` — pola referensi `^data:([^;]+);base64,([\s\S]+)$`; grup 2
/// menuntut minimal satu karakter, jadi payload kosong ditolak.
fn parse_data_uri_loose(url: &Value) -> Option<(String, String)> {
    let s = url.as_str()?;
    let rest = s.strip_prefix("data:")?;
    let (mime, payload) = rest.split_once(";base64,")?;
    if mime.is_empty() || payload.is_empty() {
        return None;
    }
    Some((mime.to_string(), payload.to_string()))
}

/// `safeParseJSON(str, fallback)` (`concerns/json.js`).
fn safe_parse_json(value: &Value, fallback: Value) -> Value {
    match value {
        Value::String(s) => serde_json::from_str(s).unwrap_or(fallback),
        other => other.clone(),
    }
}



// ===== maxTokens.js =====

/// `adjustMaxTokens(body, ceiling)` (`formats/maxTokens.js`).
pub fn adjust_max_tokens(body: &Value, ceiling: f64) -> f64 {
    let mut max_tokens = body
        .get("max_tokens")
        .and_then(Value::as_f64)
        .filter(|v| *v != 0.0)
        .unwrap_or(DEFAULT_MAX_TOKENS as f64);

    let has_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|t| !t.is_empty())
        .unwrap_or(false);
    if has_tools && max_tokens < DEFAULT_MIN_TOKENS as f64 {
        max_tokens = DEFAULT_MIN_TOKENS as f64;
    }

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

/// `looksLikeVisionModel` (`providers/visionPatterns.js`): hanya menyalakan input gambar, tidak
/// pernah mematikan kemampuan yang sudah dideklarasikan.
pub(crate) fn looks_like_vision_model(model: &str) -> bool {
    let id = model.to_ascii_lowercase();
    // Pembuat gambar/video dan model non-chat memakai kata yang sama tapi tidak menerima gambar.
    const NOT_VISION: [&str; 20] = [
        "stable-image", "nanobanana", "imagine", "t2v", "i2v", "flux", "dall", "sdxl", "diffusion",
        "embed", "rerank", "guard", "moderation", "tts", "stt", "whisper", "voice", "speech", "audio",
        "_image",
    ];
    let is_sep = |c: char| matches!(c, '-' | '_' | '/' | ':' | '.');
    let words: Vec<&str> = id.split(is_sep).collect();
    let generator = NOT_VISION.iter().any(|word| match *word {
        // `gen[0-9]_image`
        "_image" => id.match_indices("_image").any(|(i, _)| {
            let before = &id[..i];
            before.ends_with(|c: char| c.is_ascii_digit()) && before[..before.len() - 1].ends_with("gen")
        }),
        word => id.contains(word),
    });
    if generator || words.iter().any(|w| matches!(*w, "image" | "img")) {
        return false;
    }

    const FAMILIES: [&str; 8] =
        ["llava", "pixtral", "internvl", "cogvlm", "minicpm-v", "moondream", "idefics", "fuyu"];
    let family = FAMILIES.iter().any(|name| {
        id.match_indices(name).any(|(i, _)| i == 0 || id[..i].ends_with(is_sep))
    });
    // Akhiran "<angka>v": butuh versi bertitik (glm-4.6v) atau keluarga GLM (glm-5v-turbo).
    let digits_v = |word: &str| {
        word.strip_suffix('v').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let dotted = id.split(|c| matches!(c, '-' | '_' | '/' | ':')).any(|part| {
        let pieces: Vec<&str> = part.split('.').collect();
        pieces.windows(2).any(|w| w[0].ends_with(|c: char| c.is_ascii_digit()) && digits_v(w[1]))
    });
    let glm = id.match_indices("glm-").any(|(i, _)| {
        (i == 0 || id[..i].ends_with(is_sep)) && digits_v(id[i + 4..].split(is_sep).next().unwrap_or(""))
    });
    family
        || dotted
        || glm
        || words
            .iter()
            .any(|w| matches!(*w, "vision" | "vl" | "vlm" | "multimodal" | "omni" | "visual"))
}

// ===== thinking.js maps =====

/// `LEVEL_TO_BUDGET` (`concerns/thinking.js`).
fn level_to_budget(level: &str) -> Option<f64> {
    match level {
        "none" => Some(0.0),
        "minimal" => Some(512.0),
        "low" => Some(1024.0),
        "medium" => Some(8192.0),
        "high" => Some(24576.0),
        "xhigh" => Some(32768.0),
        "max" => Some(128000.0),
        _ => None,
    }
}

/// `budgetToLevel`.
fn budget_to_level(budget: f64) -> Option<&'static str> {
    if budget <= 0.0 {
        return None;
    }
    if budget <= 768.0 {
        Some("minimal")
    } else if budget <= 4096.0 {
        Some("low")
    } else if budget <= 16384.0 {
        Some("medium")
    } else if budget <= 28672.0 {
        Some("high")
    } else if budget <= 80384.0 {
        Some("xhigh")
    } else {
        Some("max")
    }
}

/// `effortToBudget`.
fn effort_to_budget(effort: &str) -> Option<f64> {
    level_to_budget(&effort.to_lowercase())
}

// ===== thinkingUnified.js =====

/// Intent thinking lokal: sama dengan `kiro_constants::ThinkingIntent` tapi
/// memakai f64 untuk budget (referensi memakai Number JS) plus field `display`
/// dari `captureThinking`.
#[derive(Clone, Debug, PartialEq)]
pub struct Intent {
    pub mode: String,
    pub budget: Option<f64>,
    pub level: Option<String>,
    pub display: Option<String>,
}

impl Intent {
    fn none() -> Self {
        Self { mode: "none".into(), budget: None, level: None, display: None }
    }
    fn auto() -> Self {
        Self { mode: "auto".into(), budget: None, level: None, display: None }
    }
    fn level(level: &str) -> Self {
        Self { mode: "level".into(), budget: None, level: Some(level.to_string()), display: None }
    }
    fn budget(budget: f64) -> Self {
        Self { mode: "budget".into(), budget: Some(budget), level: None, display: None }
    }
    fn with_display(mut self, display: Option<String>) -> Self {
        self.display = display;
        self
    }
}

/// `stripThinkingSuffix` (`thinkingUnified.js`): `model(value)` → `model`.
pub fn strip_thinking_suffix(model: &str) -> String {
    // Regex: ^(.*)\([^()]+\)\s*$ — greedy sebelum tanda kurung terakhir.
    let trimmed = model.trim_end();
    let Some(open) = trimmed.rfind('(') else {
        return model.to_string();
    };
    if open == 0 || !trimmed.ends_with(')') {
        return model.to_string();
    }
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    if inner.is_empty() || inner.contains('(') || inner.contains(')') {
        return model.to_string();
    }
    trimmed[..open].trim().to_string()
}

fn effort_string_to_intent(effort: &str) -> Option<Intent> {
    let e = effort.to_lowercase();
    if e.is_empty() {
        return None;
    }
    match e.as_str() {
        "none" | "off" => Some(Intent::none()),
        "auto" => Some(Intent::auto()),
        other => Some(Intent::level(other)),
    }
}

/// `extractThinking` (`thinkingUnified.js`) pada bentuk campuran.
pub fn extract_thinking(body: &Value) -> Option<Intent> {
    if !body.is_object() {
        return None;
    }

    // Claude output_config.effort — prioritas di atas adaptive thinking.
    if let Some(effort) = body
        .pointer("/output_config/effort")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return effort_string_to_intent(effort);
    }

    // OpenAI chat / Responses: reasoning_effort ?? reasoning.effort.
    let openai_effort = body
        .get("reasoning_effort")
        .cloned()
        .or_else(|| {
            body.get("reasoning")
                .filter(|r| r.is_object())
                .and_then(|r| r.get("effort"))
                .cloned()
        });
    if let Some(effort) = openai_effort.and_then(|v| v.as_str().map(str::to_string)) {
        if !effort.is_empty() {
            return effort_string_to_intent(&effort);
        }
    }

    // Claude shape.
    if let Some(thinking) = body.get("thinking").filter(|t| t.is_object()) {
        match thinking.get("type").and_then(Value::as_str) {
            Some("disabled") => return Some(Intent::none()),
            Some("adaptive") | Some("enabled") => {
                if let Some(budget) = thinking
                    .get("budget_tokens")
                    .and_then(Value::as_f64)
                    .filter(|b| *b > 0.0)
                {
                    return Some(Intent::budget(budget));
                }
                return Some(Intent::auto());
            }
            _ => {}
        }
    }

    // Gemini shape.
    let thinking_config = body
        .get("thinkingConfig")
        .or_else(|| body.pointer("/generationConfig/thinkingConfig"))
        .or_else(|| body.pointer("/request/generationConfig/thinkingConfig"))
        .filter(|tc| tc.is_object())
        .cloned();
    if let Some(config) = thinking_config {
        if let Some(level) = config.get("thinkingLevel").and_then(Value::as_str) {
            return Some(Intent::level(&level.to_lowercase()));
        }
        if let Some(budget) = config.get("thinkingBudget").and_then(Value::as_f64) {
            if budget == 0.0 {
                return Some(Intent::none());
            }
            if budget < 0.0 {
                return Some(Intent::auto());
            }
            return Some(Intent::budget(budget));
        }
    }

    // Qwen shape.
    if body.get("enable_thinking") == Some(&json!(false)) {
        return Some(Intent::none());
    }
    if body.get("enable_thinking") == Some(&json!(true)) {
        if let Some(budget) = body.get("thinking_budget").and_then(Value::as_f64) {
            if budget > 0.0 {
                return Some(Intent::budget(budget));
            }
        }
        return Some(Intent::auto());
    }

    None
}

/// `openAIThinkingDisplay` (`thinkingUnified.js` 116-126).
fn openai_thinking_display(body: &Value) -> Option<String> {
    if let Some(reasoning) = body.get("reasoning").filter(|r| r.is_object()) {
        let summary = reasoning.get("summary").and_then(Value::as_str);
        return match summary {
            Some(s) if !s.is_empty() && *s != *"none" => Some("summarized".to_string()),
            _ => None,
        };
    }
    if body.get("reasoning_effort").and_then(Value::as_str).is_some() {
        return Some("summarized".to_string());
    }
    None
}

/// `captureThinking(body)`.
pub fn capture_thinking(body: &Value) -> Option<Intent> {
    let cfg = extract_thinking(body)?;
    if cfg.mode == "none" {
        return Some(cfg);
    }
    Some(cfg.with_display(openai_thinking_display(body)))
}

/// `FORMAT_TO_NATIVE` (`thinkingUnified.js`).
fn format_to_native(target: &str) -> &'static str {
    match target {
        "openai" | "openai-responses" | "openai-response" | "codex" => "openai",
        "claude" => "claude-budget",
        "gemini" | "gemini-cli" | "vertex" | "antigravity" => "gemini-budget",
        "kiro" => "kiro",
        "commandcode" => "commandcode",
        _ => "openai",
    }
}

const NATIVE_ONLY_FORMATS: [&str; 5] =
    ["gemini-level", "gemini-budget", "claude-budget", "claude-adaptive", "kiro"];

/// `resolveFormat` (`thinkingUnified.js` 130-148): transport/provider
/// thinkingFormat → caps.thinkingFormat → FORMAT_TO_NATIVE. Registry claude /
/// anthropic tidak punya thinkingFormat, jadi caps yang menang di fixture.
fn resolve_format(target_format: &str, model: &str, provider: &str) -> String {
    if target_format == "commandcode" {
        return "commandcode".to_string();
    }
    let registry = Registry::global();
    if let Some(entry) = registry.get(provider) {
        // transports[] punya thinkingFormat per format target.
        for transport in &entry.transports {
            if transport.get("format").and_then(Value::as_str) == Some(target_format) {
                if let Some(fmt) = transport.get("thinkingFormat").and_then(Value::as_str) {
                    return fmt.to_string();
                }
            }
        }
        // transport utama (top-level) juga bisa membawa thinkingFormat.
        if let Some(fmt) = entry.transport.get("thinkingFormat").and_then(Value::as_str) {
            return fmt.to_string();
        }
    }
    let caps = get_capabilities_for_model(provider, model);
    let is_openai_wire = target_format == "openai" || target_format == "openai-responses";
    if let Some(fmt) = caps.thinking_format {
        if !(is_openai_wire && NATIVE_ONLY_FORMATS.contains(&fmt)) {
            return fmt.to_string();
        }
    }
    format_to_native(target_format).to_string()
}

/// `toBudget(cfg, range)`.
fn to_budget(cfg: &Intent, range: Option<(f64, f64)>) -> Option<f64> {
    let budget = match cfg.mode.as_str() {
        "budget" => cfg.budget,
        "level" => cfg.level.as_deref().and_then(effort_to_budget),
        "auto" => return Some(-1.0),
        _ => None,
    };
    let mut budget = budget?;
    if !budget.is_finite() {
        return None;
    }
    if let Some((min, max)) = range {
        if budget < min {
            budget = min;
        }
        if budget > max {
            budget = max;
        }
    }
    Some(budget)
}

/// `toLevel(cfg)`.
fn to_level(cfg: &Intent) -> Option<String> {
    match cfg.mode.as_str() {
        "level" => cfg.level.clone(),
        "budget" => Some(budget_to_level(cfg.budget.unwrap_or_default()).unwrap_or("medium").to_string()),
        "auto" => Some("auto".to_string()),
        _ => None,
    }
}

/// `normalizeOpenAILevel(level, supportedLevels)`.
fn normalize_openai_level(level: &str, supported: Option<&[String]>) -> String {
    if level != "max" && level != "ultra" {
        return level.to_string();
    }
    if let Some(levels) = supported {
        if levels.iter().any(|l| l == level) {
            return level.to_string();
        }
        if level == "ultra" && levels.iter().any(|l| l == "max") {
            return "max".to_string();
        }
    }
    "xhigh".to_string()
}

/// `stripAll(body)` (`thinkingUnified.js` 245-259).
fn strip_all(body: &mut Value) {
    let Some(map) = body.as_object_mut() else { return };
    for key in [
        "thinking",
        "reasoning_effort",
        "reasoning",
        "thinkingConfig",
        "enable_thinking",
        "thinking_budget",
        "output_config",
    ] {
        map.remove(key);
    }
    if let Some(gc) = map.get_mut("generationConfig").and_then(Value::as_object_mut) {
        gc.remove("thinkingConfig");
    }
    if let Some(request) = map.get_mut("request").and_then(Value::as_object_mut) {
        if let Some(gc) = request.get_mut("generationConfig").and_then(Value::as_object_mut) {
            gc.remove("thinkingConfig");
        }
    }
    if let Some(params) = map.get_mut("params").and_then(Value::as_object_mut) {
        params.remove("reasoning_effort");
        params.remove("thinking");
    }
}

// ===== gemini thinking helpers (thinkingUnified.js 193-242) =====

/// `GEMINI_LEVEL_OUTPUT_FLOOR`.
const GEMINI_LEVEL_OUTPUT_FLOOR_MINIMAL: f64 = 4096.0;
const GEMINI_LEVEL_OUTPUT_FLOOR_LOW: f64 = 8192.0;
const GEMINI_LEVEL_OUTPUT_FLOOR_MEDIUM: f64 = 16384.0;
const GEMINI_LEVEL_OUTPUT_FLOOR_HIGH: f64 = 65535.0;

/// `geminiBudgetOutputFloor(budget)`.
fn gemini_budget_output_floor(budget: f64) -> f64 {
    if budget == -1.0 || !budget.is_finite() {
        32768.0
    } else if budget <= 1024.0 {
        8192.0
    } else if budget <= 8192.0 {
        16384.0
    } else if budget <= 24576.0 {
        32768.0
    } else {
        65535.0
    }
}

/// `geminiLevelOutputFloor(level)`.
fn gemini_level_output_floor(level: &str) -> f64 {
    match level {
        "minimal" => GEMINI_LEVEL_OUTPUT_FLOOR_MINIMAL,
        "low" => GEMINI_LEVEL_OUTPUT_FLOOR_LOW,
        "medium" => GEMINI_LEVEL_OUTPUT_FLOOR_MEDIUM,
        "high" => GEMINI_LEVEL_OUTPUT_FLOOR_HIGH,
        _ => GEMINI_LEVEL_OUTPUT_FLOOR_HIGH,
    }
}

/// `effortToThinkingLevel` (`concerns/thinking.js` 28-33).
fn effort_to_thinking_level(effort: &str) -> String {
    let e = effort.trim().to_lowercase();
    if e == "none" || e == "off" {
        return "minimal".to_string();
    }
    if e == "max" {
        return "high".to_string();
    }
    e
}

/// `toGeminiThinkingLevel(cfg)`.
fn to_gemini_thinking_level(cfg: &Intent, supported: Option<&[String]>) -> String {
    let raw = match cfg.mode.as_str() {
        "auto" => "high".to_string(),
        _ => to_level(cfg).unwrap_or_else(|| "high".to_string()).to_lowercase(),
    };
    let level = if raw == "ultra" { "max" } else { raw.as_str() };
    let supports = |name: &str| supported.is_some_and(|levels| levels.iter().any(|l| l == name));
    let fallback: &[&str] = match level {
        "max" => &["max", "xhigh", "high"],
        "xhigh" => &["xhigh", "high"],
        other => &[other],
    };
    match fallback.iter().find(|name| supports(name)) {
        Some(name) => name.to_string(),
        None => effort_to_thinking_level(level),
    }
}

/// `getGeminiGenerationConfig(body)`: envelope `request.generationConfig` bila ada,
/// selain itu `generationConfig` top-level; keduanya dijamin object.
fn get_gemini_generation_config(body: &mut Value) -> &mut Value {
    if body.get("request").is_some_and(Value::is_object) {
        let request = body.get_mut("request").unwrap();
        if !request.get("generationConfig").is_some_and(Value::is_object) {
            request
                .as_object_mut()
                .expect("request object")
                .insert("generationConfig".into(), json!({}));
        }
        return request.get_mut("generationConfig").unwrap();
    }
    if !body.get("generationConfig").is_some_and(Value::is_object) {
        body.as_object_mut()
            .expect("body object")
            .insert("generationConfig".into(), json!({}));
    }
    body.get_mut("generationConfig").unwrap()
}

/// `setGeminiThinking(body, tc)`.
fn set_gemini_thinking(body: &mut Value, tc: Value) {
    let gc = get_gemini_generation_config(body);
    gc.as_object_mut()
        .expect("generationConfig object")
        .insert("thinkingConfig".into(), tc);
}

/// `ensureGeminiOutputFloor(body, floor, caps)`: `Number(undefined)` = NaN di JS,
/// jadi maxOutputTokens yang belum di-set selalu dinaikkan ke target.
fn ensure_gemini_output_floor(body: &mut Value, floor: f64, caps: &Capabilities) {
    let cap = caps.max_output as f64;
    let target = floor.min(cap);
    let gc = get_gemini_generation_config(body);
    let current = gc.get("maxOutputTokens").and_then(Value::as_f64);
    if current.is_none_or(|c| c < target) {
        gc.as_object_mut()
            .expect("generationConfig object")
            .insert("maxOutputTokens".into(), number_like_js(target));
    }
}

/// Cabang gemini-level: setGeminiThinking + ensureGeminiOutputFloor.
fn gemini_level_apply(body: &mut Value, level: String, caps: &Capabilities) {
    let include_thoughts = level != "minimal";
    set_gemini_thinking(
        body,
        json!({ "thinkingLevel": level, "includeThoughts": include_thoughts }),
    );
    ensure_gemini_output_floor(body, gemini_level_output_floor(&level), caps);
}

/// `applyFormat`: tulis niat thinking dalam bentuk yang dipahami upstream.
fn apply_format(
    fmt: &str,
    body: &mut Value,
    cfg: &Intent,
    caps: &Capabilities,
    supported_levels: Option<&[String]>,
    display: Option<&str>,
    model: &str,
    keep_budget: bool,
) {
    let none = cfg.mode == "none";
    let can_disable = caps.thinking_can_disable;
    // Model yang tak bisa disable → clamp "none" ke minimal.
    let mut eff: Intent = if none && !can_disable {
        Intent::level("minimal")
    } else {
        cfg.clone()
    };
    // Sebagian endpoint hanya menerima sebagian level.
    if let Some(levels) = supported_levels.filter(|l| caps.thinking_levels.is_some() && !l.is_empty()) {
        let level = to_level(&eff).filter(|_| eff.mode != "none");
        if let Some(level) = level.filter(|level| !levels.contains(level)) {
            eff = Intent::level(match level.as_str() {
                "minimal" => "low",
                "xhigh" | "max" | "ultra" => &levels[levels.len() - 1],
                _ => "high",
            });
        }
    }

    match fmt {
        "openai" => {
            if none && can_disable {
                body.as_object_mut().unwrap().insert("reasoning_effort".into(), json!("none"));
                return;
            }
            if let Some(level) = to_level(&eff) {
                let level = normalize_openai_level(&level, supported_levels);
                body.as_object_mut().unwrap().insert("reasoning_effort".into(), json!(level));
            }
        }
        "openai-responses" => {
            let map = body.as_object_mut().expect("body object");
            // Tanpa `reasoning` = thinking mati; Responses menolak `reasoning_effort`.
            if none && can_disable {
                return;
            }
            if let Some(level) = to_level(&eff) {
                let level = normalize_openai_level(&level, supported_levels);
                map.insert("reasoning".into(), json!({ "effort": level, "summary": "auto" }));
            }
        }
        "zai" => {
            let map = body.as_object_mut().expect("body object");
            if none && can_disable {
                map.insert("enable_thinking".into(), json!(false));
                return;
            }
            map.insert("thinking".into(), json!({ "type": "enabled" }));
            if caps.thinking_effort_supported {
                let effort = match to_level(&eff).as_deref() {
                    Some("low" | "minimal") => "low",
                    Some("high" | "medium") => "high",
                    _ => "max",
                };
                map.insert("reasoning_effort".into(), json!(effort));
            }
        }
        "qwen" => {
            let map = body.as_object_mut().expect("body object");
            map.insert("enable_thinking".into(), json!(!(none && can_disable)));
            if none && can_disable {
                return;
            }
            if let Some(budget) = to_budget(&eff, caps.thinking_range).filter(|b| *b > 0.0) {
                map.insert("thinking_budget".into(), number_like_js(budget));
            }
        }
        "deepseek" => {
            let map = body.as_object_mut().expect("body object");
            if none && can_disable {
                map.insert("thinking".into(), json!({ "type": "disabled" }));
                return;
            }
            // vLLM/SGLang yang dipasang sendiri memvalidasi budget; DeepSeek resmi mengabaikannya.
            let budget = cfg.budget.filter(|b| keep_budget && cfg.mode == "budget" && *b > 0.0);
            map.insert("thinking".into(), match budget {
                Some(budget) => json!({ "type": "enabled", "budget_tokens": number_like_js(budget) }),
                None => json!({ "type": "enabled" }),
            });
            let supports = |level: &str| supported_levels.is_some_and(|l| l.iter().any(|s| s == level));
            let effort = match to_level(&eff).as_deref() {
                Some("xhigh" | "max") if supported_levels.is_none() || supports("max") => "max",
                Some("low" | "minimal") if supports("low") => "low",
                _ => "high",
            };
            map.insert("reasoning_effort".into(), json!(effort));
        }
        "kimi" => {
            let map = body.as_object_mut().expect("body object");
            if none && can_disable {
                map.insert("thinking".into(), json!({ "type": "disabled" }));
                return;
            }
            let effort = match to_level(&eff).as_deref() {
                Some("auto" | "high") => "high",
                Some("minimal" | "low") => "low",
                Some("medium") => "medium",
                Some("xhigh" | "max") => "max",
                _ => return,
            };
            map.insert("reasoning_effort".into(), json!(effort));
        }
        "minimax" => {
            let kind = if none && can_disable { "disabled" } else { "adaptive" };
            body.as_object_mut()
                .expect("body object")
                .insert("thinking".into(), json!({ "type": kind }));
        }
        "hunyuan" => {
            let map = body.as_object_mut().expect("body object");
            if none && can_disable {
                map.insert("thinking".into(), json!({ "type": "disabled" }));
                return;
            }
            let mut thinking = json!({ "type": "enabled" });
            let budget = to_budget(&eff, caps.thinking_range);
            if budget != Some(-1.0) {
                thinking["budget_tokens"] =
                    number_like_js(budget.filter(|b| *b != 0.0).unwrap_or(8192.0));
            }
            map.insert("thinking".into(), thinking);
        }
        "step" => {
            if none && can_disable {
                return;
            }
            if let Some(level) = to_level(&eff) {
                let level = if matches!(level.as_str(), "xhigh" | "max") { "high".into() } else { level };
                body.as_object_mut()
                    .expect("body object")
                    .insert("reasoning_effort".into(), json!(level));
            }
        }
        "nous" => {
            if none && can_disable {
                return;
            }
            let level = if eff.mode == "auto" { Some("medium".into()) } else { to_level(&eff) };
            let mut reasoning = json!({ "enabled": true });
            if let Some(level) = level {
                reasoning["effort"] = json!(level);
            }
            body.as_object_mut()
                .expect("body object")
                .insert("reasoning".into(), reasoning);
        }
        "tokenrouter" => {
            // TokenRouter menolak "none" dan "auto"; tanpa field = default upstream.
            if none || eff.mode == "auto" {
                return;
            }
            if let Some(level) = to_level(&eff) {
                body.as_object_mut()
                    .expect("body object")
                    .insert("reasoning_effort".into(), json!(level));
            }
        }
        "claude-adaptive" => {
            if none && can_disable {
                body.as_object_mut().unwrap().insert("thinking".into(), json!({ "type": "disabled" }));
            } else if can_disable {
                let mut thinking = Map::new();
                thinking.insert("type".into(), json!("adaptive"));
                if let Some(d) = display {
                    thinking.insert("display".into(), json!(d));
                }
                body.as_object_mut().unwrap().insert("thinking".into(), Value::Object(thinking));
            } else if let (Some(d), Some(level)) = (display, to_level(&eff)) {
                if level != "minimal" && model.to_lowercase().contains("claude") {
                    body.as_object_mut().unwrap().insert(
                        "thinking".into(),
                        json!({ "type": "adaptive", "display": d }),
                    );
                }
            }
            if none && can_disable {
                return; // cabang disabled tidak menulis output_config
            }
            let level = to_level(&eff).unwrap_or_default();
            let effort = if level == "auto" {
                "high".to_string()
            } else if level == "minimal" {
                "low".to_string()
            } else if level == "xhigh"
                && !supported_levels.map(|l| l.iter().any(|s| s == "xhigh")).unwrap_or(false)
            {
                "high".to_string()
            } else {
                level
            };
            body.as_object_mut().unwrap().insert("output_config".into(), json!({ "effort": effort }));
        }
        "claude-budget" => {
            if none && can_disable {
                body.as_object_mut().unwrap().insert("thinking".into(), json!({ "type": "disabled" }));
                return;
            }
            let budget = to_budget(&eff, caps.thinking_range);
            let mut thinking = Map::new();
            thinking.insert("type".into(), json!("enabled"));
            if budget != Some(-1.0) {
                let tokens = budget.filter(|b| *b != 0.0).unwrap_or(8192.0);
                thinking.insert("budget_tokens".into(), number_like_js(tokens));
            }
            if let Some(d) = display {
                thinking.insert("display".into(), json!(d));
            }
            body.as_object_mut().unwrap().insert("thinking".into(), Value::Object(thinking));
        }
        "gemini-level" => {
            let level = if none {
                "minimal".to_string()
            } else {
                to_gemini_thinking_level(&eff, supported_levels)
            };
            // Model tanpa tier "minimal" (Gemini 4) menolaknya dengan 400 —
            // clamp ke level terendah yang didukung.
            if let Some(levels) = supported_levels {
                let lowest = levels.iter().find(|l| l.as_str() != "none");
                if !levels.is_empty() && !levels.iter().any(|l| l == &level) {
                    if let Some(lowest) = lowest {
                        return gemini_level_apply(body, lowest.clone(), caps);
                    }
                }
            }
            gemini_level_apply(body, level, caps);
        }
        "gemini-budget" => {
            if none && can_disable {
                set_gemini_thinking(body, json!({ "thinkingBudget": 0, "includeThoughts": false }));
                return;
            }
            let budget = to_budget(&eff, caps.thinking_range).unwrap_or(-1.0);
            set_gemini_thinking(body, json!({ "thinkingBudget": number_like_js(budget), "includeThoughts": true }));
            ensure_gemini_output_floor(body, gemini_budget_output_floor(budget), caps);
        }
        "commandcode" => {
            // CLI native mengirim reasoning_effort di dalam params /alpha/generate.
            if !body.get("params").is_some_and(Value::is_object) {
                body.as_object_mut()
                    .expect("body object")
                    .insert("params".into(), json!({}));
            }
            if none && can_disable {
                if let Some(params) = body.get_mut("params").and_then(Value::as_object_mut) {
                    params.remove("reasoning_effort");
                }
                return;
            }
            let level = to_level(&eff).map(|level| match level.as_str() {
                "auto" => "high".to_string(),
                "minimal" => "low".to_string(),
                _ => level,
            });
            let accepted = ["off", "low", "medium", "high", "xhigh", "max"];
            if let Some(level) = level.filter(|l| accepted.contains(&l.as_str())) {
                body.pointer_mut("/params")
                    .and_then(Value::as_object_mut)
                    .expect("params object")
                    .insert("reasoning_effort".into(), json!(level));
            }
        }
        _ => {}
    }
}

/// `applyThinking(targetFormat, model, body, provider, intent)` — hanya format
/// openai/claude yang di-resolve pasangan ini; format lain diteruskan apa adanya
/// (translate pasangan lain punya jalurnya sendiri).
pub fn apply_thinking(
    target_format: &str,
    model: &str,
    body: &mut Value,
    provider: &str,
    intent: Option<&Intent>,
) {
    if !body.is_object() {
        return;
    }
    let (clean_model, override_kind) = parse_suffix(model);
    let cfg: Option<Intent> = match override_kind {
        Some(SuffixOverride::None) => Some(Intent::none()),
        Some(SuffixOverride::Auto) => Some(Intent::auto()),
        Some(SuffixOverride::Budget(b)) => Some(Intent::budget(b as f64)),
        Some(SuffixOverride::Level(l)) => Some(Intent::level(&l)),
        None => intent.cloned().or_else(|| extract_thinking(body)),
    };
    let caps = get_capabilities_for_model(provider, &clean_model);

    if !caps.reasoning {
        strip_all(body);
        return;
    }
    let Some(cfg) = cfg else { return };

    let fmt = resolve_format(target_format, &clean_model, provider);
    let supported_levels = get_thinking_levels(provider, &clean_model);
    let display = body
        .pointer("/thinking/display")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| intent.and_then(|i| i.display.clone()));
    strip_all(body);
    apply_format(
        &fmt,
        body,
        &cfg,
        &caps,
        supported_levels.as_deref(),
        display.as_deref(),
        &clean_model,
        provider.starts_with("openai-compatible-"),
    );
}

// ===== toolCall.js =====

/// ID tool valid: `^[a-zA-Z0-9_-]+$`.
fn tool_id_ok(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `generateToolCallId(msgIndex, tcIndex, toolName)`.
fn generate_tool_call_id(msg_index: usize, tc_index: usize, tool_name: &str) -> String {
    let name = if tool_name.is_empty() {
        String::new()
    } else {
        let sanitized: String = tool_name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if sanitized.is_empty() {
            String::new()
        } else {
            format!("_{sanitized}")
        }
    };
    format!("call_msg{msg_index}_tc{tc_index}{name}")
}

/// `sanitizeToolId` — JS terima apa pun (koersi String); di Rust hanya string.
fn sanitize_tool_id(id: &Value) -> Option<String> {
    let s = id.as_str()?;
    let sanitized: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized)
    }
}

/// `ensureToolCallIds(body)` — mutasi body di tempat.
pub fn ensure_tool_call_ids(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for (i, msg) in messages.iter_mut().enumerate() {
        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
            if let Some(tool_calls) = msg.get_mut("tool_calls").and_then(Value::as_array_mut) {
                for (j, tc) in tool_calls.iter_mut().enumerate() {
                    let id = tc.get("id").cloned().unwrap_or(Value::Null);
                    // JS: `!tc.id || !TOOL_ID_PATTERN.test(tc.id)` — test memakai
                    // koersi String (id numerik 123 lolos pola).
                    let id_text = text_js(&id);
                    let valid = is_truthy(&id) && tool_id_ok(&id_text);
                    if !valid {
                        let fallback = sanitize_tool_id(&id).unwrap_or_else(|| {
                            let name = tc
                                .pointer("/function/name")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            generate_tool_call_id(i, j, name)
                        });
                        tc.as_object_mut().unwrap().insert("id".into(), json!(fallback));
                    }
                    if tc.get("type").and_then(Value::as_str).is_none() {
                        tc.as_object_mut().unwrap().insert("type".into(), json!("function"));
                    }
                    // JS: `tc.function?.arguments && typeof ... !== "string"` —
                    // truthy DAN bukan string (0/false/""/null dibiarkan).
                    if let Some(fn_obj) = tc.get_mut("function").and_then(Value::as_object_mut) {
                        let needs_stringify = fn_obj
                            .get("arguments")
                            .map(|args| is_truthy(args) && !args.is_string())
                            .unwrap_or(false);
                        if needs_stringify {
                            let serialized =
                                serde_json::to_string(fn_obj.get("arguments").unwrap()).unwrap_or_default();
                            fn_obj.insert("arguments".into(), json!(serialized));
                        }
                    }
                }
            }
        }

        if msg.get("role").and_then(Value::as_str) == Some("tool") {
            if let Some(id) = msg.get("tool_call_id").cloned() {
                // JS: `msg.tool_call_id && !pattern.test(...)` — falsy → dilewati.
                let id_text = text_js(&id);
                if is_truthy(&id) && !tool_id_ok(&id_text) {
                    let fallback = sanitize_tool_id(&id)
                        .unwrap_or_else(|| generate_tool_call_id(i, 0, ""));
                    msg.as_object_mut()
                        .unwrap()
                        .insert("tool_call_id".into(), json!(fallback));
                }
            }
        }

        if let Some(content) = msg.get_mut("content").and_then(Value::as_array_mut) {
            for (k, block) in content.iter_mut().enumerate() {
                let block_type = block.get("type").and_then(Value::as_str).unwrap_or("").to_string();
                if block_type == "tool_use" {
                    if let Some(id) = block.get("id").cloned() {
                        // JS: `block.id && !pattern.test(block.id)` — falsy → dilewati.
                        let id_text = text_js(&id);
                        if is_truthy(&id) && !tool_id_ok(&id_text) {
                            let fallback = sanitize_tool_id(&id).unwrap_or_else(|| {
                                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                                generate_tool_call_id(i, k, name)
                            });
                            block.as_object_mut().unwrap().insert("id".into(), json!(fallback));
                        }
                    }
                }
                if block_type == "tool_result" {
                    if let Some(id) = block.get("tool_use_id").cloned() {
                        // JS: `block.tool_use_id && !pattern.test(...)` — falsy → dilewati.
                        let id_text = text_js(&id);
                        if is_truthy(&id) && !tool_id_ok(&id_text) {
                            let fallback = sanitize_tool_id(&id)
                                .unwrap_or_else(|| generate_tool_call_id(i, k, ""));
                            block
                                .as_object_mut()
                                .unwrap()
                                .insert("tool_use_id".into(), json!(fallback));
                        }
                    }
                }
            }
        }
    }
}

/// `getToolCallIds(msg)`.
fn get_tool_call_ids(msg: &Value) -> Vec<String> {
    if msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return Vec::new();
    }
    let mut ids = Vec::new();
    if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
        for tc in tool_calls {
            // JS `if (tc.id) ids.push(tc.id)` — truthy; push nilai apa pun,
            // tapi di sini cukup string-kan (id sudah disanitasi upstream).
            let id = tc.get("id").cloned().unwrap_or(Value::Null);
            if is_truthy(&id) {
                ids.push(text_js(&id));
            }
        }
    }
    if let Some(content) = msg.get("content").and_then(Value::as_array) {
        for block in content {
            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                let id = block.get("id").cloned().unwrap_or(Value::Null);
                if is_truthy(&id) {
                    ids.push(text_js(&id));
                }
            }
        }
    }
    ids
}

/// `hasToolResults(msg, ids)`.
fn has_tool_results(msg: &Value, ids: &[String]) -> bool {
    if ids.is_empty() {
        return false;
    }
    if msg.get("role").and_then(Value::as_str) == Some("tool") {
        let id = msg.get("tool_call_id").cloned().unwrap_or(Value::Null);
        // JS `msg.tool_call_id && toolCallIds.includes(msg.tool_call_id)`.
        if is_truthy(&id) {
            let id_text = text_js(&id);
            if ids.iter().any(|want| *want == id_text) {
                return true;
            }
        }
    }
    if msg.get("role").and_then(Value::as_str) == Some("user") {
        if let Some(content) = msg.get("content").and_then(Value::as_array) {
            for block in content {
                if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                    let id = block.get("tool_use_id").cloned().unwrap_or(Value::Null);
                    if is_truthy(&id) {
                        let id_text = text_js(&id);
                        if ids.iter().any(|want| *want == id_text) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// `fixMissingToolResponses(body)` — generic (concerns/toolCall.js).
pub fn fix_missing_tool_responses(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let old = messages.clone();
    let mut new_messages: Vec<Value> = Vec::with_capacity(old.len());
    for i in 0..old.len() {
        let msg = &old[i];
        new_messages.push(msg.clone());
        let ids = get_tool_call_ids(msg);
        if ids.is_empty() {
            continue;
        }
        let next = old.get(i + 1);
        let answered = next.map(|n| has_tool_results(n, &ids)).unwrap_or(false);
        if let Some(_) = next {
            if !answered {
                for id in &ids {
                    new_messages.push(json!({ "role": "tool", "tool_call_id": id, "content": "" }));
                }
            }
        }
    }
    body.as_object_mut().unwrap().insert("messages".into(), Value::Array(new_messages));
}

// ===== toolDeduper.js =====

/// `isDeepSeekModel` (`providers/models/helpers.js`).
pub fn is_deepseek_model(model: &str) -> bool {
    let clean = strip_thinking_suffix(model);
    let base = clean.rsplit('/').next().unwrap_or(&clean);
    base.to_lowercase().starts_with("deepseek-")
}

/// `dedupeTools` (`utils/toolDeduper.js`). `clientTool` tidak tersedia di
/// RequestContext, jadi aturan MCP (khusus klien claude) tidak aktif —
/// hanya dedup exact-name untuk model DeepSeek yang berjalan.
pub fn dedupe_tools(tools: &[Value], model: &str) -> (Vec<Value>, Vec<String>) {
    if tools.is_empty() {
        return (tools.to_vec(), Vec::new());
    }
    let get_tool_name = |t: &Value| -> String {
        t.get("name")
            .and_then(Value::as_str)
            .or_else(|| t.pointer("/function/name").and_then(Value::as_str))
            .unwrap_or("")
            .to_string()
    };

    let to_strip: HashSet<String> = HashSet::new();
    let mut to_drop: HashSet<usize> = HashSet::new();

    if is_deepseek_model(model) {
        let mut seen: HashSet<String> = HashSet::new();
        for (i, tool) in tools.iter().enumerate() {
            let name = get_tool_name(tool);
            if name.is_empty() {
                continue;
            }
            if !seen.insert(name.clone()) {
                to_drop.insert(i);
            }
        }
    }

    if to_strip.is_empty() && to_drop.is_empty() {
        return (tools.to_vec(), Vec::new());
    }
    let out: Vec<Value> = tools
        .iter()
        .enumerate()
        .filter(|(i, t)| !to_drop.contains(i) && !to_strip.contains(&get_tool_name(t)))
        .map(|(_, t)| t.clone())
        .collect();
    let mut stripped: Vec<String> = to_drop
        .iter()
        .map(|i| get_tool_name(&tools[*i]))
        .collect();
    stripped.extend(to_strip);
    (out, stripped)
}

/// `stripContinuityFields` (`handlers/chatCore.js` 53-62).
pub fn strip_continuity_fields(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for msg in messages.iter_mut() {
        if let Some(map) = msg.as_object_mut() {
            map.remove("encrypted_content");
            map.remove("reasoning_encrypted_content");
        }
    }
}

// ===== openai-to-claude.js =====

/// `convertToolResultContent` (`openai-to-claude.js` 203-228).
fn convert_tool_result_content(content: &Value) -> Value {
    let Some(parts_src) = content.as_array() else {
        return content.clone();
    };
    let mut parts: Vec<Value> = Vec::new();
    for part in parts_src {
        let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
        if ptype == "text" {
            let text = part.get("text").cloned().unwrap_or(Value::Null);
            let truthy = match &text {
                Value::String(s) => !s.is_empty(),
                Value::Null => false,
                _ => true,
            };
            if truthy {
                parts.push(json!({ "type": "text", "text": text }));
            }
        } else if ptype == "image_url" {
            let url = part.pointer("/image_url/url").cloned().unwrap_or(Value::Null);
            if let Some((mime, data)) = parse_data_uri_loose(&url) {
                parts.push(json!({
                    "type": "image",
                    "source": { "type": "base64", "media_type": mime, "data": data }
                }));
            } else if url.as_str().map(|u| u.starts_with("http://") || u.starts_with("https://")).unwrap_or(false) {
                parts.push(json!({ "type": "image", "source": { "type": "url", "url": url } }));
            }
        } else if ptype == "image" && part.get("source").map(|s| !s.is_null()).unwrap_or(false) {
            parts.push(json!({ "type": "image", "source": part.get("source").cloned().unwrap() }));
        }
    }
    if parts.is_empty() {
        content.clone()
    } else {
        Value::Array(parts)
    }
}

/// Blok `tool_result`. `is_error` selalu ada: sebagian klien Anthropic menolak blok tanpanya.
fn tool_result_block(tool_use_id: Option<&Value>, content: Value, source: &Value) -> Value {
    json!({
        "type": "tool_result",
        "tool_use_id": tool_use_id.cloned().unwrap_or(Value::Null),
        "content": content,
        "is_error": source["is_error"] == true || source["status"] == "error",
    })
}

/// `getContentBlocksFromMessage(msg)` (`openai-to-claude.js` 231-323).
fn get_content_blocks_from_message(msg: &Value) -> Vec<Value> {
    let mut blocks: Vec<Value> = Vec::new();
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("");

    if role == "tool" {
        let content = convert_tool_result_content(msg.get("content").unwrap_or(&Value::Null));
        blocks.push(tool_result_block(msg.get("tool_call_id"), content, msg));
        return blocks;
    }

    if role == "user" {
        match msg.get("content") {
            Some(Value::String(s)) if !s.is_empty() => {
                blocks.push(json!({ "type": "text", "text": s }));
            }
            Some(Value::Array(parts)) => {
                for part in parts {
                    let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                    if ptype == "text" {
                        let truthy = part
                            .get("text")
                            .map(|t| match t {
                                Value::String(s) => !s.is_empty(),
                                Value::Null => false,
                                _ => true,
                            })
                            .unwrap_or(false);
                        if truthy {
                            blocks.push(json!({ "type": "text", "text": part.get("text").cloned().unwrap() }));
                        }
                    } else if ptype == "tool_result" {
                        let content = part.get("content").cloned().unwrap_or(Value::Null);
                        blocks.push(tool_result_block(part.get("tool_use_id"), content, part));
                    } else if ptype == "image_url" {
                        // Kode referensi membaca part.image_url.url tanpa guard;
                        // di Rust akses null-safe (undefined → parseDataUri(null) → null).
                        let url = part.pointer("/image_url/url").cloned().unwrap_or(Value::Null);
                        if let Some((mime, data)) = parse_data_uri_loose(&url) {
                            blocks.push(json!({
                                "type": "image",
                                "source": { "type": "base64", "media_type": mime, "data": data }
                            }));
                        } else if url
                            .as_str()
                            .map(|u| u.starts_with("http://") || u.starts_with("https://"))
                            .unwrap_or(false)
                        {
                            blocks.push(json!({ "type": "image", "source": { "type": "url", "url": url } }));
                        }
                    } else if ptype == "image" && part.get("source").map(|s| !s.is_null()).unwrap_or(false) {
                        blocks.push(json!({ "type": "image", "source": part.get("source").cloned().unwrap() }));
                    } else if ptype == "file" && part.get("file").map(|f| !f.is_null()).unwrap_or(false) {
                        let file_data = part.pointer("/file/file_data").cloned().unwrap_or(Value::Null);
                        if let Some((mime, data)) = parse_data_uri_loose(&file_data) {
                            if mime == "application/pdf" {
                                blocks.push(json!({
                                    "type": "document",
                                    "source": { "type": "base64", "media_type": mime, "data": data }
                                }));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        return blocks;
    }

    if role == "assistant" {
        if let Some(Value::Array(parts)) = msg.get("content") {
            for part in parts {
                let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                if ptype == "text" {
                    let truthy = part
                        .get("text")
                        .map(|t| match t {
                            Value::String(s) => !s.is_empty(),
                            Value::Null => false,
                            _ => true,
                        })
                        .unwrap_or(false);
                    if truthy {
                        blocks.push(json!({ "type": "text", "text": part.get("text").cloned().unwrap() }));
                    }
                } else if ptype == "tool_use" {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": part.get("id").cloned().unwrap_or(Value::Null),
                        "name": part.get("name").cloned().unwrap_or(Value::Null),
                        "input": part.get("input").cloned().unwrap_or(Value::Null),
                    }));
                } else if ptype == "thinking" {
                    blocks.push(without_key(part, "cache_control"));
                }
            }
        } else if let Some(content) = msg.get("content").filter(|c| !c.is_null()) {
            let text = match content {
                Value::String(s) => s.clone(),
                other => extract_text_content(other, "\n"),
            };
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
        }

        if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
            for tc in tool_calls {
                if tc.get("type").and_then(Value::as_str) == Some("function") {
                    // CLAUDE_OAUTH_TOOL_PREFIX = "" (perilaku Claude Code asli).
                    // `name: CLAUDE_OAUTH_TOOL_PREFIX + tc.function.name` —
                    // name hilang/undefined → `"" + undefined` = "undefined".
                    let name_raw = tc.pointer("/function/name");
                    let name = match name_raw {
                        Some(Value::String(s)) => json!(s.clone()),
                        Some(other) if other.is_null() => json!("undefined"),
                        _ => json!("undefined"),
                    };
                    let arguments = tc.pointer("/function/arguments").cloned().unwrap_or(Value::Null);
                    let parsed_input = safe_parse_json(&arguments, arguments.clone());
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.get("id").cloned().unwrap_or(Value::Null),
                        "name": name,
                        "input": parsed_input,
                    }));
                }
            }
        }
    }

    blocks
}

/// `convertOpenAIToolChoice` (`openai-to-claude.js` 331-355).
fn convert_openai_tool_choice(choice: &Value) -> Value {
    if choice.is_null() {
        return json!({ "type": "auto" });
    }
    if let Some(s) = choice.as_str() {
        return if s == "required" {
            json!({ "type": "any" })
        } else {
            json!({ "type": "auto" })
        };
    }
    if choice.is_object() {
        if let Some(name) = choice.pointer("/function/name").filter(|n| !n.is_null()) {
            return json!({ "type": "tool", "name": name });
        }
        let ctype = choice.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(ctype, "auto" | "any" | "tool" | "none") {
            return choice.clone();
        }
    }
    json!({ "type": "auto" })
}

/// `openaiToClaudeRequest(model, body, stream)` (`request/openai-to-claude.js`).
pub fn openai_to_claude_request(model: &str, body: &Value, stream: bool) -> Value {
    let model_ceiling = get_capabilities_for_model("", model).max_output;
    let ceiling = if model_ceiling > 0 { model_ceiling as f64 } else { DEFAULT_MAX_TOKENS as f64 };
    let mut result = Map::new();
    result.insert("model".into(), json!(model));
    result.insert("max_tokens".into(), number_like_js(adjust_max_tokens(body, ceiling)));
    result.insert("stream".into(), json!(stream));

    if let Some(temp) = body.get("temperature") {
        // JS `!== undefined`: null tetap lolos.
        result.insert("temperature".into(), temp.clone());
    }

    let mut messages: Vec<Value> = Vec::new();
    let mut system_parts: Vec<String> = Vec::new();

    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        for msg in msgs {
            if msg.get("role").and_then(Value::as_str) == Some("system") {
                let texts: Vec<&str> = match &msg["content"] {
                    Value::String(text) => vec![text],
                    Value::Array(parts) => parts
                        .iter()
                        .filter(|p| p["type"] == "text")
                        .filter_map(|p| p["text"].as_str())
                        .collect(),
                    _ => vec![],
                };
                system_parts.extend(
                    texts.into_iter().map(strip_anthropic_billing_header).filter(|t| !t.is_empty()),
                );
            }
        }

        let non_system: Vec<&Value> = msgs
            .iter()
            .filter(|m| m.get("role").and_then(Value::as_str) != Some("system"))
            .collect();

        let mut current_role: Option<String> = None;
        let mut current_parts: Vec<Value> = Vec::new();

        let flush = |current_role: &mut Option<String>, current_parts: &mut Vec<Value>, messages: &mut Vec<Value>| {
            if current_role.is_some() && !current_parts.is_empty() {
                messages.push(json!({ "role": current_role.clone().unwrap(), "content": current_parts.clone() }));
                current_parts.clear();
            }
        };

        for msg in &non_system {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            let new_role = if role == "user" || role == "tool" { "user" } else { "assistant" };
            let blocks = get_content_blocks_from_message(msg);
            let has_tool_use = blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"));
            let has_tool_result = blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"));

            if has_tool_result {
                let tool_result_blocks: Vec<Value> = blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                    .cloned()
                    .collect();
                let other_blocks: Vec<Value> = blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) != Some("tool_result"))
                    .cloned()
                    .collect();

                flush(&mut current_role, &mut current_parts, &mut messages);

                if !tool_result_blocks.is_empty() {
                    messages.push(json!({ "role": "user", "content": tool_result_blocks }));
                }

                if !other_blocks.is_empty() {
                    current_role = Some(new_role.to_string());
                    current_parts.extend(other_blocks);
                }
                continue;
            }

            if current_role.as_deref() != Some(new_role) {
                flush(&mut current_role, &mut current_parts, &mut messages);
                current_role = Some(new_role.to_string());
            }

            current_parts.extend(blocks);

            if has_tool_use {
                flush(&mut current_role, &mut current_parts, &mut messages);
            }
        }
        flush(&mut current_role, &mut current_parts, &mut messages);

        // cache_control 5m di blok valid terakhir dari pesan assistant terakhir.
        for message in messages.iter_mut().rev() {
            if message.get("role").and_then(Value::as_str) == Some("assistant") {
                if let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) {
                    if !content.is_empty() {
                        const VALID: [&str; 4] = ["text", "tool_use", "tool_result", "image"];
                        for block in content.iter_mut().rev() {
                            if VALID.contains(&block.get("type").and_then(Value::as_str).unwrap_or("")) {
                                block.as_object_mut().unwrap().insert(
                                    "cache_control".into(),
                                    json!({ "type": "ephemeral" }),
                                );
                                break;
                            }
                        }
                    }
                }
                break;
            }
        }
    }

    // Referensi: `result.messages = []` sebelum guard — kunci "messages" selalu ada
    // walau body.messages bukan array.
    result.insert("messages".into(), Value::Array(messages));

    // response_format → instruksi JSON di system.
    if let Some(response_format) = body.get("response_format").filter(|rf| rf.is_object()) {
        let rtype = response_format.get("type").and_then(Value::as_str).unwrap_or("");
        if rtype == "json_schema" {
            if let Some(schema) = response_format.pointer("/json_schema/schema").filter(|s| !s.is_null()) {
                let schema_json = serde_json::to_string_pretty(schema).unwrap_or_default();
                system_parts.push(format!(
                    "You must respond with valid JSON that strictly follows this JSON schema:\n```json\n{schema_json}\n```\nRespond ONLY with the JSON object, no other text."
                ));
            }
        } else if rtype == "json_object" {
            system_parts.push("You must respond with valid JSON. Respond ONLY with a JSON object, no other text.".to_string());
        }
    }

    let claude_code_prompt = json!({
        "type": "text",
        "text": crate::config::runtime_config::CLAUDE_SYSTEM_PROMPT,
    });
    if !system_parts.is_empty() {
        let system_text = system_parts.join("\n");
        result.insert(
            "system".into(),
            json!([
                claude_code_prompt,
                { "type": "text", "text": system_text, "cache_control": { "type": "ephemeral", "ttl": "1h" } }
            ]),
        );
    } else {
        result.insert("system".into(), json!([claude_code_prompt]));
    }

    // Tools.
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let mut converted: Vec<Value> = Vec::new();
        for tool in tools {
            let tool_type = tool.get("type").and_then(Value::as_str).unwrap_or("");
            if !tool_type.is_empty() && tool_type != "function" {
                converted.push(tool.clone());
                continue;
            }
            let tool_data = tool
                .get("function")
                .filter(|f| !f.is_null())
                .unwrap_or(tool);
            // JS `"" + name` — name hilang → string "undefined".
            let original_name = tool_data.get("name").cloned().unwrap_or(Value::Null);
            let original_name = match original_name {
                Value::Null => json!("undefined"),
                other => other,
            };
            // JS `description || ""` — falsy chain ("" / false / 0 ikut "").
            let description = match tool_data.get("description") {
                Some(d) if is_truthy(d) => d.clone(),
                _ => json!(""),
            };
            // JS `parameters || input_schema || default` — falsy chain.
            let input_schema = tool_data
                .get("parameters")
                .filter(|p| is_truthy(p))
                .or_else(|| tool_data.get("input_schema").filter(|p| is_truthy(p)))
                .unwrap_or(&json!({ "type": "object", "properties": {}, "required": [] }))
                .clone();
            converted.push(json!({
                "name": original_name,
                "description": description,
                "input_schema": input_schema,
            }));
        }
        if !converted.is_empty() {
            if let Some(last) = converted.last_mut() {
                last.as_object_mut().unwrap().insert(
                    "cache_control".into(),
                    json!({ "type": "ephemeral", "ttl": "1h" }),
                );
            }
        }
        result.insert("tools".into(), Value::Array(converted));
    }

    if let Some(choice) = body.get("tool_choice").filter(|c| is_truthy(c)) {
        result.insert("tool_choice".into(), convert_openai_tool_choice(choice));
    }

    Value::Object(result)
}

// ===== claude-to-openai.js =====

/// `stripAnthropicBillingHeader` (`claude-to-openai.js` 8-11).
fn strip_anthropic_billing_header(text: &str) -> String {
    // Regex: /^x-anthropic-billing-header:[^\n]*(?:\r?\n)?/i
    const HEADER: &str = "x-anthropic-billing-header:";
    if let Some(rest) = text
        .get(..HEADER.len())
        .filter(|start| start.eq_ignore_ascii_case(HEADER))
        .map(|_| &text[HEADER.len()..])
    {
        // [^\n]* — sampai akhir baris pertama; (?:\r?\n)? ikut termakan.
        let line_end = rest.find('\n');
        return match line_end {
            Some(i) => rest[i + 1..].to_string(),
            None => String::new(),
        };
    }
    text.to_string()
}

/// `systemReminderText` (`claude-to-openai.js` 134-141).
fn system_reminder_text(content: &Value) -> String {
    let parts: Vec<String> = match content {
        Value::Array(items) => items
            .iter()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .map(str::to_string)
            .collect(),
        Value::String(s) => vec![s.clone()],
        _ => vec![String::new()],
    };
    let text = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n");
    if text.trim().is_empty() {
        return String::new();
    }
    format!("<instructions>\n{text}\n</instructions>")
}

/// `convertClaudeMessage` (`claude-to-openai.js` 144-270) — mengembalikan
/// `None` (null), satu pesan, atau beberapa pesan (tool results).
fn convert_claude_message(msg: &Value, keep_cache: bool) -> Option<Vec<Value>> {
    // Bare object content → array satu blok.
    let mut msg = msg.clone();
    if let Some(content) = msg.get("content").cloned() {
        if content.is_object() {
            msg.as_object_mut().unwrap().insert("content".into(), json!([content]));
        }
    }

    let role_raw = msg.get("role").and_then(Value::as_str).unwrap_or("");
    if role_raw == "system" {
        let text = system_reminder_text(msg.get("content").unwrap_or(&Value::Null));
        return if text.is_empty() {
            None
        } else {
            Some(vec![json!({ "role": "user", "content": text })])
        };
    }

    let role = if role_raw == "user" || role_raw == "tool" { "user" } else { "assistant" };

    match msg.get("content") {
        Some(Value::String(s)) => Some(vec![json!({ "role": role, "content": s })]),
        Some(Value::Array(blocks)) => {
            let mut parts: Vec<Value> = Vec::new();
            let mut tool_calls: Vec<Value> = Vec::new();
            let mut tool_results: Vec<Value> = Vec::new();

            for block in blocks {
                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                match btype {
                    "text" => {
                        let mut part = json!({ "type": "text", "text": block["text"] });
                        if let Some(cache) = block.get("cache_control").filter(|c| keep_cache && !c.is_null()) {
                            part["cache_control"] = cache.clone();
                        }
                        parts.push(part);
                    }
                    "image" => {
                        if block.pointer("/source/type").and_then(Value::as_str) == Some("base64") {
                            let media_type = block.pointer("/source/media_type").and_then(Value::as_str).unwrap_or("");
                            let data = block.pointer("/source/data").and_then(Value::as_str).unwrap_or("");
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": encode_data_uri(media_type, data) }
                            }));
                        }
                    }
                    "tool_use" => {
                        tool_calls.push(json!({
                            "id": block.get("id").cloned().unwrap_or(Value::Null),
                            "type": "function",
                            "function": {
                                "name": block.get("name").cloned().unwrap_or(Value::Null),
                                "arguments": serde_json::to_string(
                                    block.get("input").filter(|i| !i.is_null()).unwrap_or(&json!({}))
                                ).unwrap_or_else(|_| "{}".to_string()),
                            }
                        }));
                    }
                    "tool_result" => {
                        let mut result_content = String::new();
                        let mut result_images: Vec<Value> = Vec::new();
                        match block.get("content") {
                            Some(Value::String(s)) => result_content = s.clone(),
                            Some(Value::Array(items)) => {
                                for c in items {
                                    if c.get("type").and_then(Value::as_str) == Some("image")
                                        && c.pointer("/source/type").and_then(Value::as_str) == Some("base64")
                                    {
                                        let media_type = c.pointer("/source/media_type").and_then(Value::as_str).unwrap_or("");
                                        let data = c.pointer("/source/data").and_then(Value::as_str).unwrap_or("");
                                        result_images.push(json!({
                                            "type": "image_url",
                                            "image_url": { "url": encode_data_uri(media_type, data) }
                                        }));
                                    }
                                }
                                let text_only: Vec<&Value> = items
                                    .iter()
                                    .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
                                    .collect();
                                let joined = text_only
                                    .iter()
                                    .filter_map(|c| c.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                result_content = if !joined.is_empty() {
                                    joined
                                } else if result_images.is_empty() {
                                    serde_json::to_string(&block.get("content").cloned().unwrap_or(Value::Null)).unwrap_or_default()
                                } else {
                                    String::new()
                                };
                            }
                            Some(other) if !other.is_null() => {
                                result_content = serde_json::to_string(other).unwrap_or_default();
                            }
                            _ => {}
                        }

                        tool_results.push(json!({
                            "role": "tool",
                            "tool_call_id": block.get("tool_use_id").cloned().unwrap_or(Value::Null),
                            "content": result_content,
                        }));
                        if !result_images.is_empty() {
                            parts.push(json!({
                                "type": "text",
                                "text": format!("[Image from tool result {}]",
                                    block.get("tool_use_id").and_then(Value::as_str).unwrap_or("")),
                            }));
                            parts.extend(result_images);
                        }
                    }
                    _ => {}
                }
            }

            if !tool_results.is_empty() {
                if !parts.is_empty() {
                    let mut out = tool_results;
                    out.push(json!({ "role": "user", "content": collapse_text_parts(&parts) }));
                    return Some(out);
                }
                return Some(tool_results);
            }

            if !tool_calls.is_empty() {
                let mut out = Map::new();
                out.insert("role".into(), json!("assistant"));
                if !parts.is_empty() {
                    out.insert("content".into(), collapse_text_parts(&parts));
                }
                out.insert("tool_calls".into(), Value::Array(tool_calls));
                return Some(vec![Value::Object(out)]);
            }

            if !parts.is_empty() {
                return Some(vec![json!({ "role": role, "content": collapse_text_parts(&parts) })]);
            }
            if blocks.is_empty() {
                return Some(vec![json!({ "role": role, "content": "" })]);
            }
            None
        }
        _ => None,
    }
}

/// `convertToolChoice` (`claude-to-openai.js` 273-283).
fn convert_claude_tool_choice(choice: &Value) -> Value {
    if choice.is_null() {
        return json!("auto");
    }
    if let Some(s) = choice.as_str() {
        return json!(s);
    }
    match choice.get("type").and_then(Value::as_str) {
        Some("auto") => json!("auto"),
        Some("any") => json!("required"),
        Some("tool") => json!({ "type": "function", "function": { "name": choice.get("name").cloned().unwrap_or(Value::Null) } }),
        _ => json!("auto"),
    }
}

/// `fixMissingToolResponsesOpenAI` (`claude-to-openai.js` 97-130).
fn fix_missing_tool_responses_openai(messages: &mut Vec<Value>) {
    let mut i = 0usize;
    while i < messages.len() {
        let msg = &messages[i];
        let tool_call_ids: Vec<String> = msg
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|tcs| {
                tcs.iter()
                    .filter_map(|tc| tc.get("id").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        if msg.get("role").and_then(Value::as_str) == Some("assistant") && !tool_call_ids.is_empty() {
            let mut responded: HashSet<String> = HashSet::new();
            let mut insert_position = i + 1;
            for j in i + 1..messages.len() {
                let next = &messages[j];
                if next.get("role").and_then(Value::as_str) == Some("tool")
                    && next.get("tool_call_id").and_then(Value::as_str).is_some()
                {
                    responded.insert(next.get("tool_call_id").and_then(Value::as_str).unwrap().to_string());
                    insert_position = j + 1;
                } else {
                    break;
                }
            }

            let missing: Vec<String> = tool_call_ids
                .iter()
                .filter(|id| !responded.contains(*id))
                .cloned()
                .collect();

            if !missing.is_empty() {
                let responses: Vec<Value> = missing
                    .iter()
                    .map(|id| json!({ "role": "tool", "tool_call_id": id, "content": "[No response received]" }))
                    .collect();
                let count = responses.len();
                for (offset, response) in responses.into_iter().enumerate() {
                    messages.insert(insert_position + offset, response);
                }
                i = insert_position + count - 1;
            }
        }
        i += 1;
    }
}

/// System dengan `cache_control`-nya, atau `None` bila tidak ada batas cache yang perlu dijaga.
fn cached_system_parts(blocks: &[Value]) -> Option<Vec<Value>> {
    let mut parts: Vec<Value> = Vec::new();
    for block in blocks {
        let text = strip_anthropic_billing_header(block["text"].as_str().unwrap_or(""));
        let cache = block.get("cache_control").filter(|c| !c.is_null());
        if !text.is_empty() {
            parts.push(json!({ "type": "text", "text": text }));
        }
        // Batas cache pada blok yang isinya hanya header tagihan pindah ke blok sebelumnya.
        if let (Some(cache), Some(last)) = (cache, parts.last_mut()) {
            last["cache_control"] = cache.clone();
        }
    }
    parts.iter().any(|p| p.get("cache_control").is_some()).then_some(parts)
}

/// Provider yang memahami `cache_control` di wire OpenAI.
fn preserves_cache_control(provider: &str) -> bool {
    Registry::global()
        .get(provider)
        .and_then(|entry| {
            entry
                .transport
                .pointer("/quirks/preserveCacheControl")
                .or_else(|| entry.quirks.pointer("/preserveCacheControl"))
        })
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// `claudeToOpenAIRequest(model, body, stream)` (`request/claude-to-openai.js`).
pub fn claude_to_openai_request(model: &str, body: &Value, stream: bool) -> Value {
    claude_to_openai_request_with(model, body, stream, DEFAULT_MAX_TOKENS as f64, false)
}

/// Batas output asli model, atau batas umum bila tidak diketahui.
fn output_limit(provider: &str, model: &str) -> f64 {
    match get_capabilities_for_model(provider, model).max_output {
        0 => DEFAULT_MAX_TOKENS as f64,
        limit => limit as f64,
    }
}

/// Versi lengkap: `max_output` adalah batas output asli model, `keep_cache` untuk provider yang
/// memahami `cache_control` di wire OpenAI.
fn claude_to_openai_request_with(
    model: &str,
    body: &Value,
    stream: bool,
    max_output: f64,
    keep_cache: bool,
) -> Value {
    let mut result = Map::new();
    result.insert("model".into(), json!(model));
    result.insert("messages".into(), json!([]));
    result.insert("stream".into(), json!(stream));

    // JS `if (body.max_tokens)` — truthy (0/null hilang).
    if body.get("max_tokens").map(is_truthy).unwrap_or(false) {
        let value = adjust_max_tokens(body, max_output);
        result.insert("max_tokens".into(), number_like_js(value));
    }

    if let Some(temp) = body.get("temperature") {
        // JS `!== undefined`: null tetap lolos.
        result.insert("temperature".into(), temp.clone());
    }

    let mut messages: Vec<Value> = Vec::new();

    if let Some(system) = body.get("system").filter(|s| !s.is_null()) {
        let system_content = match system {
            Value::Array(blocks) => blocks
                .iter()
                .filter_map(|s| s.get("text").and_then(Value::as_str))
                .map(|t| strip_anthropic_billing_header(t))
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            Value::String(s) => strip_anthropic_billing_header(s),
            _ => String::new(),
        };
        let cached = system.as_array().filter(|_| keep_cache).and_then(|b| cached_system_parts(b));
        if let Some(parts) = cached {
            messages.push(json!({ "role": "system", "content": parts }));
        } else if !system_content.is_empty() {
            messages.push(json!({ "role": "system", "content": system_content }));
        }
    }

    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        for msg in msgs {
            if let Some(converted) = convert_claude_message(msg, keep_cache) {
                messages.extend(converted);
            }
        }
    }

    fix_missing_tool_responses_openai(&mut messages);
    result.insert("messages".into(), Value::Array(messages));

    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let converted: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.get("name").cloned().unwrap_or(Value::Null),
                        // JS `String(tool.description || "")` — falsy chain.
                        "description": match tool.get("description").filter(|d| is_truthy(d)) {
                            Some(d) => text_js(d),
                            None => String::new(),
                        },
                        // JS `tool.input_schema || default` — falsy chain.
                        "parameters": tool.get("input_schema").filter(|p| is_truthy(p)).unwrap_or(&json!({ "type": "object", "properties": {} })),
                    }
                })
            })
            .collect();
        result.insert("tools".into(), Value::Array(converted));
    }

    if let Some(choice) = body.get("tool_choice").filter(|c| is_truthy(c)) {
        result.insert("tool_choice".into(), convert_claude_tool_choice(choice));
    }

    if let Some(effort) = body.get("reasoning_effort").filter(|e| !e.is_null()) {
        result.insert("reasoning_effort".into(), effort.clone());
    } else if let Some(effort) = body
        .pointer("/output_config/effort")
        .or_else(|| body.pointer("/reasoning/effort"))
        .filter(|e| !e.is_null())
    {
        result.insert("reasoning_effort".into(), effort.clone());
    }

    if let Some(reasoning) = body.get("reasoning").filter(|r| !r.is_null()) {
        result.insert("reasoning".into(), reasoning.clone());
    }

    Value::Object(result)
}

// ===== formats/openai.js (filterToOpenAIFormat) =====

/// `filterToOpenAIFormat(body, { preserveCacheControl })` (`formats/openai.js`).
pub fn filter_to_openai_format(body: &mut Value, preserve_cache_control: bool) {
    let keep_cache = preserve_cache_control;
    let strip_block = |block: &Value| -> Value {
        let mut rest = without_key(block, "signature");
        rest = without_key(&rest, "cache_control");
        if keep_cache {
            if let Some(cc) = block.get("cache_control").filter(|c| !c.is_null()) {
                rest.as_object_mut().unwrap().insert("cache_control".into(), cc.clone());
            }
        }
        rest
    };

    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };

    for msg in messages.iter_mut() {
        if msg.get("role").and_then(Value::as_str) == Some("developer") {
            msg.as_object_mut().unwrap().insert("role".into(), json!("system"));
        }
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "tool" {
            continue;
        }
        if role == "assistant" && msg.get("tool_calls").is_some() {
            continue;
        }
        match msg.get("content") {
            Some(Value::String(_)) => continue,
            Some(Value::Array(content)) => {
                let mut filtered: Vec<Value> = Vec::new();
                for block in content {
                    let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                    if btype == "thinking" || btype == "redacted_thinking" {
                        continue;
                    }
                    if VALID_OPENAI_CONTENT_TYPES.contains(&btype) {
                        filtered.push(strip_block(block));
                    } else if btype == "tool_use" {
                        continue;
                    } else if btype == "tool_result" {
                        filtered.push(strip_block(block));
                    }
                }
                if filtered.is_empty() {
                    filtered.push(json!({ "type": "text", "text": "" }));
                }
                msg.as_object_mut().unwrap().insert("content".into(), Value::Array(filtered));
            }
            _ => {}
        }
    }

    // Filter pesan yang isinya hanya teks kosong (role tool selalu dipertahankan).
    let filtered_msgs: Vec<Value> = messages
        .iter()
        .filter(|msg| {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            if role == "tool" {
                return true;
            }
            if role == "assistant" && msg.get("tool_calls").is_some() {
                return true;
            }
            match msg.get("content") {
                Some(Value::String(s)) => !s.trim().is_empty(),
                Some(Value::Array(content)) => content.iter().any(|b| {
                    let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
                    (btype == "text"
                        && b.get("text").and_then(Value::as_str).map(|t| !t.trim().is_empty()).unwrap_or(false))
                        || btype != "text"
                }),
                _ => true,
            }
        })
        .cloned()
        .collect();
    *messages = filtered_msgs;

    // Tools array kosong dihapus.
    let empty_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|t| t.is_empty())
        .unwrap_or(false);
    if empty_tools {
        remove_key(body, "tools");
    }

    // Normalisasi tools ke bentuk OpenAI.
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        if !tools.is_empty() {
            let mut out: Vec<Value> = Vec::new();
            for tool in tools.iter() {
                if tool.get("type").and_then(Value::as_str) == Some("function") && tool.get("function").is_some() {
                    out.push(tool.clone());
                } else if tool.get("name").is_some()
                    && (tool.get("input_schema").is_some() || tool.get("description").is_some())
                {
                    let description = tool
                        .get("description")
                        .filter(|d| !d.is_null())
                        .map(text_js)
                        .unwrap_or_default();
                    out.push(json!({
                        "type": "function",
                        "function": {
                            "name": tool.get("name").cloned().unwrap_or(Value::Null),
                            "description": description,
                            "parameters": tool.get("input_schema").filter(|p| !p.is_null()).unwrap_or(&json!({ "type": "object", "properties": {} })),
                        }
                    }));
                } else if let Some(decls) = tool.get("functionDeclarations").and_then(Value::as_array) {
                    for decl in decls {
                        out.push(json!({
                            "type": "function",
                            "function": {
                                "name": decl.get("name").cloned().unwrap_or(Value::Null),
                                "description": decl.get("description").filter(|d| !d.is_null()).map(text_js).unwrap_or_default(),
                                "parameters": decl.get("parameters").filter(|p| !p.is_null()).unwrap_or(&json!({ "type": "object", "properties": {} })),
                            }
                        }));
                    }
                } else {
                    out.push(tool.clone());
                }
            }
            drop(std::mem::replace(tools, out));
        }
    }

    // tool_choice object → bentuk OpenAI.
    if let Some(choice) = body.get_mut("tool_choice") {
        if choice.is_object() {
            let ctype = choice.get("type").and_then(Value::as_str).unwrap_or("").to_string();
            match ctype.as_str() {
                "auto" => *choice = json!("auto"),
                "any" => *choice = json!("required"),
                "tool" => {
                    if let Some(name) = choice.get("name").cloned() {
                        *choice = json!({ "type": "function", "function": { "name": name } });
                    }
                }
                _ => {}
            }
        }
    }
}

// ===== formats/claude.js (prepareClaudeRequest dkk) =====

/// `lastCacheableToolIndex` (`formats/claude.js`).
fn last_cacheable_tool_index(tools: &[Value]) -> i64 {
    for (i, tool) in tools.iter().enumerate().rev() {
        if tool.get("defer_loading").and_then(Value::as_bool) != Some(true) {
            return i as i64;
        }
    }
    -1
}

fn is_contentful_block(block: &Value) -> bool {
    let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
    if btype == "text" {
        return block
            .get("text")
            .and_then(Value::as_str)
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false);
    }
    matches!(
        btype,
        "tool_use" | "tool_result" | "image" | "document" | "container_upload"
    )
}

/// `hasValidContent(msg)`.
fn has_valid_content(msg: &Value) -> bool {
    match msg.get("content") {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(content) if content.is_object() => is_contentful_block(content),
        Some(Value::Array(items)) => items.iter().any(is_contentful_block),
        _ => false,
    }
}

/// `normalizeMessageContent(msg)` — bare object content → array satu blok.
fn normalize_message_content(msg: &mut Value) {
    let content = msg.get("content").cloned();
    if let Some(content) = content {
        if content.is_object() {
            let mut block = content;
            remove_key(&mut block, "cache_control");
            msg.as_object_mut().unwrap().insert("content".into(), json!([block]));
        }
    }
}

/// `countCacheControlBlocks(body)`.
fn count_cache_control_blocks(body: &Value) -> usize {
    let mut n = 0usize;
    if let Some(system) = body.get("system").and_then(Value::as_array) {
        n += system.iter().filter(|b| b.get("cache_control").is_some()).count();
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        n += tools.iter().filter(|t| t.get("cache_control").is_some()).count();
    }
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for msg in messages {
            match msg.get("content") {
                Some(Value::Array(blocks)) => {
                    n += blocks.iter().filter(|b| b.get("cache_control").is_some()).count();
                }
                Some(content) if content.is_object() && content.get("cache_control").is_some() => {
                    n += 1;
                }
                _ => {}
            }
        }
    }
    n
}


/// `fixToolUseOrdering(messages)` (`formats/claude.js` 116-170).
fn fix_tool_use_ordering(messages: Vec<Value>) -> Vec<Value> {
    if messages.len() <= 1 {
        return messages;
    }

    // Pass 1: assistant dengan tool_use — buang teks SETELAH tool_use.
    let mut pass1: Vec<Value> = Vec::new();
    for msg in messages {
        let mut msg = msg;
        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
            if let Some(content) = msg.get("content").and_then(Value::as_array).cloned() {
                let has_tool_use = content
                    .iter()
                    .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"));
                if has_tool_use {
                    let mut new_content: Vec<Value> = Vec::new();
                    let mut found_tool_use = false;
                    for block in content {
                        let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                        if btype == "tool_use" {
                            found_tool_use = true;
                            new_content.push(block);
                        } else if btype == "thinking" || btype == "redacted_thinking" {
                            new_content.push(block);
                        } else if !found_tool_use {
                            new_content.push(block);
                        }
                    }
                    msg.as_object_mut().unwrap().insert("content".into(), Value::Array(new_content));
                }
            }
        }
        pass1.push(msg);
    }

    // Pass 2: gabung pesan berurutan ber-role sama; tool_result di depan.
    let mut merged: Vec<Value> = Vec::new();
    for msg in pass1 {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("").to_string();
        let same_prev = merged
            .last()
            .map(|last| last.get("role").and_then(Value::as_str) == Some(&role))
            .unwrap_or(false);
        if same_prev {            let last = merged.last_mut().unwrap();
            let last_content = match last.get("content") {
                Some(Value::Array(a)) => a.clone(),
                Some(other) => vec![json!({ "type": "text", "text": other.clone() })],
                None => vec![json!({ "type": "text", "text": Value::Null })],
            };
            let msg_content = match msg.get("content") {
                Some(Value::Array(a)) => a.clone(),
                Some(other) => vec![json!({ "type": "text", "text": other.clone() })],
                None => vec![json!({ "type": "text", "text": Value::Null })],
            };
            let mut tool_results: Vec<Value> = last_content
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                .cloned()
                .collect();
            tool_results.extend(
                msg_content
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                    .cloned(),
            );
            let mut other: Vec<Value> = last_content
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) != Some("tool_result"))
                .cloned()
                .collect();
            other.extend(
                msg_content
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) != Some("tool_result"))
                    .cloned(),
            );
            tool_results.extend(other);
            last.as_object_mut().unwrap().insert("content".into(), Value::Array(tool_results));
        } else {
            let content = match msg.get("content") {
                Some(Value::Array(a)) => a.clone(),
                Some(other) => vec![json!({ "type": "text", "text": other.clone() })],
                None => vec![],
            };
            merged.push(json!({ "role": role, "content": content }));
        }
    }
    merged
}

/// `handlesThinkingBlocks(provider)`.
fn handles_thinking_blocks(provider: &str) -> bool {
    provider == "claude"
        || provider.starts_with("anthropic-compatible")
        || provider == "deepseek"
}

/// `buildThinkingPlaceholder(provider, unsigned)`.
fn build_thinking_placeholder(provider: &str, unsigned: bool) -> Value {
    let mut block = json!({ "type": "thinking", "thinking": "." });
    if provider != "deepseek" && !unsigned {
        block
            .as_object_mut()
            .unwrap()
            .insert("signature".into(), json!(DEFAULT_THINKING_CLAUDE_SIGNATURE));
    }
    block
}

/// `ensureTrailingUserTurn(messages, originalLastRole)` (`formats/claude.js` 355-359).
pub fn ensure_trailing_user_turn(messages: Vec<Value>, original_last_role: Option<&str>) -> Vec<Value> {
    if original_last_role == Some("assistant") {
        return messages;
    }
    if messages.last().map(|m| m.get("role").and_then(Value::as_str)) == Some(Some("assistant")) {
        let mut out = messages;
        out.push(json!({ "role": "user", "content": [{ "type": "text", "text": TRAILING_USER_PLACEHOLDER }] }));
        return out;
    }
    messages
}

/// `markLastCacheableBlock(msg)`.
fn mark_last_cacheable_block(msg: &mut Value) -> bool {
    let Some(content) = msg.get_mut("content").and_then(Value::as_array_mut) else {
        return false;
    };
    for block in content.iter_mut().rev() {
        let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
        if btype == "thinking" || btype == "redacted_thinking" {
            continue;
        }
        if !block.is_object() {
            continue;
        }
        block
            .as_object_mut()
            .unwrap()
            .insert("cache_control".into(), json!({ "type": "ephemeral" }));
        return true;
    }
    false
}

/// `markFinalToolResults(body)`.
fn mark_final_tool_results(body: &mut Value) -> bool {
    // Hitung marker dulu (immutable), baru mutasi.
    if count_cache_control_blocks(body) >= 4 {
        return false;
    }
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    let Some(last) = messages.last_mut() else { return false };
    if last.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let Some(content) = last.get("content").and_then(Value::as_array).cloned() else {
        return false;
    };
    if !content.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) {
        return false;
    }
    if content.iter().any(|b| b.get("cache_control").is_some()) {
        return false;
    }
    mark_last_cacheable_block(last)
}

/// `hoistToolResultImages(body)` (`formats/claude.js` 473-493).
fn hoist_tool_result_images(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut touched = false;
    let mut new_messages: Vec<Value> = Vec::new();
    for msg in messages.iter() {
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            new_messages.push(msg.clone());
            continue;
        }
        let Some(content) = msg.get("content").and_then(Value::as_array) else {
            new_messages.push(msg.clone());
            continue;
        };
        let mut hoisted: Vec<Value> = Vec::new();
        let mut new_content: Vec<Value> = Vec::new();
        for block in content {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                new_content.push(block.clone());
                continue;
            }
            let Some(block_content) = block.get("content").and_then(Value::as_array) else {
                new_content.push(block.clone());
                continue;
            };
            let images: Vec<Value> = block_content
                .iter()
                .filter(|c| c.get("type").and_then(Value::as_str) == Some("image"))
                .cloned()
                .collect();
            if images.is_empty() {
                new_content.push(block.clone());
                continue;
            }
            let rest: Vec<Value> = block_content
                .iter()
                .filter(|c| c.get("type").and_then(Value::as_str) != Some("image"))
                .cloned()
                .collect();
            hoisted.push(json!({
                "type": "text",
                "text": format!("[Image from tool result {}]",
                    block.get("tool_use_id").and_then(Value::as_str).unwrap_or("")),
            }));
            hoisted.extend(images);
            let replacement = if rest.is_empty() {
                json!([{ "type": "text", "text": "(image attached below)" }])
            } else {
                Value::Array(rest)
            };
            let mut new_block = block.clone();
            new_block
                .as_object_mut()
                .unwrap()
                .insert("content".into(), replacement);
            new_content.push(new_block);
        }
        if hoisted.is_empty() {
            new_messages.push(msg.clone());
        } else {
            touched = true;
            let mut out = msg.clone();
            new_content.extend(hoisted);
            out.as_object_mut().unwrap().insert("content".into(), Value::Array(new_content));
            new_messages.push(out);
        }
    }
    if touched {
        body.as_object_mut().unwrap().insert("messages".into(), Value::Array(new_messages));
    }
}

/// `prepareClaudeRequest(body, provider)` (`formats/claude.js` 495-746).
/// ponytail: parameter credentials/connectionId/rawHeaders/sessionId tidak ada
/// di RequestContext — jalur cloaking OAuth (billing header + fake user_id)
/// dan resolveSessionId dilewati; golden fixture memakai apiKey non-OAuth
/// ("sk-x") sehingga cabang itu tidak pernah aktif di fixture.
pub fn prepare_claude_request(body: &mut Value, provider: &str) {
    // Quirk dropOutputConfig (MiniMax).
    if let Some(entry) = Registry::global().get(provider) {
        if entry.quirks.pointer("/dropOutputConfig").and_then(Value::as_bool) == Some(true) {
            remove_key(body, "output_config");
        }
    }

    let is_anthropic_serving =
        provider == "claude" || provider.starts_with("anthropic-compatible-");
    if !is_anthropic_serving {
        remove_key(body, "context_management");
    }

    let body_model = str_field(body, "model").unwrap_or("").to_string();
    let model_caps = get_capabilities_for_model(provider, &body_model);
    if let Some(off_type) = model_caps
        .thinking_off_type
        .filter(|_| body.pointer("/thinking/type").and_then(Value::as_str) == Some("disabled"))
    {
        if let Some(map) = body.as_object_mut() {
            map.insert("thinking".into(), json!({ "type": off_type }));
        }
        if let Some(effort) = body
            .pointer_mut("/output_config/effort")
            .filter(|e| matches!(e.as_str(), Some("xhigh" | "max")))
        {
            *effort = json!("high");
        }
    }
    if !model_caps.forced_tool_choice
        && matches!(
            body.pointer("/tool_choice/type").and_then(Value::as_str),
            Some("any") | Some("tool")
        )
    {
        let disable_parallel = body.pointer("/tool_choice/disable_parallel_tool_use").cloned();
        let mut choice = json!({ "type": "auto" });
        if let Some(dp) = disable_parallel.filter(|d| !d.is_null()) {
            choice
                .as_object_mut()
                .unwrap()
                .insert("disable_parallel_tool_use".into(), dp);
        }
        if let Some(map) = body.as_object_mut() {
            map.insert("tool_choice".into(), choice);
        }
    }

    // Clamp max_tokens ke ceiling model.
    if let Some(max_tokens) = body.get("max_tokens").and_then(Value::as_f64).filter(|m| *m != 0.0) {
        let ceiling = if model_caps.max_output > 0 {
            model_caps.max_output as f64
        } else {
            DEFAULT_MAX_TOKENS as f64
        };
        if max_tokens > ceiling {
            body.as_object_mut().unwrap().insert("max_tokens".into(), number_like_js(ceiling));
        }
        let budget = body.pointer("/thinking/budget_tokens").and_then(Value::as_f64);
        if body.pointer("/thinking/type").and_then(Value::as_str) == Some("enabled") {
            if let Some(budget) = budget.filter(|b| *b != 0.0) {
                let current = body.get("max_tokens").and_then(Value::as_f64).unwrap_or(max_tokens);
                if budget >= current {
                    let raised = budget + 1024.0;
                    let clamped = raised.min(ceiling);
                    body.as_object_mut().unwrap().insert("max_tokens".into(), number_like_js(clamped));
                    if budget >= clamped {
                        let shrunk = (1024.0f64).max(clamped - 1024.0);
                        body.pointer_mut("/thinking/budget_tokens")
                            .map(|slot| *slot = number_like_js(shrunk));
                    }
                }
            }
        }
    }

    // 1. System: hapus semua cache_control, terakhir dapat 1h.
    if let Some(system) = body.get_mut("system").and_then(Value::as_array_mut) {
        let len = system.len();
        for (i, block) in system.iter_mut().enumerate() {
            let rest = without_key(block, "cache_control");
            let mut block_out = rest;
            if i == len - 1 {
                block_out
                    .as_object_mut()
                    .unwrap()
                    .insert("cache_control".into(), json!({ "type": "ephemeral", "ttl": "1h" }));
            }
            *block = block_out;
        }
    }

    // 2. Messages: pass1 bersihkan cache + filter kosong; pass2 urutan + thinking.
    let mut original_last_role: Option<String> = None;
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        let len = messages.len();
        if len > 0 {
            original_last_role = messages[len - 1]
                .get("role")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        let mut filtered: Vec<Value> = Vec::new();
        for (i, msg) in messages.iter_mut().enumerate() {
            normalize_message_content(msg);
            if let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) {
                for block in blocks.iter_mut() {
                    remove_key(block, "cache_control");
                }
            }
            let is_final_assistant = i == len - 1
                && msg.get("role").and_then(Value::as_str) == Some("assistant");
            if is_final_assistant || has_valid_content(msg) {
                filtered.push(msg.clone());
            }
        }

        let filtered = fix_tool_use_ordering(filtered);
        let filtered = ensure_trailing_user_turn(filtered, original_last_role.as_deref());
        body.as_object_mut()
            .unwrap()
            .insert("messages".into(), Value::Array(filtered));
    }

    // Pass 2 (reverse): cache 5m + thinking blocks per provider.
    let thinking_enabled = body.pointer("/thinking/type").and_then(Value::as_str) == Some("enabled")
        && body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|m| m.last())
            .map(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .unwrap_or(false);

    let deep_seek_served = provider == "deepseek"
        || (provider == "opencode-go" && is_deepseek_model(&body_model));

    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        let mut last_assistant_processed = false;
        for msg in messages.iter_mut().rev() {
            if msg.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(content) = msg.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            if !last_assistant_processed && !content.is_empty() {
                for block in content.iter_mut().rev() {
                    let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                    if btype != "thinking" && btype != "redacted_thinking" {
                        block
                            .as_object_mut()
                            .unwrap()
                            .insert("cache_control".into(), json!({ "type": "ephemeral" }));
                        break;
                    }
                }
                last_assistant_processed = true;
            }

            if handles_thinking_blocks(provider) || deep_seek_served {
                let mut has_tool_use = false;
                let mut has_kept_thinking = false;
                let is_claude_native = provider == "claude";
                let mut kept: Vec<Value> = Vec::new();
                for block in content.iter() {
                    let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                    let is_thinking = btype == "thinking" || btype == "redacted_thinking";
                    if is_thinking {
                        let empty = block
                            .get("thinking")
                            .map(text_js)
                            .map(|t| t.trim().is_empty())
                            .unwrap_or(true);
                        if empty {
                            continue;
                        }
                        if is_claude_native {
                            if is_valid_claude_signature(block.get("signature").and_then(Value::as_str)) {
                                has_kept_thinking = true;
                                kept.push(block.clone());
                            }
                        } else if deep_seek_served {
                            has_kept_thinking = true;
                            kept.push(block.clone());
                        } else {
                            let mut block_out = block.clone();
                            block_out
                                .as_object_mut()
                                .unwrap()
                                .insert("signature".into(), json!(DEFAULT_THINKING_CLAUDE_SIGNATURE));
                            has_kept_thinking = true;
                            kept.push(block_out);
                        }
                        continue;
                    }
                    if btype == "tool_use" {
                        has_tool_use = true;
                    }
                    kept.push(block.clone());
                }
                if thinking_enabled && !has_kept_thinking && has_tool_use {
                    kept.insert(0, build_thinking_placeholder(provider, deep_seek_served));
                }
                *content = kept;
            }
        }
    }

    // 3. Tools: filter + cache 1h di tool terakhir.
    if body.get("tools").and_then(Value::as_array).is_some() {
        if provider != "claude" {
            let supported_types: Option<Vec<String>> = Registry::global()
                .get(provider)
                .and_then(|entry| entry.quirks.pointer("/claudeSupportedToolTypes"))
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                });
            let has_whitelist = supported_types.is_some();
            let whitelist = supported_types.unwrap_or_default();

            let tools: Vec<Value> = body
                .get("tools")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let converted: Vec<Value> = tools
                .into_iter()
                .filter(|tool| {
                    let t = tool.get("type").and_then(Value::as_str).unwrap_or("");
                    if t.is_empty() || t == "function" {
                        return true;
                    }
                    if has_whitelist {
                        return whitelist.iter().any(|w| w == t);
                    }
                    false
                })
                .map(|tool| {
                    if tool.get("function").is_some() {
                        json!({
                            "name": tool.pointer("/function/name").cloned().unwrap_or(Value::Null),
                            "description": tool.pointer("/function/description").cloned().unwrap_or(Value::Null),
                            "input_schema": tool.pointer("/function/parameters").cloned().unwrap_or(Value::Null),
                        })
                    } else if has_whitelist {
                        tool
                    } else {
                        without_key(&tool, "type")
                    }
                })
                .collect();
            body.as_object_mut().unwrap().insert("tools".into(), Value::Array(converted));
        }

        if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
            let last_cacheable = last_cacheable_tool_index(tools);
            for (i, tool) in tools.iter_mut().enumerate() {
                let rest = without_key(tool, "cache_control");
                let mut tool_out = rest;
                if i as i64 == last_cacheable {
                    tool_out
                        .as_object_mut()
                        .unwrap()
                        .insert("cache_control".into(), json!({ "type": "ephemeral", "ttl": "1h" }));
                }
                *tool = tool_out;
            }
        }

        let empty = body
            .get("tools")
            .and_then(Value::as_array)
            .map(|t| t.is_empty())
            .unwrap_or(false);
        if empty {
            remove_key(body, "tools");
            remove_key(body, "tool_choice");
        }
    }

    if provider != "claude" && !provider.starts_with("anthropic-compatible") {
        hoist_tool_result_images(body);
    }

    mark_final_tool_results(body);
}

/// `isValidClaudeSignature` (`utils/claudeSignature.js`): strip cache prefix,
/// decode base64 lenient, periksa byte pertama.
fn is_valid_claude_signature(signature: Option<&str>) -> bool {
    let Some(mut signature) = signature.map(str::to_string) else {
        return false;
    };
    signature = signature.trim().to_string();
    if let Some(pos) = signature.find('#') {
        signature = signature[pos + 1..].trim().to_string();
    }
    if signature.is_empty() {
        return false;
    }
    // Decode base64 lenient ala Buffer.from(sig, "base64"): karakter tak valid
    // dilewati, padding opsional. Byte pertama menentukan bentuk.
    let decoded = decode_base64_lenient(&signature);
    if decoded.is_empty() || decoded.len() > 32 * 1024 * 1024 {
        return false;
    }
    match decoded[0] {
        // E-form: langsung protobuf 0x12.
        0x12 => true,
        // R-form: byte 0x45 lalu inner base64 di-decode lagi.
        0x45 => {
            let inner = String::from_utf8_lossy(&decoded).to_string();
            let inner_decoded = decode_base64_lenient(&inner);
            !inner_decoded.is_empty() && inner_decoded[0] == 0x12
        }
        _ => false,
    }
}

/// Base64 decode lenient (abaikan char non-alphabet, padding opsional).
fn decode_base64_lenient(input: &str) -> Vec<u8> {
    fn value_of(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            b'-' => Some(62), // base64url
            b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for &b in input.as_bytes() {
        if b == b'=' {
            break;
        }
        if let Some(v) = value_of(b) {
            buffer = (buffer << 6) | v as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((buffer >> bits) & 0xFF) as u8);
            }
        }
    }
    out
}

// ===== pipeline translateRequest (index.js) =====

/// `detectClientLastRole(body)` (`translator/index.js` 60-66).
fn detect_client_last_role(body: &Value) -> Option<String> {
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        return messages
            .last()
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    let items = body
        .get("contents")
        .and_then(Value::as_array)
        .or_else(|| body.get("input").and_then(Value::as_array))?;
    let role = items.last()?.get("role").and_then(Value::as_str)?;
    if role == "assistant" || role == "model" {
        Some("assistant".to_string())
    } else {
        None
    }
}

/// `isLastMessageFromUser` (`services/provider.js` 156-161).
fn is_last_message_from_user(body: &Value) -> bool {
    let messages = body
        .get("messages")
        .filter(|m| m.is_array())
        .or_else(|| body.get("contents").filter(|m| m.is_array()));
    let Some(messages) = messages.and_then(Value::as_array) else {
        return true;
    };
    if messages.is_empty() {
        return true;
    }
    messages
        .last()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        == Some("user")
}

/// `normalizeThinkingConfig(body)` (`services/provider.js` 170-175).
fn normalize_thinking_config(body: &mut Value) {
    // Hasil tool OpenAI melanjutkan giliran user, jadi niat thinking-nya tetap berlaku.
    let after_tool = body["messages"].as_array().and_then(|m| m.last()).is_some_and(|m| m["role"] == "tool");
    if !after_tool && !is_last_message_from_user(body) {
        remove_key(body, "thinking");
    }
}

/// Satu langkah pipeline request `translateRequest` untuk pasangan ini
/// (pra-langkah → direct translate → applyThinking → post-format).
/// ponytail: stripContentTypes (butuh stripList), captureSessionId (butuh
/// credentials/connectionId), dan cloakToolsOnOAuth (butuh apiKey OAuth
/// sk-ant-oat) dilewati — RequestContext tidak membawa semuanya; ketiganya
/// no-op pada request dari CLI standar.
pub fn translate_request_pipeline(
    source_format: &str,
    target_format: &str,
    model: &str,
    body: &Value,
    stream: bool,
    provider: &str,
) -> Value {
    let mut result = body.clone();
    let client_last_role = detect_client_last_role(&result);

    normalize_thinking_config(&mut result);
    ensure_tool_call_ids(&mut result);
    fix_missing_tool_responses(&mut result);
    let thinking_intent = capture_thinking(&result);

    if source_format != target_format {
        if source_format == "openai" && target_format == "claude" {
            result = openai_to_claude_request(model, &result, stream);
        } else if source_format == "claude" && target_format == "openai" {
            result = claude_to_openai_request_with(model, &result, stream, output_limit(provider, model), false);
        }
    }

    apply_thinking(target_format, model, &mut result, provider, thinking_intent.as_ref());

    if target_format == "openai" {
        filter_to_openai_format(&mut result, preserves_cache_control(provider));
    }

    if target_format == "claude" {
        prepare_claude_request(&mut result, provider);
        if let Some(messages) = result.get_mut("messages").and_then(Value::as_array_mut) {
            let taken = std::mem::take(messages);
            let fixed = ensure_trailing_user_turn(taken, client_last_role.as_deref());
            *messages = fixed;
        }
    }

    result
}

/// `translateRequest` + langkah `chatCore.js` untuk pasangan format apa pun. Tanpa pasangan
/// langsung, body lewat OpenAI. `None` bila arah itu tidak punya translator.
pub(super) fn translate_chat_request(
    translator: &super::Translator,
    source: Format,
    target: Format,
    ctx: &RequestContext<'_>,
) -> Option<TranslatedRequest> {
    let mut body = ctx.body.clone();
    let client_last_role = detect_client_last_role(&body);
    normalize_thinking_config(&mut body);
    ensure_tool_call_ids(&mut body);
    if target != Format::Kiro {
        fix_missing_tool_responses(&mut body);
    }
    let intent = capture_thinking(&body);

    let mut out = TranslatedRequest { body, ..Default::default() };
    let direct = translator.has(source, target);
    let hops = if source == target {
        vec![]
    } else if direct || source == Format::Openai || target == Format::Openai {
        vec![(source, target)]
    } else {
        vec![(source, Format::Openai), (Format::Openai, target)]
    };
    for (from, to) in hops {
        convert_raw(translator, from, to, ctx, target, &mut out)?;
    }
    let mut body = out.body;
    if !body.is_object() {
        return None;
    }

    if target != Format::Kiro {
        apply_thinking(target.as_str(), ctx.model, &mut body, ctx.provider, intent.as_ref());
    }
    if target == Format::Openai {
        filter_to_openai_format(&mut body, preserves_cache_control(ctx.provider));
    }
    if target == Format::Claude {
        prepare_claude_request(&mut body, ctx.provider);
        if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
            let taken = std::mem::take(messages);
            *messages = ensure_trailing_user_turn(taken, client_last_role.as_deref());
        }
    }
    chat_core_post_steps(&mut body, ctx.model);
    out.body = body;
    Some(out)
}

/// `normalizeClaudePassthrough` — Claude Code ke endpoint Claude: isi request dipertahankan, hanya
/// bentuk yang ditolak Anthropic yang diperbaiki.
pub fn normalize_claude_passthrough(body: &mut Value, model: &str) {
    let Some(map) = body.as_object_mut() else { return };
    if is_old_haiku(model) {
        if map.get("thinking").is_some_and(|t| t["type"] == "adaptive") {
            map.insert("thinking".into(), json!({ "type": "enabled", "budget_tokens": 10000 }));
        }
        if let Some(config) = map.get_mut("output_config").and_then(Value::as_object_mut) {
            config.remove("effort");
            if config.is_empty() {
                map.remove("output_config");
            }
        }
    }
    let thinking_enabled = map.get("thinking").is_some_and(|t| t["type"] == "enabled");
    let Some(Value::Array(messages)) = map.get_mut("messages").map(Value::take) else { return };
    let last_role = messages.last().and_then(|m| m["role"].as_str()).map(str::to_string);

    // Pesan `system` di tengah percakapan dilipat ke giliran user terdekat: memindahkannya ke
    // `system` utama akan membatalkan prompt cache di setiap request.
    let mut folded: Vec<Value> = Vec::with_capacity(messages.len());
    for mut msg in messages {
        if msg["content"].is_object() {
            msg["content"] = json!([msg["content"].take()]);
        }
        if msg["role"] != "system" {
            folded.push(msg);
            continue;
        }
        let text = match &msg["content"] {
            Value::String(text) => text.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .map(|b| b.as_str().or_else(|| b["text"].as_str()).unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if text.trim().is_empty() {
            continue;
        }
        let block = json!({ "type": "text", "text": text });
        match folded.last_mut().filter(|prev| prev["role"] == "user") {
            Some(prev) => {
                if let Some(text) = prev["content"].as_str() {
                    prev["content"] = json!([{ "type": "text", "text": text }]);
                }
                match prev["content"].as_array_mut() {
                    Some(blocks) => blocks.push(block),
                    None => prev["content"] = json!([block]),
                }
            }
            None => folded.push(json!({ "role": "user", "content": [block] })),
        }
    }

    // Combo mencampur model, jadi riwayat bisa membawa signature dan id tool provider lain.
    let mut dropped: HashSet<String> = HashSet::new();
    for msg in folded.iter_mut().filter(|m| m["role"] == "assistant") {
        let Some(blocks) = msg["content"].as_array_mut() else { continue };
        let (mut has_tool, mut has_thinking) = (false, false);
        blocks.retain(|block| match block["type"].as_str() {
            Some("thinking") => {
                let keep = is_valid_claude_signature(block["signature"].as_str())
                    && !block["thinking"].as_str().unwrap_or("").trim().is_empty();
                has_thinking |= keep;
                keep
            }
            Some("redacted_thinking") => {
                has_thinking = true;
                true
            }
            Some("server_tool_use") => {
                let id = block["id"].as_str().unwrap_or("");
                let native = id.strip_prefix("srvtoolu_").is_some_and(|rest| {
                    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
                if !native {
                    dropped.insert(id.to_string());
                }
                native
            }
            Some("tool_use") => {
                has_tool = true;
                true
            }
            _ => true,
        });
        if thinking_enabled && has_tool && !has_thinking {
            blocks.insert(0, build_thinking_placeholder("claude", false));
        }
    }
    folded.retain_mut(|msg| match &mut msg["content"] {
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(blocks) => {
            blocks.retain(|block| match block["type"].as_str() {
                Some("text") => !block["text"].as_str().unwrap_or("").trim().is_empty(),
                Some("tool_result" | "web_search_tool_result") => {
                    !dropped.contains(block["tool_use_id"].as_str().unwrap_or(""))
                }
                _ => true,
            });
            !blocks.is_empty()
        }
        _ => true,
    });
    body["messages"] = Value::Array(ensure_trailing_user_turn(folded, last_role.as_deref()));
}

/// Haiku sebelum generasi 5 belum mengenal thinking adaptif dan `effort`. Versinya bisa di depan
/// (`claude-3-5-haiku`) atau di belakang (`claude-haiku-4-5`); tanpa versi dianggap lama.
fn is_old_haiku(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    let Some((before, after)) = model.split_once("haiku") else { return false };
    let first_number = |text: &str| {
        let digits: String = text
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse::<u32>().ok()
    };
    first_number(before).or_else(|| first_number(after)).is_none_or(|major| major < 5)
}

/// Satu langkah translasi mentah, tanpa perapian. Metadata dipindahkan keluar dari body.
fn convert_raw(
    translator: &super::Translator,
    from: Format,
    to: Format,
    ctx: &RequestContext<'_>,
    target: Format,
    out: &mut TranslatedRequest,
) -> Option<()> {
    let mut body = match (from, to) {
        (Format::Openai, Format::Claude) => openai_to_claude_request(ctx.model, &out.body, ctx.stream),
        (Format::Claude, Format::Openai) => {
            let max_output = output_limit(ctx.provider, ctx.model);
            // Batas cache hanya berguna bila OpenAI memang tujuan akhirnya.
            let keep_cache = target == Format::Openai && preserves_cache_control(ctx.provider);
            claude_to_openai_request_with(ctx.model, &out.body, ctx.stream, max_output, keep_cache)
        }
        _ => {
            let step = RequestContext {
                model: ctx.model,
                body: &out.body,
                stream: ctx.stream,
                provider: ctx.provider,
            };
            let translated = translator.pairs.get(&(from, to))?.request(&step);
            out.tool_name_map.extend(translated.tool_name_map);
            translated.body
        }
    };
    // Permintaan yang tidak bisa diwakili tidak boleh berlanjut ke hop kedua sebagai body kosong.
    if body.is_null() {
        return None;
    }
    if let Some(map) = body.as_object_mut() {
        if let Some(tools) = map.remove(super::openai_responses::RESPONSES_TOOLS_KEY) {
            out.responses_tools.extend(super::responses_tools::ResponsesTools::from_json(&tools));
        }
        if let Some(Value::Object(names)) = map.remove("_toolNameMap") {
            out.tool_name_map.extend(
                names.into_iter().filter_map(|(k, v)| Some((k, v.as_str()?.to_string()))),
            );
        }
    }
    out.body = body;
    Some(())
}

/// Post-steps `chatCore.js` (226-238): `model = stripThinkingSuffix(...)`,
/// `stripContinuityFields`, dan `dedupeTools` (hanya bila ada yang ter-strip).
fn chat_core_post_steps(body: &mut Value, upstream_model: &str) {
    if let Some(map) = body.as_object_mut() {
        map.insert("model".into(), json!(strip_thinking_suffix(upstream_model)));
    }
    strip_continuity_fields(body);
    let tools = body.get("tools").and_then(Value::as_array).cloned();
    if let Some(tools) = tools {
        let (deduped, stripped) = dedupe_tools(&tools, upstream_model);
        if !stripped.is_empty() {
            body.as_object_mut()
                .unwrap()
                .insert("tools".into(), Value::Array(deduped));
        }
    }
}

// ===== Pair impls =====

/// `claudeToOpenAIResponse` — satu frame SSE Claude → nol/lebih chunk OpenAI.
/// Return `None` = frame dibuang. Deterministik (`created=0`; id dari state).
pub fn claude_to_openai_response(state: &mut StreamState, chunk: &Value) -> Option<Vec<Value>> {
    if !chunk.is_object() {
        return None;
    }
    let event = str_field(chunk, "type").unwrap_or("");
    let created = 0i64; // ponytail: created=epoch; id/created dinamis diisi executor.
    let mut results: Vec<Value> = Vec::new();

    'dispatch: {
        match event {
            "message_start" => {
                let message = chunk.get("message");
                if let Some(msg) = message {
                    if let Some(id) = str_field(msg, "id") {
                        state.message_id = Some(id.to_string());
                    } else if state.message_id.is_none() {
                        state.message_id = Some("msg_0".to_string()); // ponytail: Date.now → 0
                    }
                    if let Some(model) = str_field(msg, "model") {
                        state.model = Some(model.to_string());
                    }
                    state.tool_call_index = 0;
                }
                // Usage input/cache datang di message_start; message_delta cuma output.
                if let Some(start_usage) = chunk.get("message").and_then(|m| m.get("usage")) {
                    if start_usage.is_object() {
                        state.usage = build_claude_usage_merge(
                            start_usage,
                            state.usage.as_ref(),
                            /* is_message_delta */ false,
                        );
                    }
                }
                results.push(build_chunk(&chunk_meta(state, created), json!({ "role": "assistant" }), None));
            }

            "content_block_start" => {
                let block = chunk.get("content_block");
                let index = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let Some(block) = block else { break 'dispatch };
                if str_field(block, "type") == Some("server_tool_use") {
                    state.server_tool_block_index = Some(index);
                    break 'dispatch;
                }
                if str_field(block, "type") == Some("text") {
                    state.text_block_started = true;
                } else if str_field(block, "type") == Some("tool_use") {
                    let tool_call_index = state.tool_call_index;
                    state.tool_call_index += 1;
                    let name = str_field(block, "name")
                        .map(|n| {
                            state
                                .tool_name_map
                                .get(n)
                                .cloned()
                                .unwrap_or_else(|| n.to_string())
                        })
                        .unwrap_or_default();
                    let tool_call = json!({
                        "index": tool_call_index,
                        "id": str_field(block, "id").unwrap_or_default(),
                        "type": "function",
                        "function": { "name": name, "arguments": "" }
                    });
                    state.tool_calls.insert(index, tool_call.clone());
                    results.push(build_chunk(&chunk_meta(state, created), json!({ "tool_calls": [tool_call] }), None));
                }
            }

            "content_block_delta" => {
                let index = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if state.server_tool_block_index == Some(index) {
                    break 'dispatch;
                }
                let delta = chunk.get("delta");
                let Some(delta) = delta else { break 'dispatch };
                match str_field(delta, "type") {
                    Some("text_delta") => {
                        if let Some(text) = str_field(delta, "text") {
                            if !text.is_empty() {
                                results.push(build_chunk(&chunk_meta(state, created), json!({ "content": text }), None));
                            }
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(thinking) = str_field(delta, "thinking") {
                            if !thinking.is_empty() {
                                results.push(build_chunk(&chunk_meta(state, created), reasoning_delta(thinking, false), None));
                            }
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = str_field(delta, "partial_json") {
                            if let Some(tool_call) = state.tool_calls.get_mut(&index) {
                                if let Some(func) = tool_call.get_mut("function") {
                                    let cur = func
                                        .get("arguments")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    func["arguments"] = json!(format!("{cur}{partial}"));
                                }
                                // Clone field sebelum dipakai build_chunk (akhiri borrow mut).
                                let t_index = tool_call["index"].clone();
                                let t_id = tool_call["id"].clone();
                                results.push(build_chunk(
                                    &chunk_meta(state, created),
                                    json!({
                                        "tool_calls": [{
                                            "index": t_index,
                                            "id": t_id,
                                            "function": { "arguments": partial }
                                        }]
                                    }),
                                    None,
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }

            "content_block_stop" => {
                let index = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if state.server_tool_block_index == Some(index) {
                    state.server_tool_block_index = None;
                    break 'dispatch;
                }
                // Tool tanpa input tidak pernah mengirim argumen, dan "" bukan JSON yang sah.
                if let Some(call) = state.tool_calls.get_mut(&index).filter(|c| c["function"]["arguments"] == "") {
                    call["function"]["arguments"] = json!("{}");
                    let delta = json!({ "index": call["index"], "id": call["id"], "function": { "arguments": "{}" } });
                    results.push(build_chunk(&chunk_meta(state, created), json!({ "tool_calls": [delta] }), None));
                }
                state.text_block_started = false;
                state.thinking_block_started = false;
            }

            "message_delta" => {
                if let Some(usage) = chunk.get("usage") {
                    if usage.is_object() {
                        state.usage = build_claude_usage_merge(
                            usage,
                            state.usage.as_ref(),
                            /* is_message_delta */ true,
                        );
                    }
                }
                let stop_reason = chunk
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str);
                if let Some(reason) = stop_reason {
                    let finish_reason = to_openai_finish(reason, "claude");
                    state.finish_reason = Some(finish_reason.clone());
                    // Refusal tanpa content block → pakai penjelasan Anthropic.
                    if reason == "refusal" {
                        if let Some(expl) = chunk
                            .pointer("/delta/stop_details/explanation")
                            .and_then(Value::as_str)
                        {
                            results.push(build_chunk(&chunk_meta(state, created), json!({ "content": expl }), None));
                        }
                    }
                    let mut final_chunk =
                        build_chunk(&chunk_meta(state, created), json!({}), Some(&finish_reason));
                    if let Some(usage) = state.usage.as_ref() {
                        // `toOpenAIUsage(raw claude, "claude")` — lipat cache ke prompt.
                        if let Some(oai_usage) = to_openai_usage(usage, "claude") {
                            final_chunk["usage"] = oai_usage;
                        }
                    }
                    results.push(final_chunk);
                    state.finish_reason_sent = true;
                }
            }

            "message_stop" => {
                if !state.finish_reason_sent {
                    let has_tool_calls = !state.tool_calls.is_empty();
                    let finish_reason = state
                        .finish_reason
                        .clone()
                        .unwrap_or_else(|| {
                            if has_tool_calls {
                                "tool_calls".into()
                            } else {
                                "stop".into()
                            }
                        });
                    let mut final_chunk =
                        build_chunk(&chunk_meta(state, created), json!({}), Some(&finish_reason));
                    if let Some(usage) = state.usage.as_ref() {
                        let input = usage
                            .get("prompt_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let output = usage
                            .get("completion_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        final_chunk["usage"] = json!({
                            "prompt_tokens": input,
                            "completion_tokens": output,
                            "total_tokens": input + output
                        });
                    }
                    results.push(final_chunk);
                    state.finish_reason_sent = true;
                }
            }

            _ => {}
        }
    }

    if results.is_empty() {
        None
    } else {
        Some(results)
    }
}

/// Bangun meta id/created/model chunk OpenAI dari state.
fn chunk_meta(state: &StreamState, created: i64) -> Value {
    let id = state
        .message_id
        .clone()
        .map(|id| format!("chatcmpl-{id}"))
        .unwrap_or_default();
    let model = state.model.clone().unwrap_or_default();
    json!({ "id": id, "created": created, "model": model })
}
/// usage fields di `state.usage` (dipakai `to_openai_usage("claude")` di finish).
fn build_claude_usage_merge(raw: &Value, prev: Option<&Value>, is_message_delta: bool) -> Option<Value> {
    if !raw.is_object() {
        return prev.cloned();
    }
    let n = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0);
    let pn = |key: &str| n(prev.and_then(|p| p.get(key)));

    // message_delta cuma output; input/cache fallback ke message_start.
    let eff_input = if is_message_delta {
        let input = n(raw.get("input_tokens"));
        if input > 0 { input } else { pn("input_tokens") }
    } else {
        n(raw.get("input_tokens"))
    };
    let eff_output = if is_message_delta {
        n(raw.get("output_tokens"))
    } else {
        0
    };
    let eff_cache_read = {
        let cr = n(raw.get("cache_read_input_tokens"));
        if cr > 0 { cr } else { pn("cache_read_input_tokens") }
    };
    let eff_cache_creation = {
        let cc = n(raw.get("cache_creation_input_tokens"));
        if cc > 0 { cc } else { pn("cache_creation_input_tokens") }
    };

    let prompt = eff_input + eff_cache_read + eff_cache_creation;
    Some(json!({
        "prompt_tokens": prompt,
        "completion_tokens": eff_output,
        "total_tokens": prompt + eff_output,
        "input_tokens": eff_input,
        "output_tokens": eff_output,
        "cache_read_input_tokens": eff_cache_read,
        "cache_creation_input_tokens": eff_cache_creation
    }))
}

// ===== Pair impls =====

/// Pair openai → claude.
pub struct OpenaiToClaude;

impl Pair for OpenaiToClaude {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        let mut body = translate_request_pipeline(
            "openai",
            "claude",
            ctx.model,
            ctx.body,
            ctx.stream,
            ctx.provider,
        );
        chat_core_post_steps(&mut body, ctx.model);
        TranslatedRequest { body, ..Default::default() }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        super::to_claude_stream::openai_to_claude_frame(state, frame)
    }
}

/// Pair claude → openai.
pub struct ClaudeToOpenai;

impl Pair for ClaudeToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        let mut body = translate_request_pipeline(
            "claude",
            "openai",
            ctx.model,
            ctx.body,
            ctx.stream,
            ctx.provider,
        );
        chat_core_post_steps(&mut body, ctx.model);
        TranslatedRequest { body, ..Default::default() }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        claude_to_openai_response(state, frame)
    }
}

/// Daftarkan kedua arah ke registry.
pub fn register_pairs(translator: &mut super::Translator) {
    translator.register(Format::Openai, Format::Claude, Box::new(OpenaiToClaude));
    translator.register(Format::Claude, Format::Openai, Box::new(ClaudeToOpenai));
}

// ===== unit tests =====

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_continuity_fields_removes_encrypted_content() {
        let mut body = json!({
            "messages": [
                { "role": "assistant", "content": "hi", "encrypted_content": "blob", "reasoning_encrypted_content": "blob2" },
                { "role": "user", "content": "ok", "encrypted_content": "blob3" },
            ]
        });
        strip_continuity_fields(&mut body);
        for msg in body["messages"].as_array().unwrap() {
            assert!(msg.get("encrypted_content").is_none());
            assert!(msg.get("reasoning_encrypted_content").is_none());
        }
    }

    #[test]
    fn strip_continuity_fields_ignores_non_array() {
        let mut body = json!({ "messages": "not-array" });
        strip_continuity_fields(&mut body);
        assert_eq!(body["messages"], json!("not-array"));
    }

    #[test]
    fn ensure_tool_call_ids_regen_bad_ids() {
        let mut body = json!({
            "messages": [
                { "role": "assistant", "tool_calls": [
                    { "id": "bad id!", "function": { "name": "get_weather", "arguments": { "city": "NYC" } } },
                    { "function": { "name": "echo" } },
                ] },
                { "role": "tool", "tool_call_id": "weird/id", "content": "x" },
                { "role": "user", "content": [
                    { "type": "tool_use", "id": "a b", "name": "n" },
                    { "type": "tool_result", "tool_use_id": "" },
                ] },
            ]
        });
        ensure_tool_call_ids(&mut body);
        let messages = body["messages"].as_array().unwrap();
        let tcs = messages[0]["tool_calls"].as_array().unwrap();
        assert_eq!(tcs[0]["id"], json!("badid"));
        assert_eq!(tcs[0]["type"], json!("function"));
        assert!(tcs[0]["function"]["arguments"].is_string());
        assert_eq!(tcs[1]["id"], json!("call_msg0_tc1_echo"));
        assert_eq!(messages[1]["tool_call_id"], json!("weirdid"));
        let blocks = messages[2]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["id"], json!("ab"));
        // tool_use_id "" falsy → JS gate dilewati, biarkan kosong.
        assert_eq!(blocks[1]["tool_use_id"], json!(""));
    }

    #[test]
    fn ensure_tool_call_ids_keeps_valid_ids() {
        let mut body = json!({
            "messages": [
                { "role": "assistant", "tool_calls": [ { "id": "call_1", "type": "function", "function": { "name": "f", "arguments": "{}" } } ] },
            ]
        });
        ensure_tool_call_ids(&mut body);
        assert_eq!(body["messages"][0]["tool_calls"][0]["id"], json!("call_1"));
    }

    #[test]
    fn dedupe_tools_drops_deepseek_duplicates() {
        let tools = vec![
            json!({ "name": "read", "input_schema": {} }),
            json!({ "name": "read", "input_schema": {} }),
            json!({ "name": "shell", "input_schema": {} }),
        ];
        let (out, stripped) = dedupe_tools(&tools, "deepseek-v4-pro");
        assert_eq!(out.len(), 2);
        assert_eq!(stripped, vec!["read".to_string()]);
        // Non-DeepSeek model tidak disentuh.
        let (out2, stripped2) = dedupe_tools(&tools, "claude-opus-4-6");
        assert_eq!(out2.len(), 3);
        assert!(stripped2.is_empty());
    }

    #[test]
    fn dedupe_tools_mcp_rules_inert_without_client_tool() {
        // ponytail: RequestContext tidak membawa clientTool — aturan MCP
        // (khusus klien claude) tidak aktif; WebSearch tetap lewat.
        let tools = vec![
            json!({ "name": "mcp__exa__web_search_exa", "input_schema": {} }),
            json!({ "name": "WebSearch", "input_schema": {} }),
        ];
        let (out, stripped) = dedupe_tools(&tools, "claude-opus-4-6");
        assert_eq!(out.len(), 2);
        assert!(stripped.is_empty());
    }

    #[test]
    fn strip_thinking_suffix_matches_reference() {
        assert_eq!(strip_thinking_suffix("claude-opus-4-6(high)"), "claude-opus-4-6");
        assert_eq!(strip_thinking_suffix("claude-opus-4-6"), "claude-opus-4-6");
        assert_eq!(strip_thinking_suffix("anthropic/claude-x (auto)"), "anthropic/claude-x");
        assert_eq!(strip_thinking_suffix("m(a)(b)"), "m(a)");
    }

    #[test]
    fn glob_match_pattern_is_case_insensitive() {
        assert!(crate::capabilities::match_pattern("*claude*opus-4-6*", "claude-opus-4-6"));
        assert!(crate::capabilities::match_pattern("*claude*opus-4-6*", "anthropic/CLAUDE-OPUS-4-6"));
        assert!(!crate::capabilities::match_pattern("*claude*opus-4-6*", "claude-sonnet-4-6"));
        assert!(crate::capabilities::match_pattern("claude-opus-4-6", "claude-opus-4-6"));
        assert!(!crate::capabilities::match_pattern("claude-opus-4-6", "xclaude-opus-4-6"));
        // Pola keluarga (diagnostik capabilities): substring di tengah teks.
        assert!(crate::capabilities::match_pattern("*claude*haiku-4*", "claude-haiku-4-5-20251001"));
        assert!(crate::capabilities::match_pattern("*claude-3*", "claude-3-5-sonnet"));
        assert!(!crate::capabilities::match_pattern("*claude*haiku-5*", "claude-haiku-4-5-20251001"));
        assert!(crate::capabilities::match_pattern("*claude*", "claude-opus-4-6"));
        assert!(crate::capabilities::match_pattern("*.6v", "glm-4.6v"));
    }

    #[test]
    fn capabilities_match_reference_rows() {
        let caps = get_capabilities_for_model("", "claude-opus-4-6");
        assert!(caps.reasoning);
        assert_eq!(caps.thinking_format, Some("claude-adaptive"));
        assert_eq!(caps.max_output, 128_000);
        // Pattern fallback tanpa baris exact: defaults dipertahankan.
        let haiku = get_capabilities_for_model("", "claude-haiku-4-5-20251001");
        assert!(haiku.reasoning);
        assert_eq!(haiku.thinking_format, Some("claude-budget"));
        assert_eq!(haiku.max_output, 64_000);
        // `*claude*sonnet*` lebih dulu dari `*claude-3*` (first match wins) —
        // claude-3-5-sonnet jatuh ke pola keluarga sonnet (reasoning true).
        let claude3 = get_capabilities_for_model("", "claude-3-5-sonnet");
        assert!(claude3.reasoning);
        assert_eq!(claude3.thinking_format, Some("claude-budget"));
        assert!(!claude3.pdf);
        // Tanpa kata keluarga → `*claude-3*` (vision saja, reasoning false).
        let claude3x = get_capabilities_for_model("", "claude-3-smith");
        assert!(!claude3x.reasoning);
        assert!(claude3x.vision);
        assert_eq!(claude3x.thinking_format, None);
    }

    #[test]
    fn adjust_max_tokens_bumps_for_tools() {
        let body = json!({ "max_tokens": 1024, "tools": [{}] });
        assert_eq!(adjust_max_tokens(&body, 64_000.0), 32_000.0);
        let plain = json!({});
        assert_eq!(adjust_max_tokens(&plain, 64_000.0), 64_000.0);
    }

    #[test]
    fn openai_to_claude_merges_and_caches() {
        let body = json!({
            "messages": [
                { "role": "system", "content": "You are helpful." },
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_1", "type": "function", "function": { "name": "get_weather", "arguments": "{\"city\":\"NYC\"}" } },
                ] },
                { "role": "tool", "tool_call_id": "call_1", "content": "sunny" },
            ],
            "tools": [ { "type": "function", "function": { "name": "get_weather", "description": "Get weather", "parameters": { "type": "object", "properties": {} } } } ],
            "temperature": 0.7,
        });
        let out = openai_to_claude_request("claude-opus-4-6", &body, true);
        assert_eq!(out["max_tokens"], json!(64000));
        assert_eq!(out["messages"].as_array().unwrap().len(), 3);
        assert_eq!(out["tools"][0]["name"], json!("get_weather"));
        assert_eq!(out["tools"][0]["cache_control"], json!({ "type": "ephemeral", "ttl": "1h" }));
        assert_eq!(out["system"][0]["text"], json!(crate::config::runtime_config::CLAUDE_SYSTEM_PROMPT));
    }

    #[test]
    fn vision_names_follow_the_reference() {
        for name in ["glm-4.6v", "zai/glm-5v-turbo", "qwen3-vl-plus", "a/llava-1.6", "minicpm-v-4", "x-omni-30b"] {
            assert!(looks_like_vision_model(name), "{name}");
        }
        for name in ["gpt-4v", "glm-5.2", "dev-4.6", "qwen-image-vl", "gen4_image-vision", "vision-embed", "omni-audio"] {
            assert!(!looks_like_vision_model(name), "{name}");
        }
    }

    #[test]
    fn thinking_levels_are_clamped_to_what_the_model_accepts() {
        let caps = Capabilities {
            reasoning: true,
            thinking_levels: Some(Vec::leak(vec!["low".to_string(), "high".into(), "xhigh".into()])),
            ..get_capabilities_for_model("", "model-tak-dikenal")
        };
        let effort = |level: &str| {
            let mut body = json!({});
            apply_format("openai", &mut body, &Intent::level(level), &caps, caps.thinking_levels, None, "m", false);
            body["reasoning_effort"].as_str().unwrap().to_string()
        };
        assert_eq!(["minimal", "medium", "high", "max"].map(effort), ["low", "high", "high", "xhigh"]);

        let levels = ["high".to_string(), "xhigh".into()];
        assert_eq!(to_gemini_thinking_level(&Intent::level("max"), Some(&levels)), "xhigh");
        assert_eq!(to_gemini_thinking_level(&Intent::level("xhigh"), Some(&levels[..1])), "high");
    }

    #[test]
    fn a_self_hosted_deepseek_keeps_the_thinking_budget() {
        let caps = get_capabilities_for_model("", "deepseek-v4-pro");
        let thinking = |keep: bool| {
            let mut body = json!({});
            apply_format("deepseek", &mut body, &Intent::budget(2048.0), &caps, None, None, "m", keep);
            body["thinking"].clone()
        };
        assert_eq!(thinking(true), json!({ "type": "enabled", "budget_tokens": 2048 }));
        assert_eq!(thinking(false), json!({ "type": "enabled" }));
    }

    #[test]
    fn billing_header_is_dropped_and_its_cache_mark_moves() {
        let system = json!([
            { "type": "text", "text": "Aturan" },
            { "type": "text", "text": "X-Anthropic-Billing-Header: cc=1", "cache_control": { "type": "ephemeral" } },
        ]);
        let body = json!({ "system": system, "messages": [{ "role": "user", "content": "hi" }], "output_config": { "effort": "low" } });
        let plain = claude_to_openai_request("m", &body, true);
        assert_eq!(plain["messages"][0]["content"], "Aturan");
        assert_eq!(plain["reasoning_effort"], "low");
        let cached = claude_to_openai_request_with("m", &body, true, 64_000.0, true);
        assert_eq!(cached["messages"][0]["content"], json!([
            { "type": "text", "text": "Aturan", "cache_control": { "type": "ephemeral" } },
        ]));

        let openai = json!({ "messages": [
            { "role": "system", "content": [{ "type": "text", "text": "x-anthropic-billing-header: a\nIsi" }] },
            { "role": "assistant", "content": "", "tool_calls": [{ "id": "c", "type": "function", "function": { "name": "f", "arguments": "{}" } }] },
            { "role": "tool", "tool_call_id": "c", "content": "x", "status": "error" },
        ] });
        let claude = openai_to_claude_request("claude-opus-4-6", &openai, true);
        assert_eq!(claude["system"][1]["text"], "Isi");
        assert_eq!(claude["messages"][1]["content"][0]["is_error"], true);
    }

    #[test]
    fn a_tool_without_input_closes_as_an_empty_object() {
        let mut state = StreamState::default();
        claude_to_openai_response(&mut state, &json!({
            "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t", "name": "now" },
        }));
        let stop = json!({ "type": "content_block_stop", "index": 0 });
        let out = claude_to_openai_response(&mut state, &stop).unwrap();
        assert_eq!(out[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"], "{}");
    }

    #[test]
    fn claude_to_openai_keeps_tool_call_shape() {
        let body = json!({
            "system": [ { "type": "text", "text": "You are helpful." } ],
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": [ { "type": "tool_use", "id": "call_1", "name": "get_weather", "input": { "city": "NYC" } } ] },
                { "role": "user", "content": [ { "type": "tool_result", "tool_use_id": "call_1", "content": "sunny" } ] },
            ],
            "tools": [ { "name": "get_weather", "description": "Get weather", "input_schema": { "type": "object" } } ],
            "max_tokens": 1024,
        });
        let out = claude_to_openai_request("gpt-4o", &body, true);
        assert_eq!(out["max_tokens"], json!(32000));
        let messages = out["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], json!("system"));
        assert_eq!(messages[2]["tool_calls"][0]["function"]["name"], json!("get_weather"));
        assert!(messages[2].get("content").is_none());
        assert_eq!(messages[3]["content"], json!("sunny"));
    }

    #[test]
    fn claude_passthrough_repairs_only_what_anthropic_rejects() {
        let mut body = json!({
            "model": "claude-haiku-4-5",
            "thinking": { "type": "adaptive" },
            "output_config": { "effort": "high" },
            "metadata": { "user_id": "x" },
            "messages": [
                { "role": "user", "content": "satu" },
                { "role": "system", "content": "pengingat" },
                { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "asing", "signature": "bukan-claude" },
                    { "type": "server_tool_use", "id": "call_1", "name": "web", "input": {} },
                    { "type": "tool_use", "id": "toolu_1", "name": "f", "input": {} }
                ]},
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "call_1", "content": "x" },
                    { "type": "tool_result", "tool_use_id": "toolu_1", "content": "ok" },
                    { "type": "text", "text": " " }
                ]}
            ]
        });
        normalize_claude_passthrough(&mut body, "claude-haiku-4-5");
        assert_eq!(body["thinking"]["type"], json!("enabled"));
        assert!(body.get("output_config").is_none());
        assert_eq!(body["metadata"]["user_id"], json!("x"));
        assert_eq!(body["messages"][0]["content"][1]["text"], json!("pengingat"));
        let assistant = body["messages"][1]["content"].as_array().unwrap();
        assert_eq!(assistant.len(), 2, "{assistant:?}");
        assert_eq!(assistant[0]["type"], json!("thinking"));
        assert_ne!(assistant[0]["thinking"], json!("asing"));
        assert_eq!(body["messages"][2]["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn claude_passthrough_leaves_a_clean_body_alone() {
        let body = json!({
            "model": "claude-sonnet-5", "thinking": { "type": "adaptive" }, "output_config": { "effort": "high" },
            "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral" } }],
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "a", "cache_control": { "type": "ephemeral" } }] }]
        });
        let mut out = body.clone();
        normalize_claude_passthrough(&mut out, "claude-sonnet-5");
        assert_eq!(out, body);
        for old in ["claude-3-haiku-20240307", "claude-haiku-4-5", "claude-3-5-haiku", "haiku"] {
            assert!(is_old_haiku(old), "{old}");
        }
        assert!(!is_old_haiku("claude-haiku-5-5") && !is_old_haiku("claude-opus-5"));
    }
}
