//! Kiro constants + helper (`config/kiroConstants.js` + bagian
//! `thinkingUnified.js` yang dipakai Kiro).
//!
//! Kiro upstream tidak mengenali id model `-agentic`; suffix itu fiksi 9router
//! dan harus dilepas sebelum request keluar. Fungsi di sini juga menangani
//! normalisasi id Anthropic (`claude-sonnet-4-5-20250929` → `claude-sonnet-4.5`,
//! Kiro menolak snapshot suffix dengan 400 INVALID_MODEL_ID), intent thinking,
//! dan `additionalModelRequestFields` skema GPT/Claude.

use serde_json::{json, Value};

pub const KIRO_AGENTIC_SUFFIX: &str = "-agentic";
pub const KIRO_THINKING_SUFFIX: &str = "-thinking";
pub const KIRO_THINKING_BUDGET_DEFAULT: i64 = 16_000;

/// `KIRO_DEFAULT_PROFILE_ARNS` — ARN profile CodeWhisperer publik (us-east-1).
pub const KIRO_DEFAULT_PROFILE_ARN_BUILDER_ID: &str =
    "arn:aws:codewhisperer:us-east-1:638616132270:profile/AAAACCCCXXXX";
pub const KIRO_DEFAULT_PROFILE_ARN_SOCIAL: &str =
    "arn:aws:codewhisperer:us-east-1:699475941385:profile/EHGA3GRVQMUK";

/// `resolveDefaultProfileArn()`: google/github → profile social, selain itu builder-id.
pub fn resolve_default_profile_arn(auth_method: &str) -> &'static str {
    if auth_method == "google" || auth_method == "github" {
        KIRO_DEFAULT_PROFILE_ARN_SOCIAL
    } else {
        KIRO_DEFAULT_PROFILE_ARN_BUILDER_ID
    }
}

/// `LEVEL_TO_BUDGET` (`concerns/thinking.js`) — level diskrit → budget token.
fn level_to_budget(level: &str) -> Option<i64> {
    match level {
        "none" => Some(0),
        "minimal" => Some(512),
        "low" => Some(1_024),
        "medium" => Some(8_192),
        "high" => Some(24_576),
        "xhigh" => Some(32_768),
        "max" => Some(128_000),
        _ => None,
    }
}

/// `buildThinkingSystemPrefix()`: tag legacy yang menyalakan reasoning Kiro.
/// `Number(budget) || default` lalu clamp 1..32000.
pub fn build_thinking_system_prefix(budget: i64) -> String {
    let effective = if budget == 0 { KIRO_THINKING_BUDGET_DEFAULT } else { budget };
    let safe = effective.clamp(1, 32_000);
    format!("<thinking_mode>enabled</thinking_mode>\n<max_thinking_length>{safe}</max_thinking_length>")
}

/// `parseSuffix()` (`thinkingUnified.js`): `model(value)` → (cleanModel, override).
/// value: `none|off` | `auto` | `ultra` | angka (budget) | level diskrit.
/// Override `null` tetap memotong cleanModel — suffix diconsumsi walau tak dikenal.
pub fn parse_suffix(model: &str) -> (String, Option<SuffixOverride>) {
    let trimmed = model.trim_end();
    // Regex referensi: ^(.*)\(([^()]+)\)\s*$ — greedy sebelum tanda kurung.
    let Some(open) = trimmed.rfind('(') else {
        return (model.to_string(), None);
    };
    if !trimmed.ends_with(')') || open == 0 {
        return (model.to_string(), None);
    }
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    if inner.is_empty() || inner.chars().any(|c| c == '(' || c == ')') {
        return (model.to_string(), None);
    }
    let clean_model = trimmed[..open].trim().to_string();
    let raw = inner.trim().to_lowercase();
    let override_kind = match raw.as_str() {
        "none" | "off" => Some(SuffixOverride::None),
        "auto" => Some(SuffixOverride::Auto),
        "ultra" => Some(SuffixOverride::Level("ultra".to_string())),
        digit if !digit.is_empty() && digit.chars().all(|c| c.is_ascii_digit()) => {
            digit.parse::<i64>().ok().map(SuffixOverride::Budget)
        }
        level if level_to_budget(level).is_some() => Some(SuffixOverride::Level(level.to_string())),
        _ => None,
    };
    (clean_model, override_kind)
}

/// Override dari suffix `model(...)`; mode mengikuti `thinkingUnified.js`.
#[derive(Debug, Clone, PartialEq)]
pub enum SuffixOverride {
    None,
    Auto,
    Budget(i64),
    Level(String),
}

/// `resolveKiroModelIntent()`: suffix model diconsums, upstream id dinormalisasi.
pub struct KiroModelIntent {
    /// Model setelah suffix dilepas (belum dinormalisasi ke alias Kiro).
    pub model: String,
    /// Id upstream final.
    pub upstream: String,
    pub agentic: bool,
    pub thinking: bool,
    pub thinking_override: Option<SuffixOverride>,
}

pub fn resolve_kiro_model_intent(model: &str) -> KiroModelIntent {
    let (clean_model, override_kind) = parse_suffix(model);
    let mut upstream = clean_model.clone();
    let mut agentic = false;
    let mut thinking = false;
    // resolveKiroModel(): agentic dilepas dulu, lalu thinking.
    if upstream.ends_with(KIRO_AGENTIC_SUFFIX) {
        agentic = true;
        upstream = upstream[..upstream.len() - KIRO_AGENTIC_SUFFIX.len()].to_string();
    }
    if upstream.ends_with(KIRO_THINKING_SUFFIX) {
        thinking = true;
        upstream = upstream[..upstream.len() - KIRO_THINKING_SUFFIX.len()].to_string();
    }
    KiroModelIntent {
        model: clean_model,
        upstream: normalize_kiro_upstream_model_id(&upstream),
        agentic,
        thinking,
        thinking_override: override_kind,
    }
}

/// `normalizeKiroUpstreamModelId()`: id Anthropic → alias Kiro (keyword match,
/// snapshot suffix `-12345678` dilepas). Id tak dikenal lewat apa adanya.
pub fn normalize_kiro_upstream_model_id(model: &str) -> String {
    if model.is_empty() {
        return model.to_string();
    }
    let lowered = model.to_lowercase();
    // Lepas Anthropic snapshot suffix `-YYYYMMDD` (8 digit).
    let bytes = lowered.as_bytes();
    let id = if lowered.len() > 8
        && bytes[lowered.len() - 9] == b'-'
        && bytes[lowered.len() - 8..].iter().all(|c| c.is_ascii_digit())
    {
        lowered[..lowered.len() - 9].to_string()
    } else {
        lowered
    };

    let has = |needle: &str| id.contains(needle);
    if has("sonnet") {
        if has("5.5") || has("5-5") {
            return "claude-sonnet-5.5".into();
        }
        if has("4.6") || has("4-6") {
            return "claude-sonnet-4.6".into();
        }
        if has("sonnet-5") || has("sonnet.5") {
            return "claude-sonnet-5".into();
        }
        if has("4.5") || has("4-5") {
            return "claude-sonnet-4.5".into();
        }
        if has("sonnet-4") || has("sonnet.4") {
            return "claude-sonnet-4".into();
        }
        return "claude-sonnet-4.5".into();
    }
    if has("fable") {
        return "claude-fable-5".into();
    }
    if has("opus") {
        if has("5.5") || has("5-5") {
            return "claude-opus-5.5".into();
        }
        if has("opus-5") || has("opus.5") || has("opus 5") {
            return "claude-opus-5".into();
        }
        if has("4.8") || has("4-8") {
            return "claude-opus-4.8".into();
        }
        if has("4.7") || has("4-7") {
            return "claude-opus-4.7".into();
        }
        if has("4.5") || has("4-5") {
            return "claude-opus-4.5".into();
        }
        return "claude-opus-4.6".into();
    }
    if has("haiku") {
        return if has("5.5") || has("5-5") {
            "claude-haiku-5.5".into()
        } else {
            "claude-haiku-4.5".into()
        };
    }
    if id == "auto" {
        return "auto".into();
    }
    if has("deepseek") {
        return "deepseek-3.2".into();
    }
    if has("glm") {
        return "glm-5".into();
    }
    if has("minimax") {
        return if has("2.5") || has("2-5") {
            "minimax-m2.5".into()
        } else {
            "minimax-m2.1".into()
        };
    }
    if has("qwen") {
        return "qwen3-coder-next".into();
    }
    if has("kimi") {
        return "kimi-k3".into();
    }
    if has("gpt") {
        if has("terra") {
            return "gpt-5.6-terra".into();
        }
        if has("luna") {
            return "gpt-5.6-luna".into();
        }
        if has("sol") || has("5.6") || has("5-6") {
            return "gpt-5.6-sol".into();
        }
        return model.to_string();
    }
    model.to_string()
}

/// `applyKiroThinkingOverride()`: suffix model diterapkan ke salinan body.
pub fn apply_kiro_thinking_override(body: &Value, override_kind: Option<&SuffixOverride>) -> Value {
    let Some(kind) = override_kind else {
        return body.clone();
    };
    let mut next = body.clone();
    let Some(obj) = next.as_object_mut() else {
        return next;
    };
    match kind {
        SuffixOverride::Budget(budget) => {
            obj.remove("output_config");
            obj.remove("reasoning_effort");
            obj.remove("reasoning");
            obj.insert("thinking".into(), json!({ "type": "enabled", "budget_tokens": budget }));
        }
        // mode none/auto dipetakan langsung ke effort; mode level memakai
        // nama level-nya.
        SuffixOverride::None => {
            obj.insert("output_config".into(), merge_output_config_effort(body, "none"));
        }
        SuffixOverride::Auto => {
            obj.insert("output_config".into(), merge_output_config_effort(body, "auto"));
        }
        SuffixOverride::Level(level) => {
            obj.insert("output_config".into(), merge_output_config_effort(body, level));
        }
    }
    next
}

fn merge_output_config_effort(body: &Value, effort: &str) -> Value {
    let mut out = body
        .get("output_config")
        .cloned()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    out.insert("effort".into(), json!(effort));
    Value::Object(out)
}

/// Intent thinking dari body campuran (post-translation), bentuk
/// `extractThinking()` (`thinkingUnified.js`) yang dipakai Kiro.
pub struct ThinkingIntent {
    pub mode: String,
    pub level: Option<String>,
    pub budget: Option<i64>,
}

impl ThinkingIntent {
    fn none() -> Self {
        Self { mode: "none".into(), level: None, budget: None }
    }
    fn auto() -> Self {
        Self { mode: "auto".into(), level: None, budget: None }
    }
    fn level(level: &str) -> Self {
        Self { mode: "level".into(), level: Some(level.to_string()), budget: None }
    }
    fn budget(budget: i64) -> Self {
        Self { mode: "budget".into(), level: None, budget: Some(budget) }
    }
}

/// `effort` string → intent; `none|off` → none, `auto` → auto, lainnya → level.
fn effort_string_to_intent(effort: &str) -> Option<ThinkingIntent> {
    if effort.is_empty() {
        return None;
    }
    let e = effort.to_lowercase();
    match e.as_str() {
        "none" | "off" => Some(ThinkingIntent::none()),
        "auto" => Some(ThinkingIntent::auto()),
        other => Some(ThinkingIntent::level(other)),
    }
}

/// `extractThinking()` — urutan bentuk sama persis dengan referensi:
/// output_config.effort → reasoning_effort/reasoning.effort → thinking →
/// thinkingConfig (top-level/generationConfig/request) → enable_thinking.
pub fn extract_thinking(body: &Value) -> Option<ThinkingIntent> {
    if !body.is_object() {
        return None;
    }

    // Claude output_config.effort — prioritas di atas adaptive thinking.
    if let Some(effort) = body
        .get("output_config")
        .and_then(|oc| oc.get("effort"))
        .and_then(|v| v.as_str())
    {
        return effort_string_to_intent(effort);
    }

    // OpenAI chat / Responses: cek effort dulu (zai mengirim thinking object
    // DAN reasoning.effort).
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
        return effort_string_to_intent(&effort);
    }

    // Claude shape.
    if let Some(thinking) = body.get("thinking").filter(|t| t.is_object()) {
        let kind = thinking.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if kind == "disabled" {
            return Some(ThinkingIntent::none());
        }
        if kind == "adaptive" || kind == "enabled" {
            if let Some(budget) = thinking.get("budget_tokens").and_then(|b| b.as_i64()) {
                if budget > 0 {
                    return Some(ThinkingIntent::budget(budget));
                }
            }
            return Some(ThinkingIntent::auto());
        }
    }

    // Gemini shape (top-level, generationConfig, atau envelope request).
    let thinking_config = body
        .get("thinkingConfig")
        .or_else(|| {
            body.get("generationConfig")
                .and_then(|g| g.get("thinkingConfig"))
        })
        .or_else(|| {
            body.get("request")
                .and_then(|r| r.get("generationConfig"))
                .and_then(|g| g.get("thinkingConfig"))
        })
        .filter(|tc| tc.is_object())
        .cloned();
    if let Some(config) = thinking_config {
        if let Some(level) = config.get("thinkingLevel").and_then(|l| l.as_str()) {
            return Some(ThinkingIntent::level(&level.to_lowercase()));
        }
        if let Some(budget) = config.get("thinkingBudget") {
            let value = budget.as_i64().or_else(|| budget.as_f64().map(|f| f as i64));
            if let Some(value) = value {
                if value == 0 {
                    return Some(ThinkingIntent::none());
                }
                if value < 0 {
                    return Some(ThinkingIntent::auto());
                }
                return Some(ThinkingIntent::budget(value));
            }
        }
    }

    // Qwen shape.
    if body.get("enable_thinking") == Some(&json!(false)) {
        return Some(ThinkingIntent::none());
    }
    if body.get("enable_thinking") == Some(&json!(true)) {
        if let Some(budget) = body.get("thinking_budget").and_then(|b| b.as_i64()) {
            if budget > 0 {
                return Some(ThinkingIntent::budget(budget));
            }
        }
        return Some(ThinkingIntent::auto());
    }

    None
}

/// `resolveKiroThinkingBudget()`: null = thinking mati.
pub fn resolve_kiro_thinking_budget(body: &Value, headers: Option<&Value>, model: &str) -> Option<i64> {
    if let Some(intent) = extract_thinking(body) {
        return match intent.mode.as_str() {
            "none" => None,
            "level" if intent.level.as_deref() == Some("disabled") => None,
            "budget" => intent.budget,
            "level" => intent
                .level
                .as_deref()
                .and_then(level_to_budget)
                .or(Some(KIRO_THINKING_BUDGET_DEFAULT)),
            _ => Some(KIRO_THINKING_BUDGET_DEFAULT),
        };
    }

    // Header Anthropic-Beta: interleaved-thinking menyalakan thinking.
    if let Some(beta) = header_value(headers, "anthropic-beta") {
        if beta.to_lowercase().contains("interleaved-thinking") {
            return Some(KIRO_THINKING_BUDGET_DEFAULT);
        }
    }

    if contains_thinking_mode_tag(body) {
        return Some(KIRO_THINKING_BUDGET_DEFAULT);
    }

    let lowered = model.to_lowercase();
    if lowered.contains("thinking") || lowered.contains("-reason") {
        return Some(KIRO_THINKING_BUDGET_DEFAULT);
    }
    None
}

/// Baca header dari `rawHeaders` object JSON (key kapital apa pun).
pub fn header_value(headers: Option<&Value>, name: &str) -> Option<String> {
    let map = headers?.as_object()?;
    map.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| value.as_str())
        .map(str::to_string)
}

fn contains_tag_in_text(text: &str) -> bool {
    if !text.contains("<thinking_mode>") {
        return false;
    }
    text.contains("<thinking_mode>enabled</thinking_mode>")
        || text.contains("<thinking_mode>interleaved</thinking_mode>")
}

fn contains_thinking_mode_tag(body: &Value) -> bool {
    if let Some(messages) = body.get("messages").and_then(|m| m.as_array()) {
        for msg in messages {
            let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("");
            if role != "system" && role != "user" {
                continue;
            }
            match msg.get("content") {
                Some(Value::String(text)) => {
                    if contains_tag_in_text(text) {
                        return true;
                    }
                }
                Some(Value::Array(parts)) => {
                    for part in parts {
                        if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                            if contains_tag_in_text(text) {
                                return true;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(Value::String(system)) = body.get("system") {
        return contains_tag_in_text(system);
    }
    false
}

/// `parseClaudeVersion()` — `(major, Option<minor>)` dari id model.
fn parse_claude_version(model: &str) -> Option<(i64, Option<i64>)> {
    let normalized = model.to_lowercase().replace('-', ".");
    // Pola referensi: (?:^|[/.])claude(?:[/.][a-z]+)*[/.](\d+)(?:[/.](\d+))?(?:[/.]|$)
    let tokens: Vec<&str> = normalized
        .split(|c| c == '/' || c == '.')
        .filter(|t| !t.is_empty())
        .collect();
    let at = tokens.iter().position(|t| *t == "claude")?;
    let mut rest = &tokens[at + 1..];
    // Lewati segmen huruf (sonnet/opus/haiku/fable).
    while rest
        .first()
        .is_some_and(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_lowercase()))
    {
        rest = &rest[1..];
    }
    let major: i64 = rest.first()?.parse().ok()?;
    if major <= 0 {
        return None;
    }
    let minor = rest.get(1).and_then(|t| t.parse::<i64>().ok());
    Some((major, minor))
}

/// 4.6 ke bawah tidak punya tier xhigh; model tak dikenal konservatif.
fn kiro_model_lacks_xhigh(model: &str) -> bool {
    match parse_claude_version(model) {
        None => true,
        Some((major, minor)) => major == 4 && minor.is_some_and(|m| m <= 6),
    }
}

/// `extractKiroEffortLevel()` untuk jalur Claude (`output_config`).
fn extract_kiro_effort_level(body: &Value, model: &str) -> Option<String> {
    let effort = body
        .get("output_config")
        .and_then(|o| o.get("effort"))
        .or_else(|| body.get("reasoning_effort"))
        .or_else(|| {
            body.get("reasoning")
                .filter(|r| r.is_object())
                .and_then(|r| r.get("effort"))
        })
        .and_then(|e| e.as_str())?;
    let normalized = effort.to_lowercase();
    match normalized.as_str() {
        "none" | "off" | "disabled" => None,
        "xhigh" => Some(if kiro_model_lacks_xhigh(model) { "high".into() } else { "xhigh".into() }),
        "max" => Some("max".into()),
        "low" | "medium" | "high" => Some(normalized),
        _ => None,
    }
}

/// `extractKiroGptEffortLevel()` untuk jalur GPT (`reasoning`).
fn extract_kiro_gpt_effort_level(body: &Value) -> Option<String> {
    let effort = body
        .get("output_config")
        .and_then(|o| o.get("effort"))
        .or_else(|| body.get("reasoning_effort"))
        .or_else(|| {
            body.get("reasoning")
                .filter(|r| r.is_object())
                .and_then(|r| r.get("effort"))
        })
        .and_then(|e| e.as_str())?;
    let normalized = effort.to_lowercase();
    match normalized.as_str() {
        "max" => Some("xhigh".into()),
        // Kiro CLI tidak punya nilai wire "none" untuk GPT; dihilangkan.
        "low" | "medium" | "high" | "xhigh" => Some(normalized),
        _ => None,
    }
}

/// `resolveKiroEffortPath()`: skema effort yang dipakai model.
/// `Some("reasoning")` untuk GPT-5.6, `Some("output_config")` untuk Claude 4.6+,
/// `None` untuk model tanpa dukungan.
pub fn resolve_kiro_effort_path(model: &str) -> Option<&'static str> {
    let normalized = model.to_lowercase().replace('-', ".");
    // (?:^|[/.])gpt[/.]5[/.]6(?:[/.]|$)
    let tokens: Vec<&str> = normalized
        .split(|c| c == '/' || c == '.')
        .filter(|t| !t.is_empty())
        .collect();
    for window in tokens.windows(3) {
        if window == ["gpt", "5", "6"] {
            return Some("reasoning");
        }
    }
    if !normalized.contains("claude") {
        return None;
    }
    let (major, minor) = parse_claude_version(model)?;
    let date_suffix_minor = minor.is_some_and(|m| m >= 1000);
    // Kiro menolak additionalModelRequestFields pada 4.5 legacy; model baru
    // default didukung supaya rilis berikut tidak perlu update allowlist.
    if major < 4
        || (major == 4 && (minor.is_none() || minor.is_some_and(|m| m <= 5) || date_suffix_minor))
    {
        None
    } else {
        Some("output_config")
    }
}

/// `buildKiroAdditionalModelRequestFields()`: fields native per skema.
pub fn build_kiro_additional_model_request_fields(
    body: &Value,
    effort_path: &str,
    model: &str,
) -> Option<Value> {
    let effort = if effort_path == "reasoning" {
        extract_kiro_gpt_effort_level(body)
    } else {
        extract_kiro_effort_level(body, model)
    }?;
    if effort_path == "reasoning" {
        // Mirrors Kiro CLI/KAS buildEffortRequestFields("reasoning") untuk GPT.
        Some(json!({ "reasoning": { "effort": effort } }))
    } else {
        // Mirrors Kiro CLI/KAS buildEffortRequestFields("output_config").
        Some(json!({
            "thinking": { "type": "adaptive", "display": "summarized" },
            "output_config": { "effort": effort },
        }))
    }
}

pub fn build_kiro_additional_model_request_fields_for_model(body: &Value, model: &str) -> Option<Value> {
    let effort_path = resolve_kiro_effort_path(model)?;
    build_kiro_additional_model_request_fields(body, effort_path, model)
}

pub fn uses_kiro_native_gpt_effort(body: &Value, model: &str) -> bool {
    resolve_kiro_effort_path(model) == Some("reasoning")
        && extract_kiro_gpt_effort_level(body).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_suffix_and_normalizes_models() {
        assert_eq!(parse_suffix("claude-sonnet-4.5-thinking-agentic(high)").0, "claude-sonnet-4.5-thinking-agentic");
        assert_eq!(parse_suffix("m(8192)").1, Some(SuffixOverride::Budget(8192)));
        assert_eq!(parse_suffix("m(none)").1, Some(SuffixOverride::None));
        assert_eq!(parse_suffix("m(auto)").1, Some(SuffixOverride::Auto));
        assert_eq!(parse_suffix("m(ultra)").1, Some(SuffixOverride::Level("ultra".into())));
        // Suffix tak dikenal tetap dipotong, override null.
        assert_eq!(parse_suffix("m(unknown)"), ("m".to_string(), None));
        assert_eq!(parse_suffix("plain"), ("plain".to_string(), None));

        let intent = resolve_kiro_model_intent("claude-sonnet-4.5-thinking-agentic(high)");
        assert_eq!(intent.upstream, "claude-sonnet-4.5");
        assert!(intent.agentic && intent.thinking);

        assert_eq!(normalize_kiro_upstream_model_id("claude-sonnet-4-5-20250929"), "claude-sonnet-4.5");
        assert_eq!(normalize_kiro_upstream_model_id("gpt-5.6-sol"), "gpt-5.6-sol");
        assert_eq!(normalize_kiro_upstream_model_id("unknown-model"), "unknown-model");
    }

    #[test]
    fn effort_paths_match_reference() {
        assert_eq!(resolve_kiro_effort_path("claude-sonnet-4.5"), None);
        assert_eq!(resolve_kiro_effort_path("claude-sonnet-5"), Some("output_config"));
        assert_eq!(resolve_kiro_effort_path("gpt-5.6-sol"), Some("reasoning"));

        let body = json!({ "output_config": { "effort": "high" } });
        let fields = build_kiro_additional_model_request_fields_for_model(&body, "claude-sonnet-5");
        assert_eq!(
            fields.unwrap(),
            json!({ "thinking": { "type": "adaptive", "display": "summarized" }, "output_config": { "effort": "high" } })
        );

        let body = json!({ "output_config": { "effort": "low" } });
        let fields = build_kiro_additional_model_request_fields_for_model(&body, "gpt-5.6-sol");
        assert_eq!(fields.unwrap(), json!({ "reasoning": { "effort": "low" } }));
    }

    #[test]
    fn thinking_budget_resolution() {
        assert_eq!(resolve_kiro_thinking_budget(&json!({ "thinking": { "type": "disabled" } }), None, "m"), None);
        assert_eq!(
            resolve_kiro_thinking_budget(&json!({ "thinking": { "type": "enabled", "budget_tokens": 4096 } }), None, "m"),
            Some(4096)
        );
        assert_eq!(resolve_kiro_thinking_budget(&json!({ "reasoning_effort": "high" }), None, "m"), Some(24_576));
        assert_eq!(resolve_kiro_thinking_budget(&json!({ "output_config": { "effort": "off" } }), None, "m"), None);
        assert_eq!(resolve_kiro_thinking_budget(&json!({}), None, "claude-sonnet-4.5-thinking"), Some(16_000));
        assert_eq!(resolve_kiro_thinking_budget(&json!({}), None, "claude-sonnet-4.5"), None);

        // Header anthropic-beta menyalakan thinking.
        let headers = json!({ "anthropic-beta": "interleaved-thinking-2025-05-14" });
        assert_eq!(resolve_kiro_thinking_budget(&json!({}), Some(&headers), "m"), Some(16_000));

        // Tag di system content.
        let body = json!({ "messages": [{ "role": "system", "content": "x <thinking_mode>enabled</thinking_mode> y" }] });
        assert_eq!(resolve_kiro_thinking_budget(&body, None, "m"), Some(16_000));
    }
}
