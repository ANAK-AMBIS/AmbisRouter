//! Gemini CLI — port `open-sse/executors/gemini-cli.js` (buildUrl/buildHeaders).
//!
//! baseUrl registry: `https://cloudcode-pa.googleapis.com/v1internal`, action
//! `:streamGenerateContent?alt=sse` / `:generateContent`. Header memakai
//! `GeminiCLI/<versi>/<model> (<os>; <arch>; terminal)` + `X-Goog-Api-Client`.

use super::credentials::Credentials;
use super::ProviderConfig;

/// `registry/gemini-cli.js` transport.cliVersion.
pub const GEMINI_CLI_VERSION: &str = "0.34.0";
/// `registry/gemini-cli.js` transport.apiClient.
pub const GEMINI_CLI_API_CLIENT: &str = "google-genai-sdk/1.41.0 gl-node/v22.19.0";

/// Arsitektur seperti `geminiCLIArch()` (ia32 → x86; default x64 di Rust host).
pub fn gemini_cli_arch(arch: &str) -> String {
    if arch == "ia32" { "x86".to_string() } else { arch.to_string() }
}

/// Padanan `geminiCLIUserAgent(model)`.
pub fn gemini_cli_user_agent(model: &str, os: &str, arch: &str) -> String {
    let model = if model.is_empty() { "unknown" } else { model };
    format!(
        "GeminiCLI/{GEMINI_CLI_VERSION}/{model} ({os}; {}; terminal)",
        gemini_cli_arch(arch)
    )
}

/// Padanan `GeminiCLIExecutor.buildUrl`.
pub fn build_url(
    config: &ProviderConfig,
    _model: &str,
    stream: bool,
    _url_index: usize,
    _credentials: &Credentials,
) -> Result<String, String> {
    let base = config.base_url().ok_or_else(|| "gemini-cli butuh baseUrl".to_string())?;
    let action = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    Ok(format!("{base}:{action}"))
}

/// Padanan `GeminiCLIExecutor.buildHeaders`. `current_model` = model yang
/// disimpan `transformRequest` di referensi (`this._currentModel`).
pub fn build_headers(
    config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    current_model: Option<&str>,
) -> Vec<(String, String)> {
    let token = credentials
        .access_token
        .as_deref()
        .unwrap_or_default();
    let user_agent = gemini_cli_user_agent(
        current_model.unwrap_or_default(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Authorization".to_string(), format!("Bearer {token}")),
        ("User-Agent".to_string(), user_agent),
        ("X-Goog-Api-Client".to_string(), GEMINI_CLI_API_CLIENT.to_string()),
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

/// Padanan `GeminiCLIExecutor.transformRequest`: bungkus payload Cloud Code
/// Assist `{ project, model, request }` bila belum dibungkus.
pub fn transform_request(
    _config: &ProviderConfig,
    model: &str,
    body: serde_json::Value,
    _stream: bool,
    credentials: &Credentials,
) -> serde_json::Value {
    let already_wrapped = body.get("request").is_some() && body.get("model").is_some();
    if already_wrapped {
        return body;
    }
    let project = credentials
        .project_id
        .clone()
        .or_else(|| body.get("project").and_then(serde_json::Value::as_str).map(str::to_string))
        .unwrap_or(serde_json::Value::Null.to_string());
    serde_json::json!({
        "project": project,
        "model": model,
        "request": body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds() -> Credentials {
        Credentials::with_access_token("test-token")
    }

    #[test]
    fn url_appends_action_with_colon() {
        let config = ProviderConfig::for_provider("gemini-cli");
        assert_eq!(
            build_url(&config, "gemini-2.5-pro", true, 0, &creds()).expect("url"),
            "https://cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_url(&config, "gemini-2.5-pro", false, 0, &creds()).expect("url"),
            "https://cloudcode-pa.googleapis.com/v1internal:generateContent"
        );
    }

    #[test]
    fn user_agent_format() {
        assert_eq!(
            gemini_cli_user_agent("gemini-2.5-flash", "linux", "x64"),
            "GeminiCLI/0.34.0/gemini-2.5-flash (linux; x64; terminal)"
        );
        assert_eq!(
            gemini_cli_user_agent("unknown", "windows", "ia32"),
            "GeminiCLI/0.34.0/unknown (windows; x86; terminal)"
        );
    }

    #[test]
    fn headers_match_reference_set() {
        let headers = build_headers(
            &ProviderConfig::for_provider("gemini-cli"),
            true,
            &creds(),
            Some("gemini-2.5-flash"),
        );
        assert!(headers.contains(&("Authorization".to_string(), "Bearer test-token".to_string())));
        assert!(headers.iter().any(|(k, v)| k == "User-Agent"
            && v.starts_with("GeminiCLI/0.34.0/gemini-2.5-flash (")));
        assert!(headers.contains(&(
            "X-Goog-Api-Client".to_string(),
            "google-genai-sdk/1.41.0 gl-node/v22.19.0".to_string()
        )));
        assert!(headers.contains(&("Accept".to_string(), "text/event-stream".to_string())));
    }

    #[test]
    fn transform_wraps_request_once() {
        let body = serde_json::json!({ "contents": [] });
        let wrapped = transform_request(
            &ProviderConfig::for_provider("gemini-cli"),
            "gemini-2.5-pro",
            body,
            true,
            &creds(),
        );
        assert_eq!(wrapped["model"], "gemini-2.5-pro");
        assert!(wrapped["request"].is_object());

        // Sudah dibungkus → dilewati apa adanya.
        let already = serde_json::json!({ "project": "p", "model": "m", "request": {} });
        assert_eq!(
            transform_request(
                &ProviderConfig::for_provider("gemini-cli"),
                "other",
                already.clone(),
                true,
                &creds()
            ),
            already
        );
    }
}
