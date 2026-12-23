//! Format detection + transport resolution — port `open-sse/services/provider.js`
//! + subset `open-sse/utils/clientDetector.js` (Fase 4C). Murni.

use serde_json::Value;

use crate::executor::Credentials;
use crate::registry::Provider;
use crate::translator::openai_claude::strip_thinking_suffix;
use crate::wire::Format;

/// `detectFormat(body)` — deteksi format request klien dari struktur body.
pub fn detect_format(body: &Value) -> Format {
    if !body.is_object() {
        return Format::Openai;
    }
    // OpenAI Responses API: punya input (array/string) tanpa messages.
    if body.get("input").is_some()
        && (body.get("input").and_then(Value::as_array).is_some()
            || body.get("input").and_then(Value::as_str).is_some())
        && body.get("messages").is_none()
    {
        return Format::OpenaiResponses;
    }
    // Antigravity: body.request.contents + userAgent === "antigravity".
    if body.get("request").and_then(|r| r.get("contents")).is_some()
        && body.get("userAgent").and_then(Value::as_str) == Some("antigravity")
    {
        return Format::Antigravity;
    }
    // Gemini: punya contents array.
    if let Some(contents) = body.get("contents") {
        if contents.is_array() {
            return Format::Gemini;
        }
    }
    // OpenAI-specific indicators (cek SEBELUM Claude).
    if body.get("stream_options").is_some()
        || body.get("response_format").is_some()
        || body.get("logprobs").is_some()
        || body.get("top_logprobs").is_some()
        || body.get("n").is_some()
        || body.get("presence_penalty").is_some()
        || body.get("frequency_penalty").is_some()
        || body.get("logit_bias").is_some()
        || body.get("user").is_some()
    {
        return Format::Openai;
    }
    // Claude: messages dengan content array mengikuti struktur Claude.
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        if let Some(first_msg) = messages.first() {
            if let Some(content) = first_msg.get("content").and_then(Value::as_array) {
                if let Some(first_content) = content.first() {
                    if first_content.get("type").and_then(Value::as_str) == Some("text")
                        && !body.get("model").and_then(Value::as_str).map(|m| m.contains('/')).unwrap_or(false)
                    {
                        if body.get("system").is_some() || body.get("anthropic_version").is_some() {
                            return Format::Claude;
                        }
                        let has_claude_image = content.iter().any(|c| {
                            c.get("type").and_then(Value::as_str) == Some("image")
                                && c.get("source").and_then(|s| s.get("type")).and_then(Value::as_str) == Some("base64")
                        });
                        let has_openai_image = content.iter().any(|c| {
                            c.get("type").and_then(Value::as_str) == Some("image_url")
                                && c.get("image_url").and_then(|i| i.get("url")).is_some()
                        });
                        if has_claude_image {
                            return Format::Claude;
                        }
                        if has_openai_image {
                            return Format::Openai;
                        }
                        let has_claude_tool = content.iter().any(|c| {
                            matches!(
                                c.get("type").and_then(Value::as_str),
                                Some("tool_use") | Some("tool_result")
                            )
                        });
                        if has_claude_tool {
                            return Format::Claude;
                        }
                    }
                }
            }
            if body.get("system").is_some() || body.get("anthropic_version").is_some() {
                return Format::Claude;
            }
        }
    }
    Format::Openai
}

/// `resolveTransport(provider, sourceFormat)` — transport multi-endpoint yang
/// format-nya cocok sourceFormat, else null.
pub fn resolve_transport(provider: &Provider, source_format: Format) -> Option<&Value> {
    provider
        .transports
        .iter()
        .find(|t| t.get("format").and_then(Value::as_str).and_then(|s| s.parse().ok()) == Some(source_format))
}

/// `getTargetFormat(provider, credentials)` — format upstream target.
pub fn get_target_format(provider: &Provider, credentials: &Credentials) -> Format {
    // openai-compatible-*: apiType dari providerSpecificData, else substring id.
    if provider.id.starts_with("openai-compatible-") {
        let api_type = credentials
            .provider_specific_data
            .get("apiType")
            .and_then(Value::as_str);
        return match api_type {
            Some("responses") => Format::OpenaiResponses,
            _ => {
                if provider.id.contains("responses") {
                    Format::OpenaiResponses
                } else {
                    Format::Openai
                }
            }
        };
    }
    if provider.id.starts_with("anthropic-compatible-") {
        return Format::Claude;
    }
    provider
        .transport
        .get("format")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Format>().ok())
        .unwrap_or(Format::Openai)
}

/// Format yang diterima satu model: `(targetFormat, supportedFormats)` dari
/// `config/providerModels.js`. Daftar kosong berarti model tidak membatasi.
pub fn model_formats(provider: &Provider, model: &str) -> (Option<Format>, Vec<Format>) {
    let base = strip_thinking_suffix(model);
    let parse = |s: &String| s.parse::<Format>().ok();
    if let Some(entry) = provider.models.iter().find(|m| m.id == base) {
        if entry.target_format.is_some() || !entry.supported_formats.is_empty() {
            return (
                entry.target_format.as_ref().and_then(parse),
                entry.supported_formats.iter().filter_map(parse).collect(),
            );
        }
    }
    if !matches!(provider.id.as_str(), "opencode-go" | "opencode-zen") {
        return (None, Vec::new());
    }
    // Model baru di katalog OpenCode yang belum ada di registry: tebak dari keluarganya.
    let id = base.to_ascii_lowercase();
    let starts = |names: &[&str]| names.iter().any(|name| id.starts_with(name));
    let supported = if starts(&["grok", "gpt", "muse-spark", "muse_spark", "musespark"]) {
        vec![Format::OpenaiResponses]
    } else if starts(&["deepseek-v4-pro", "deepseek-v4-flash"]) {
        vec![Format::Openai, Format::Claude, Format::OpenaiResponses]
    } else if starts(&["minimax", "qwen"]) {
        vec![Format::Openai, Format::Claude]
    } else if starts(&["claude-"]) {
        vec![Format::Claude]
    } else {
        vec![Format::Openai]
    };
    (Some(supported[0]), supported)
}

/// `detectClientTool` — subset `open-sse/utils/clientDetector.js`.
/// headers: map lowercase key → value. body: request body.
pub fn detect_client_tool(headers: &std::collections::BTreeMap<String, String>, body: &Value) -> Option<&'static str> {
    let get = |key: &str| headers.get(key).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let ua = get("user-agent");
    let x_app = get("x-app");
    let openai_intent = get("openai-intent");
    let initiator = get("x-initiator");
    let originator = get("originator");

    if body.get("userAgent").and_then(Value::as_str) == Some("antigravity") {
        return Some("antigravity");
    }
    if ua.contains("githubcopilotchat") || openai_intent == "conversation-panel" || initiator == "user" {
        return Some("github-copilot");
    }
    if ua.contains("claude-cli") || ua.contains("claude-code") || x_app == "cli" {
        return Some("claude");
    }
    if ua.contains("gemini-cli") {
        return Some("gemini-cli");
    }
    if ua.contains("codex-tui")
        || ua.contains("codex-cli")
        || ua.contains("codex_cli_rs")
        || ua.contains("codex desktop")
        || originator.starts_with("codex_")
    {
        return Some("codex");
    }
    if ua.contains("deepseek-tui") {
        return Some("deepseek-tui");
    }
    None
}

/// `isNativePassthrough(clientTool, provider)` — pasangan CLI↔provider native.
pub fn is_native_passthrough(client_tool: Option<&str>, provider: &str) -> bool {
    let Some(client_tool) = client_tool else {
        return false;
    };
    let native: &[&str] = match client_tool {
        "claude" => &["claude", "anthropic"],
        "gemini-cli" => &["gemini-cli"],
        "antigravity" => &["antigravity"],
        "codex" => &["codex"],
        _ => return false,
    };
    let normalized = if provider.starts_with("anthropic-compatible") {
        "anthropic"
    } else {
        provider
    };
    native.contains(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_format_openai_responses() {
        let body = serde_json::json!({ "input": "hello" });
        assert_eq!(detect_format(&body), Format::OpenaiResponses);
    }

    #[test]
    fn provider_format_wins_over_its_first_extra_transport() {
        let provider = |id| crate::registry::Registry::global().get_by_id(id).unwrap();
        let none = Credentials::none();
        assert_eq!(get_target_format(provider("glm"), &none), Format::Claude);
        assert_eq!(get_target_format(provider("deepseek"), &none), Format::Openai);
        assert_eq!(get_target_format(provider("codex"), &none), Format::OpenaiResponses);
    }

    #[test]
    fn model_formats_follow_registry_then_family() {
        let go = crate::registry::Registry::global().get_by_id("opencode-go").unwrap();
        assert_eq!(model_formats(go, "glm-5.3").1, vec![Format::Openai]);
        assert!(model_formats(go, "deepseek-v4-pro(high)").1.contains(&Format::Claude));
        assert_eq!(model_formats(go, "claude-baru-99").0, Some(Format::Claude));
        let ds = crate::registry::Registry::global().get_by_id("deepseek").unwrap();
        assert_eq!(model_formats(ds, "apa-saja"), (None, vec![]));
    }
}