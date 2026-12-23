//! Konstanta beta Anthropic + base URL compat — port `open-sse/providers/shared.js`.

/// `ANTHROPIC_API_VERSION` dari `open-sse/providers/shared.js`.
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";
/// `CLAUDE_CLI_VERSION` dari `open-sse/providers/shared.js`.
pub const CLAUDE_CLI_VERSION: &str = "2.1.280";
/// `OPENAI_COMPAT_BASE` — default base dynamic `openai-compatible-*`.
pub const OPENAI_COMPAT_BASE: &str = "https://api.openai.com/v1";
/// `ANTHROPIC_COMPAT_BASE` — default base dynamic `anthropic-compatible-*`.
pub const ANTHROPIC_COMPAT_BASE: &str = "https://api.anthropic.com/v1";
/// `KIMI_CODING_BASE_URL` dari `open-sse/providers/shared.js`.
pub const KIMI_CODING_BASE_URL: &str = "https://api.kimi.com/coding/v1/messages";

const ANTHROPIC_BETA_BASE: &[&str] = &[
    "claude-code-20250219",
    "oauth-2025-04-20",
    "interleaved-thinking-2025-05-14",
    "context-management-2025-06-27",
    "prompt-caching-scope-2026-01-05",
    "structured-outputs-2025-12-15",
    "fast-mode-2026-02-01",
    "redact-thinking-2026-02-12",
    "token-efficient-tools-2026-03-28",
];
const ANTHROPIC_BETA_HEAVY_AGENT: &[&str] = &["advanced-tool-use-2025-11-20", "effort-2025-11-24"];
const ANTHROPIC_BETA_REDACT_THINKING: &str = "redact-thinking-2026-02-12";

/// `wantsThinkingSummaries` dari `open-sse/providers/shared.js`.
pub fn wants_thinking_summaries(body: Option<&serde_json::Value>) -> bool {
    body.and_then(|b| b.get("thinking"))
        .and_then(|t| t.get("display"))
        .and_then(serde_json::Value::as_str)
        == Some("summarized")
}

/// `selectAnthropicBeta` dari `open-sse/providers/shared.js`.
pub fn select_anthropic_beta(model: &str, body: Option<&serde_json::Value>) -> String {
    let wants_summaries = wants_thinking_summaries(body);
    let mut flags: Vec<&str> = ANTHROPIC_BETA_BASE
        .iter()
        .copied()
        .filter(|flag| *flag != ANTHROPIC_BETA_REDACT_THINKING || !wants_summaries)
        .collect();
    // `/^claude-(opus|sonnet)/` (tanpa `regex` crate; model id dimulai claude-opus / claude-sonnet).
    let rest = model.strip_prefix("claude-").unwrap_or("");
    if rest.starts_with("opus") || rest.starts_with("sonnet") {
        flags.extend_from_slice(ANTHROPIC_BETA_HEAVY_AGENT);
    }
    flags.join(",")
}

/// `mergeAnthropicBeta(...values)` dari `open-sse/providers/shared.js`.
/// Menggabungkan beberapa string beta (dipisah koma), de-dup, pertahankan urutan.
pub fn merge_anthropic_beta(values: &[&str]) -> String {
    let mut seen: Vec<String> = Vec::new();
    for value in values {
        for flag in value.split(',').map(|f| f.trim()).filter(|f| !f.is_empty()) {
            if !seen.iter().any(|s| s == flag) {
                seen.push(flag.to_string());
            }
        }
    }
    seen.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beta_flags_match_reference() {
        assert_eq!(select_anthropic_beta("claude-sonnet-4", None),
            "claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,prompt-caching-scope-2026-01-05,structured-outputs-2025-12-15,fast-mode-2026-02-01,redact-thinking-2026-02-12,token-efficient-tools-2026-03-28,advanced-tool-use-2025-11-20,effort-2025-11-24");
        // redact-thinking dihilangkan bila klien minta ringkasan thinking.
        let body = serde_json::json!({"thinking": {"display": "summarized"}});
        let flags = select_anthropic_beta("claude-sonnet-4", Some(&body));
        assert!(!flags.contains(ANTHROPIC_BETA_REDACT_THINKING));
    }

    #[test]
    fn merge_dedups_and_orders() {
        assert_eq!(
            merge_anthropic_beta(&["a,b", "b", " c"]),
            "a,b,c"
        );
    }
}