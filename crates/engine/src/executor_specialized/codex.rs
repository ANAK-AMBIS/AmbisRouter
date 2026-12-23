//! OpenAI Codex — port `open-sse/executors/codex.js` bagian deterministik:
//! buildUrl + buildHeaders (origin session headers) + transform filter murni.
//!
//! OAuth refresh + resolveSessionId (per-proses random) TIDAK diport di sini —
//! Fase 6 / bagian B. Session id diterima sebagai argumen build_headers.

use super::credentials::Credentials;
use super::ProviderConfig;

/// `CODEX_CLI_VERSION` (`registry/codex.js` baris 5).
pub const CODEX_CLI_VERSION: &str = "0.159.0";

/// Allowlist field yang diterima Responses API (`codex.js` baris 47-51).
const RESPONSES_API_ALLOWLIST: &[&str] = &[
    "model", "input", "instructions", "tools", "tool_choice", "stream", "store",
    "reasoning", "service_tier", "include", "prompt_cache_key", "client_metadata",
    "text", "parallel_tool_calls",
];

/// Padanan `CodexExecutor.buildUrl`: baseUrl registry.
pub fn build_url(
    config: &ProviderConfig,
    _model: &str,
    _stream: bool,
    _url_index: usize,
    _credentials: &Credentials,
) -> Result<String, String> {
    config.base_url().map(str::to_string).ok_or_else(|| "codex butuh baseUrl".to_string())
}

/// Padanan `CodexExecutor.buildHeaders` (set origin OpenAI). Deterministik:
/// request id diterima sebagai argumen supaya tidak bergantung pada state.
pub fn build_headers(
    config: &ProviderConfig,
    _stream: bool,
    credentials: &Credentials,
    request_id: Option<&str>,
) -> Vec<(String, String)> {
    let token = credentials.access_token.as_deref().unwrap_or_default();
    let mut headers = vec![
        ("Authorization".to_string(), format!("Bearer {token}")),
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Accept".to_string(), "text/event-stream".to_string()),
    ];
    config.apply_static_headers(&mut headers);
    if let Some(rid) = request_id {
        headers.push(("x-request-id".to_string(), rid.to_string()));
    }
    headers
}

fn is_server_id_prefix(value: &str) -> bool {
    value.starts_with("rs_")
        || value.starts_with("fc_")
        || value.starts_with("resp_")
        || value.starts_with("msg_")
}

/// `stripStoredItemReferences` (`codex.js` baris 64-83): buang input yang
/// merujuk id server (`rs_`/`fc_`/`resp_`/`msg_`) bila store=false.
fn strip_stored_item_references(body: &mut serde_json::Value, preserve_lite_prefix: bool) {
    let Some(input) = body.get_mut("input").and_then(|i| i.as_array_mut()) else {
        return;
    };
    input.retain(|item| {
        if let Some(s) = item.as_str() {
            return !is_server_id_prefix(s);
        }
        if item.is_object() {
            if item.get("type").and_then(serde_json::Value::as_str) == Some("item_reference") {
                return false;
            }
            if let Some(id) = item.get("id").and_then(serde_json::Value::as_str) {
                let keep_dev_lite = preserve_lite_prefix
                    && item.get("role").and_then(serde_json::Value::as_str) == Some("developer")
                    && id.starts_with("msg_");
                if !keep_dev_lite && is_server_id_prefix(id) {
                    return false;
                }
            }
        }
        true
    });
}

/// `convertSystemToDeveloperRole` (`codex.js` baris 54-61).
fn convert_system_to_developer_role(body: &mut serde_json::Value) {
    let Some(input) = body.get_mut("input").and_then(|i| i.as_array_mut()) else {
        return;
    };
    for item in input.iter_mut() {
        if !item.is_object() {
            continue;
        }
        let is_system = item.get("role").and_then(serde_json::Value::as_str) == Some("system")
            && item
                .get("type")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|t| t == "message");
        if is_system {
            if let Some(o) = item.as_object_mut() {
                o.insert("role".to_string(), serde_json::Value::String("developer".to_string()));
            }
        }
    }
}

/// Model responsesLite (`registry/codex.js` `responsesLite: true`): gpt-6.1-sol,
/// gpt-6.1-terra, gpt-6-sol, gpt-6-luna. prefix `msg_` pada developer dipertahankan.
fn is_responses_lite_model(model: &str) -> bool {
    matches!(
        model,
        "gpt-6.1-sol" | "gpt-6.1-terra" | "gpt-6-sol" | "gpt-6-luna"
    )
}

/// Padanan transform deterministik `CodexExecutor.transformRequest`
/// (subset yang murni; normalizeResponsesInput/hosting-tools memakai translator,
/// di-wire belakangan — ponytail).
pub fn transform_request(
    _config: &ProviderConfig,
    model: &str,
    mut body: serde_json::Value,
    _stream: bool,
    _credentials: &Credentials,
) -> serde_json::Value {
    let lite = is_responses_lite_model(model);
    strip_stored_item_references(&mut body, lite);
    convert_system_to_developer_role(&mut body);

    if let Some(o) = body.as_object_mut() {
        if let Some(tier) = o.get("service_tier").and_then(serde_json::Value::as_str) {
            if tier == "fast" {
                o.insert("service_tier".to_string(), serde_json::Value::String("priority".to_string()));
            } else if tier != "priority" {
                o.remove("service_tier");
            }
        }
        o.retain(|key, _| RESPONSES_API_ALLOWLIST.contains(&key.as_str()));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds() -> Credentials {
        Credentials::with_access_token("sess-token")
    }

    #[test]
    fn url_is_registry_base() {
        assert_eq!(
            build_url(&ProviderConfig::for_provider("codex"), "m", true, 0, &creds()).expect("url"),
            "https://chatgpt.com/backend-api/codex/responses"
        );
    }

    #[test]
    fn headers_carry_origin_identity() {
        let headers = build_headers(&ProviderConfig::for_provider("codex"), true, &creds(), Some("req-1"));
        assert!(headers.contains(&("Authorization".to_string(), "Bearer sess-token".to_string())));
        assert!(headers.contains(&("originator".to_string(), "codex_cli_rs".to_string())));
        assert!(headers.contains(&("User-Agent".to_string(), "codex_cli_rs/0.159.0".to_string())));
        assert!(headers.contains(&("version".to_string(), "0.159.0".to_string())));
        assert!(headers.contains(&("x-request-id".to_string(), "req-1".to_string())));
    }

    #[test]
    fn transform_strips_server_ids_and_unknown_fields() {
        let body = serde_json::json!({
            "model": "gpt-5.6-sol",
            "input": [
                "resp_abc",
                { "id": "msg_x", "role": "developer", "type": "message", "content": "hi" },
                { "role": "system", "type": "message", "content": "sys" },
            ],
            "service_tier": "fast",
            "stream": true,
            "unknown_field": 1,
        });
        let out = transform_request(&ProviderConfig::for_provider("codex"), "gpt-5.6-sol", body, true, &creds());
        assert!(out.get("unknown_field").is_none());
        assert_eq!(out["service_tier"], "priority");
        let input = out["input"].as_array().expect("input");
        // Model gpt-5.6-sol bukan lite: msg_x (msg_) + resp_abc dibuang, hanya
        // pesan system yang tersisa → dikonversi ke developer.
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["role"], "developer");
        assert_eq!(input[0]["content"], "sys");
    }

    #[test]
    fn transform_preserves_developer_msg_with_lite_prefix() {
        let body = serde_json::json!({
            "model": "gpt-6.1-sol",
            "input": [
                { "id": "msg_keep", "role": "developer", "type": "message", "content": "x" },
                { "id": "msg_drop", "role": "user", "type": "message", "content": "y" },
            ],
        });
        // Model gpt-6.1-sol lite: msg_ developer dipertahankan, msg_ user dibuang.
        let out = transform_request(&ProviderConfig::for_provider("codex"), "gpt-6.1-sol", body, true, &creds());
        let ids: Vec<&str> = out["input"]
            .as_array()
            .expect("input")
            .iter()
            .filter_map(|i| i.get("id").and_then(serde_json::Value::as_str))
            .collect();
        assert!(ids.contains(&"msg_keep"));
        assert!(!ids.contains(&"msg_drop"));
    }
}