//! Token Saver: memadatkan request chat sebelum diterjemahkan ke format provider.
//!
//! Urutan langkah: RTK (output tool) → Headroom (layanan eksternal, opsional) →
//! sisipan system prompt (Caveman, Ponytail, Custom). Setiap langkah fail-open:
//! kalau gagal atau tidak menghemat, body sebelumnya yang dipakai.
//!
//! Semua langkah deterministik untuk input yang sama, supaya awalan percakapan yang
//! sudah di-cache provider (prompt caching) tetap identik dari giliran ke giliran.

pub mod headroom;
pub mod prompts;
pub mod rtk;

use ambis_engine::wire::Format;
use serde_json::Value;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Header per request untuk mematikan semua mode Token Saver (`off`, `0`, `false`).
pub const BYPASS_HEADER: &str = "x-ambis-token-saver";

/// Batas panjang Custom system prompt (karakter).
pub const CUSTOM_PROMPT_MAX_CHARS: usize = 4000;

const RTK_MIN_CHARS_DEFAULT: usize = 2000;
const HEADROOM_TIMEOUT_DEFAULT_MS: u64 = 3000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Lite,
    Full,
    Ultra,
}

impl Level {
    /// Nilai tak dikenal jatuh ke `Full`, sama seperti default 9router.
    pub fn parse(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()) {
            Some(s) if s == "lite" => Self::Lite,
            Some(s) if s == "ultra" => Self::Ultra,
            _ => Self::Full,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lite => "lite",
            Self::Full => "full",
            Self::Ultra => "ultra",
        }
    }
}

/// Pengaturan Token Saver, dibaca dari kunci settings bergaya 9router
/// (`rtkEnabled`, `cavemanLevel`, ...). Kunci yang tidak ada berarti mati.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenSaverConfig {
    pub rtk: bool,
    pub rtk_min_chars: usize,
    pub headroom: bool,
    pub headroom_url: String,
    pub headroom_timeout_ms: u64,
    pub caveman: Option<Level>,
    pub ponytail: Option<Level>,
    pub custom_prompt: Option<String>,
}

impl Default for TokenSaverConfig {
    fn default() -> Self {
        Self {
            rtk: false,
            rtk_min_chars: RTK_MIN_CHARS_DEFAULT,
            headroom: false,
            headroom_url: headroom::DEFAULT_URL.into(),
            headroom_timeout_ms: HEADROOM_TIMEOUT_DEFAULT_MS,
            caveman: None,
            ponytail: None,
            custom_prompt: None,
        }
    }
}

/// Boolean, atau string/angka setara (`"true"`, `"on"`, `1`), sama seperti dashboard.
fn flag(settings: &Value, key: &str) -> bool {
    match settings.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "on" | "yes"),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => false,
    }
}

fn number(settings: &Value, key: &str) -> Option<u64> {
    let v = settings.get(key)?;
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

impl TokenSaverConfig {
    pub fn from_settings(settings: &Value) -> Self {
        let custom_prompt = flag(settings, "customPromptEnabled")
            .then(|| settings.get("customPrompt").and_then(Value::as_str).unwrap_or(""))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(CUSTOM_PROMPT_MAX_CHARS).collect::<String>());
        Self {
            rtk: flag(settings, "rtkEnabled"),
            rtk_min_chars: number(settings, "rtkMinChars")
                .map(|n| n.clamp(200, 200_000) as usize)
                .unwrap_or(RTK_MIN_CHARS_DEFAULT),
            headroom: flag(settings, "headroomEnabled"),
            headroom_url: headroom::address(settings["headroomUrl"].as_str()),
            headroom_timeout_ms: number(settings, "headroomTimeoutMs")
                .map(|n| n.clamp(500, 15_000))
                .unwrap_or(HEADROOM_TIMEOUT_DEFAULT_MS),
            caveman: flag(settings, "cavemanEnabled").then(|| Level::parse(settings.get("cavemanLevel"))),
            ponytail: flag(settings, "ponytailEnabled").then(|| Level::parse(settings.get("ponytailLevel"))),
            custom_prompt,
        }
    }

    pub fn is_active(&self) -> bool {
        self.rtk || self.headroom || self.caveman.is_some() || self.ponytail.is_some() || self.custom_prompt.is_some()
    }
}

/// `X-Ambis-Token-Saver: off` mematikan Token Saver untuk satu request.
pub fn bypassed(headers: &BTreeMap<String, String>) -> bool {
    headers
        .get(BYPASS_HEADER)
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "false" | "no"))
        .unwrap_or(false)
}

/// Hasil pipeline. `modes` hanya berisi mode yang benar-benar mengubah body.
#[derive(Debug)]
pub struct Outcome {
    pub body: Value,
    pub modes: Vec<&'static str>,
    pub estimate_before: u64,
    pub estimate_after: u64,
}

impl Outcome {
    fn untouched(body: &Value) -> Self {
        Self { body: body.clone(), modes: Vec::new(), estimate_before: 0, estimate_after: 0 }
    }

    /// Taksiran token input yang dihemat (bersih: sisipan prompt ikut mengurangi).
    pub fn saved_estimate(&self) -> u64 {
        self.estimate_before.saturating_sub(self.estimate_after)
    }

    /// Lihat [`saved_tokens`].
    pub fn saved_tokens(&self, actual_prompt_tokens: u64) -> u64 {
        saved_tokens(self.estimate_before, self.estimate_after, actual_prompt_tokens)
    }
}

/// Kalibrasi taksiran dengan token input sebenarnya dari provider:
/// `hemat ≈ (taksiran_sebelum − taksiran_sesudah) × prompt_asli ÷ taksiran_sesudah`.
/// Tidak pernah negatif: kalau body malah membesar (mis. hanya sisipan prompt), hasilnya 0.
pub fn saved_tokens(estimate_before: u64, estimate_after: u64, actual_prompt_tokens: u64) -> u64 {
    let saved = estimate_before.saturating_sub(estimate_after);
    if saved == 0 || actual_prompt_tokens == 0 || estimate_after == 0 {
        return saved;
    }
    let scaled = saved as u128 * actual_prompt_tokens as u128 / estimate_after as u128;
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

/// Estimasi token prompt dari body request (OpenAI/Claude/Gemini/Responses).
fn estimate_prompt_tokens(body: &Value) -> u64 {
    let mut chars = 0u64;
    for key in [
        "messages", "system", "input", "contents", "systemInstruction", "instructions", "prompt",
    ] {
        if let Some(v) = body.get(key) {
            chars += text_chars(v);
        }
    }
    // Definisi tool dan schema ikut ditagih provider sebagai prompt: hitung ukuran
    // serialisasinya, bukan hanya field teks.
    for key in ["tools", "functions", "response_format", "tool_config", "toolConfig", "generationConfig"] {
        if let Some(v) = body.get(key) {
            chars += v.to_string().len() as u64;
        }
    }
    chars.div_ceil(4)
}

fn text_chars(value: &Value) -> u64 {
    match value {
        Value::String(s) => s.chars().count() as u64,
        Value::Array(items) => items.iter().map(text_chars).sum(),
        Value::Object(map) => map
            .iter()
            .filter(|(k, _)| {
                matches!(k.as_str(), "content" | "text" | "parts" | "input" | "arguments")
            })
            .map(|(_, v)| text_chars(v))
            .sum(),
        _ => 0,
    }
}

/// Langkah sinkron dijalankan di bawah `catch_unwind`: panic berarti body tidak diubah.
fn guarded(body: &mut Value, step: impl FnOnce(&mut Value) -> bool) -> bool {
    let mut candidate = body.clone();
    match catch_unwind(AssertUnwindSafe(|| step(&mut candidate))) {
        Ok(true) => {
            *body = candidate;
            true
        }
        _ => false,
    }
}

/// Jalankan semua mode yang aktif pada body sumber.
pub async fn apply(
    body: &Value,
    source: Format,
    cfg: &TokenSaverConfig,
) -> Outcome {
    if !cfg.is_active() {
        return Outcome::untouched(body);
    }
    let estimate_before = estimate_prompt_tokens(body);
    let mut out = body.clone();
    let mut modes = Vec::new();

    if cfg.rtk && guarded(&mut out, |b| rtk::compress_body(b, source, cfg.rtk_min_chars)) {
        modes.push("rtk");
    }

    if cfg.headroom {
        if let Some(compressed) = headroom::compress(&cfg.headroom_url, &out, source, cfg.headroom_timeout_ms).await {
            out = compressed;
            modes.push("headroom");
        }
    }

    if let Some(text) = prompts::system_text(cfg) {
        if guarded(&mut out, |b| prompts::inject(b, source, &text)) {
            if cfg.caveman.is_some() {
                modes.push("caveman");
            }
            if cfg.ponytail.is_some() {
                modes.push("ponytail");
            }
            if cfg.custom_prompt.is_some() {
                modes.push("custom_prompt");
            }
        }
    }

    let estimate_after = estimate_prompt_tokens(&out);
    Outcome { body: out, modes, estimate_before, estimate_after }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_keys_mean_everything_off() {
        let cfg = TokenSaverConfig::from_settings(&json!({}));
        assert!(!cfg.is_active());
        assert_eq!(cfg, TokenSaverConfig::default());
    }

    #[test]
    fn reads_9router_style_keys() {
        let cfg = TokenSaverConfig::from_settings(&json!({
            "rtkEnabled": true,
            "headroomEnabled": true,
            "headroomTimeoutMs": 99_999,
            "cavemanEnabled": true,
            "cavemanLevel": "ultra",
            "ponytailEnabled": true,
            "ponytailLevel": "weird",
            "customPromptEnabled": true,
            "customPrompt": "  Prefer editing existing files.  "
        }));
        assert!(cfg.rtk && cfg.headroom);
        assert_eq!(cfg.headroom_timeout_ms, 15_000);
        assert_eq!(cfg.caveman, Some(Level::Ultra));
        assert_eq!(cfg.ponytail, Some(Level::Full));
        assert_eq!(cfg.custom_prompt.as_deref(), Some("Prefer editing existing files."));
    }

    #[test]
    fn custom_prompt_needs_toggle_and_text() {
        let off = TokenSaverConfig::from_settings(&json!({ "customPrompt": "x" }));
        assert!(off.custom_prompt.is_none());
        let empty = TokenSaverConfig::from_settings(&json!({ "customPromptEnabled": true, "customPrompt": "   " }));
        assert!(empty.custom_prompt.is_none());
        let long = "a".repeat(CUSTOM_PROMPT_MAX_CHARS + 50);
        let capped = TokenSaverConfig::from_settings(&json!({ "customPromptEnabled": true, "customPrompt": long }));
        assert_eq!(capped.custom_prompt.unwrap().chars().count(), CUSTOM_PROMPT_MAX_CHARS);
    }

    #[test]
    fn bypass_header_values() {
        let mut h = BTreeMap::new();
        assert!(!bypassed(&h));
        h.insert(BYPASS_HEADER.to_string(), "OFF".to_string());
        assert!(bypassed(&h));
        h.insert(BYPASS_HEADER.to_string(), "on".to_string());
        assert!(!bypassed(&h));
    }

    #[test]
    fn saved_tokens_are_calibrated_and_never_negative() {
        let o = Outcome { body: json!({}), modes: vec![], estimate_before: 1000, estimate_after: 400 };
        assert_eq!(o.saved_estimate(), 600);
        assert_eq!(o.saved_tokens(0), 600);
        assert_eq!(o.saved_tokens(800), 1200);
        let grew = Outcome { body: json!({}), modes: vec![], estimate_before: 100, estimate_after: 150 };
        assert_eq!(grew.saved_tokens(500), 0);
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    #[test]
    fn inactive_config_returns_body_unchanged() {
        let body = json!({ "model": "m", "messages": [{ "role": "user", "content": "hi" }] });
        let out = block_on(apply(&body, Format::Openai, &TokenSaverConfig::default()));
        assert_eq!(out.body, body);
        assert!(out.modes.is_empty());
        assert_eq!(out.saved_estimate(), 0);
    }

    #[test]
    fn pipeline_is_deterministic_for_prompt_caching() {
        let log: String = (0..600).map(|i| format!("line {i} ok\n")).collect();
        let body = json!({
            "model": "m",
            "messages": [
                { "role": "user", "content": "run tests" },
                { "role": "assistant", "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "sh", "arguments": "{}" } }] },
                { "role": "tool", "tool_call_id": "c1", "content": log }
            ]
        });
        let cfg = TokenSaverConfig {
            rtk: true,
            caveman: Some(Level::Full),
            custom_prompt: Some("Be nice.".into()),
            ..TokenSaverConfig::default()
        };
        let a = block_on(apply(&body, Format::Openai, &cfg));
        let b = block_on(apply(&body, Format::Openai, &cfg));
        assert_eq!(a.body, b.body);
        assert_eq!(a.modes, vec!["rtk", "caveman", "custom_prompt"]);
        assert!(a.saved_estimate() > 0);
        assert_eq!(a.body["messages"][0]["role"], "system");
    }
}
