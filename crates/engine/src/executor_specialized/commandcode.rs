//! Command Code — port `open-sse/executors/commandcode.js` (buildUrl +
//! buildHeaders + transform). Deterministik: session id + cwd diterima sebagai
//! argumen (`x-session-id` = threadId, `x-project-slug` = slugify(cwd)).

use super::credentials::Credentials;
use super::ProviderConfig;

/// `shared/commandCodeHeaders.js` — nilai header Command Code.
pub const COMMAND_CODE_VERSION: &str = "1.88.0";
pub const COMMAND_CODE_CLI_ENVIRONMENT: &str = "production";
pub const COMMAND_CODE_CLI_SURFACE: &str = "cli";
pub const COMMAND_CODE_USER_AGENT: &str = "cli";
pub const COMMAND_CODE_FORCE_STREAM: bool = true;

/// `slugify(cwd)` (`commandCodeHeaders.js`): tak bisa dipanggil dari Rust,
/// so helper ini mengembalikan cwd apa adanya; pemanggil menyediakan slug.
/// (ponytail: algoritma slugify JS transkripsi ASCII; ditambahkan bila butuh
/// huruf non-ASCII.)

/// Padanan `CommandCodeExecutor.buildUrl`: baseUrl registry + `forceStream`.
pub fn build_url(
    config: &ProviderConfig,
    _model: &str,
    _stream: bool,
    _url_index: usize,
    _credentials: &Credentials,
) -> Result<String, String> {
    config.base_url().map(str::to_string).ok_or_else(|| "commandcode butuh baseUrl".to_string())
}

/// Padanan `CommandCodeExecutor.buildHeaders`.
///
/// `project_slug` = `slugify(cwd)`; `session_id` = threadId.
pub fn build_headers(
    config: &ProviderConfig,
    _stream: bool,
    credentials: &Credentials,
    project_slug: Option<&str>,
    session_id: Option<&str>,
) -> Vec<(String, String)> {
    let token = credentials
        .api_key
        .clone()
        .or_else(|| credentials.access_token.clone())
        .unwrap_or_default();
    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), COMMAND_CODE_USER_AGENT.to_string()),
        ("x-command-code-version".to_string(), COMMAND_CODE_VERSION.to_string()),
        ("x-cli-environment".to_string(), COMMAND_CODE_CLI_ENVIRONMENT.to_string()),
        ("x-cli-surface".to_string(), COMMAND_CODE_CLI_SURFACE.to_string()),
        ("x-taste-learning".to_string(), "false".to_string()),
    ];
    if let Some(slug) = project_slug {
        headers.push(("x-project-slug".to_string(), slug.to_string()));
    }
    if let Some(sid) = session_id {
        headers.push(("x-session-id".to_string(), sid.to_string()));
    }
    if !token.is_empty() {
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    headers.push(("Accept".to_string(), "text/event-stream".to_string()));
    config.apply_static_headers(&mut headers);
    headers
}

/// Padanan `CommandCodeExecutor.transformRequest`: `body.stream = true`.
pub fn transform_request(
    _config: &ProviderConfig,
    _model: &str,
    mut body: serde_json::Value,
    _stream: bool,
    _credentials: &Credentials,
) -> serde_json::Value {
    if let Some(o) = body.as_object_mut() {
        o.insert("stream".to_string(), serde_json::Value::Bool(true));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds() -> Credentials {
        Credentials::with_api_key("cc-key")
    }

    #[test]
    fn url_is_registry_base() {
        assert_eq!(
            build_url(&ProviderConfig::for_provider("commandcode"), "m", true, 0, &creds()).expect("url"),
            "https://api.commandcode.ai/alpha/generate"
        );
    }

    #[test]
    fn headers_carry_command_code_identity() {
        let headers = build_headers(
            &ProviderConfig::for_provider("commandcode"),
            true,
            &creds(),
            Some("my-project"),
            Some("thread-1"),
        );
        assert!(headers.contains(&("User-Agent".to_string(), "cli".to_string())));
        assert!(headers.contains(&("x-command-code-version".to_string(), "1.88.0".to_string())));
        assert!(headers.contains(&("x-cli-environment".to_string(), "production".to_string())));
        assert!(headers.contains(&("x-cli-surface".to_string(), "cli".to_string())));
        assert!(headers.contains(&("x-taste-learning".to_string(), "false".to_string())));
        assert!(headers.contains(&("x-project-slug".to_string(), "my-project".to_string())));
        assert!(headers.contains(&("x-session-id".to_string(), "thread-1".to_string())));
        assert!(headers.contains(&("Authorization".to_string(), "Bearer cc-key".to_string())));
        assert!(headers.contains(&("Accept".to_string(), "text/event-stream".to_string())));
    }

    #[test]
    fn no_auth_header_when_no_token() {
        let headers = build_headers(
            &ProviderConfig::for_provider("commandcode"),
            true,
            &Credentials::default(),
            None,
            None,
        );
        assert!(!headers.iter().any(|(k, _)| k == "Authorization"));
    }

    #[test]
    fn transform_forces_stream_true() {
        let out = transform_request(
            &ProviderConfig::for_provider("commandcode"),
            "m",
            serde_json::json!({ "messages": [] }),
            true,
            &creds(),
        );
        assert_eq!(out["stream"], true);
    }
}