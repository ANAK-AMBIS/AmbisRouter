//! GitHub Copilot — port `open-sse/executors/github.js`
//! (buildUrl/buildHeaders + transform murni).
//!
//! Device-flow OAuth + refresh token = Fase 6 (tidak di sini). Deterministik:
//! `x-request-id` diterima sebagai argumen, bukan `crypto.randomUUID()`.

use super::credentials::Credentials;
use super::ProviderConfig;

/// `registry/github.js` transport.copilot.
pub const GITHUB_COPILOT_VSCODE_VERSION: &str = "1.110.0";
pub const GITHUB_COPILOT_CHAT_VERSION: &str = "0.38.0";
pub const GITHUB_COPILOT_USER_AGENT: &str = "GitHubCopilotChat/0.38.0";
pub const GITHUB_COPILOT_API_VERSION: &str = "2025-04-01";
/// `providers/shared.js#ANTHROPIC_API_VERSION` — dikirim juga ke /chat/completions.
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";

/// `isClaudeModel` (`github.js` baris 28-30).
pub fn is_claude_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("claude")
}

/// `requiresMaxCompletionTokens` (`github.js` baris 94-96): gpt-5+ / o1 / o3 / o4.
pub fn requires_max_completion_tokens(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.contains("gpt-5") || contains_o134(&lower)
}

fn contains_o134(lower: &str) -> bool {
    // Regex referensi: /o[134]-/i — cari `o1-`, `o3-`, atau `o4-`.
    for prefix in ["o1-", "o3-", "o4-"] {
        if lower.contains(prefix) {
            return true;
        }
    }
    false
}

/// `supportsResponsesEndpoint` (`github.js` baris 118-121).
pub fn supports_responses_endpoint(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    !(m.contains("gemini") || m.contains("claude"))
}

/// Padanan `GithubExecutor.buildUrl`: baseUrl registry (chat/completions).
pub fn build_url(
    config: &ProviderConfig,
    _model: &str,
    _stream: bool,
    _url_index: usize,
    _credentials: &Credentials,
) -> Result<String, String> {
    config.base_url().map(str::to_string).ok_or_else(|| "github butuh baseUrl".to_string())
}

/// URL endpoint /responses (dipakai jalur eskalasi codex models).
pub fn responses_url(config: &ProviderConfig) -> Option<&str> {
    config.responses_url.as_deref()
}

/// URL endpoint /v1/messages (jalur claude models).
pub fn messages_url(config: &ProviderConfig) -> Option<&str> {
    config.messages_url.as_deref()
}

/// Padanan `GithubExecutor.buildHeaders` dengan `x-request-id` eksplisit.
pub fn build_headers(
    config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    request_id: Option<&str>,
) -> Vec<(String, String)> {
    let _ = request_id; // pemanggil memasukkan sendiri agar urutan header stabil
    let token = credentials
        .copilot_token
        .clone()
        .or_else(|| credentials.access_token.clone())
        .unwrap_or_default();
    let mut headers = vec![
        ("Authorization".to_string(), format!("Bearer {token}")),
        ("Content-Type".to_string(), "application/json".to_string()),
        ("copilot-integration-id".to_string(), "vscode-chat".to_string()),
        (
            "editor-version".to_string(),
            format!("vscode/{GITHUB_COPILOT_VSCODE_VERSION}"),
        ),
        (
            "editor-plugin-version".to_string(),
            format!("copilot-chat/{GITHUB_COPILOT_CHAT_VERSION}"),
        ),
        ("user-agent".to_string(), GITHUB_COPILOT_USER_AGENT.to_string()),
        ("openai-intent".to_string(), "conversation-panel".to_string()),
        ("x-github-api-version".to_string(), GITHUB_COPILOT_API_VERSION.to_string()),
        // x-request-id diisi pemanggil (deterministik).
        (
            "x-vscode-user-agent-library-version".to_string(),
            "electron-fetch".to_string(),
        ),
        ("X-Initiator".to_string(), "user".to_string()),
        ("anthropic-version".to_string(), ANTHROPIC_API_VERSION.to_string()),
    ];
    headers.push((
        "Accept".to_string(),
        if stream {
            "text/event-stream".to_string()
        } else {
            "application/json".to_string()
        },
    ));
    config.apply_static_headers(&mut headers);
    headers
}

/// Padanan `sanitizeMessagesForChatCompletions`: endpoint /chat/completions
/// hanya menerima content part `text`/`image_url`; bagian lain diserialisasi
/// ke teks. Murni dan deterministik.
pub fn sanitize_messages_for_chat_completions(body: &mut serde_json::Value) {
    let Some(messages) = body.get_mut("messages").and_then(|m| m.as_array_mut()) else {
        return;
    };
    for msg in messages.iter_mut() {
        let content = match msg.get_mut("content") {
            Some(c) => c,
            None => continue,
        };
        if content.is_null() {
            continue;
        }
        if content.is_string() {
            continue;
        }
        if let Some(parts) = content.as_array_mut() {
            let mut clean: Vec<serde_json::Value> = Vec::with_capacity(parts.len());
            for part in parts.iter() {
                match part.get("type").and_then(serde_json::Value::as_str) {
                    Some("text") | Some("image_url") => clean.push(part.clone()),
                    _ => {
                        let text = part
                            .get("text")
                            .cloned()
                            .or_else(|| part.get("content").cloned());
                        let text = match text {
                            Some(t) if t.is_string() => t,
                            Some(t) => serde_json::Value::String(t.to_string()),
                            None => continue, // tanpa text/content → buang
                        };
                        if !text.as_str().is_some_and(|t| t.is_empty()) {
                            clean.push(serde_json::json!({ "type": "text", "text": text }));
                        }
                    }
                }
            }
            *content = if clean.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::Array(clean)
            };
        }
    }
}

/// Padanan `GithubExecutor.transformRequest` (port param strip deterministik;
/// `stripUnsupportedParams` registry-driven di-skip — ponytail: tabel param
/// tidak dibawa, ditambahkan saat Fase translator param-support diport).
pub fn transform_request(
    _config: &ProviderConfig,
    model: &str,
    mut body: serde_json::Value,
    _stream: bool,
    _credentials: &Credentials,
) -> serde_json::Value {
    if requires_max_completion_tokens(model) {
        if let Some(max_tokens) = body.get("max_tokens").cloned() {
            body.as_object_mut().map(|o| {
                o.insert("max_completion_tokens".to_string(), max_tokens);
                o.remove("max_tokens");
            });
        }
    }
    if body.get("reasoning_effort").and_then(serde_json::Value::as_str) == Some("none") {
        if let Some(o) = body.as_object_mut() {
            o.remove("reasoning_effort");
        }
    }
    sanitize_messages_for_chat_completions(&mut body);
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds() -> Credentials {
        Credentials::with_access_token("gho_test")
    }

    #[test]
    fn url_is_registry_base() {
        assert_eq!(
            build_url(&ProviderConfig::for_provider("github"), "m", true, 0, &creds()).expect("url"),
            "https://api.githubcopilot.com/chat/completions"
        );
        assert_eq!(
            responses_url(&ProviderConfig::for_provider("github")),
            Some("https://api.githubcopilot.com/responses")
        );
        assert_eq!(
            messages_url(&ProviderConfig::for_provider("github")),
            Some("https://api.githubcopilot.com/v1/messages")
        );
    }

    #[test]
    fn headers_carry_copilot_identity() {
        let headers = build_headers(&ProviderConfig::for_provider("github"), true, &creds(), Some("rid-1"));
        assert!(headers.contains(&("Authorization".to_string(), "Bearer gho_test".to_string())));
        assert!(headers.contains(&("editor-version".to_string(), "vscode/1.110.0".to_string())));
        assert!(headers.contains(&("editor-plugin-version".to_string(), "copilot-chat/0.38.0".to_string())));
        assert!(headers.contains(&("user-agent".to_string(), "GitHubCopilotChat/0.38.0".to_string())));
        assert!(headers.contains(&("x-github-api-version".to_string(), "2025-04-01".to_string())));
        assert!(headers.contains(&("anthropic-version".to_string(), "2023-06-01".to_string())));
        assert!(headers.contains(&("Accept".to_string(), "text/event-stream".to_string())));
        assert!(headers.contains(&("X-Initiator".to_string(), "user".to_string())));
    }

    #[test]
    fn copilot_token_preferred_over_access_token() {
        let mut c = creds();
        c.copilot_token = Some("tid=xyz".to_string());
        let headers = build_headers(&ProviderConfig::for_provider("github"), false, &c, None);
        assert!(headers.contains(&("Authorization".to_string(), "Bearer tid=xyz".to_string())));
    }

    #[test]
    fn model_helpers_match_reference() {
        assert!(is_claude_model("claude-sonnet-5"));
        assert!(!is_claude_model("gpt-5.6-sol"));
        assert!(requires_max_completion_tokens("gpt-5.4"));
        assert!(requires_max_completion_tokens("o3-mini"));
        assert!(!requires_max_completion_tokens("gpt-4.1"));
        assert!(!supports_responses_endpoint("gemini-3.8-flash"));
        assert!(!supports_responses_endpoint("claude-opus-5"));
        assert!(supports_responses_endpoint("gpt-5.3-codex"));
    }

    #[test]
    fn transform_moves_max_tokens_and_sanitizes_parts() {
        let body = serde_json::json!({
            "max_tokens": 100,
            "reasoning_effort": "none",
            "messages": [
                { "role": "user", "content": [
                    { "type": "text", "text": "hi" },
                    { "type": "tool_result", "content": "result" },
                    { "type": "text", "text": "" }
                ]}
            ]
        });
        let out = transform_request(
            &ProviderConfig::for_provider("github"),
            "gpt-5.4",
            body,
            true,
            &creds(),
        );
        assert_eq!(out["max_completion_tokens"], 100);
        assert!(out.get("max_tokens").is_none());
        assert!(out.get("reasoning_effort").is_none());
        let parts = out["messages"][0]["content"].as_array().expect("parts");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "hi");
        assert_eq!(parts[1]["type"], "text");
        assert_eq!(parts[1]["text"], "result");
        // Part text kosong dipertahankan apa adanya (type "text" tak disaring).
        assert_eq!(parts[2]["text"], "");
    }

    #[test]
    fn all_tool_only_content_dropped_to_null() {
        let mut body = serde_json::json!({
            "messages": [{ "role": "assistant", "content": [{ "type": "tool_use", "id": "t1" }] }]
        });
        sanitize_messages_for_chat_completions(&mut body);
        assert!(body["messages"][0]["content"].is_null());
    }
}
