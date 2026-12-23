//! Ollama Local — port `open-sse/executors/ollama-local.js` + `resolveOllamaLocalHost`.
//!
//! Hanya buildUrl: `{host}/api/chat` dengan host dari
//! `providerSpecificData.baseUrl` (trim) atau `http://localhost:11434`,
//! trailing slash dipotong.

use super::credentials::Credentials;
use super::ProviderConfig;

/// `OLLAMA_LOCAL_DEFAULT_HOST` di `open-sse/config/providers.js`.
pub const OLLAMA_LOCAL_DEFAULT_HOST: &str = "http://localhost:11434";

/// Padanan `resolveOllamaLocalHost(credentials)`.
pub fn resolve_ollama_local_host(credentials: &Credentials) -> String {
    let raw = credentials
        .provider_specific
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    (raw
        .map(str::to_string)
        .unwrap_or_else(|| OLLAMA_LOCAL_DEFAULT_HOST.to_string()))
    .trim_end_matches('/')
    .to_string()
}

/// Padanan `OllamaLocalExecutor.buildUrl`.
pub fn build_url(
    _config: &ProviderConfig,
    _model: &str,
    _stream: bool,
    _url_index: usize,
    credentials: &Credentials,
) -> Result<String, String> {
    Ok(format!("{}/api/chat", resolve_ollama_local_host(credentials)))
}

/// Ollama-local memakai header DefaultExecutor (Bearer accessToken/apiKey),
/// jadi fungsi ini menyediakan bentuk yang sama supaya pola registry seragam.
pub fn build_headers(
    config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    _session_id: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = vec![(
        "Content-Type".to_string(),
        "application/json".to_string(),
    )];
    config.apply_static_headers(&mut headers);
    let bearer = credentials
        .access_token
        .clone()
        .or_else(|| credentials.api_key.clone());
    if let Some(token) = bearer {
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    if stream {
        headers.push(("Accept".to_string(), "text/event-stream".to_string()));
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor_specialized::credentials::ProviderSpecificData;

    #[test]
    fn default_host_used_when_base_url_missing() {
        let creds = Credentials::default();
        assert_eq!(
            build_url(&ProviderConfig::for_provider("ollama-local"), "m", true, 0, &creds).expect("url"),
            "http://localhost:11434/api/chat"
        );
    }

    #[test]
    fn saved_host_wins_and_trailing_slash_trimmed() {
        let mut creds = Credentials::default();
        creds.provider_specific.base_url = Some("http://192.168.1.5:11434/".to_string());
        assert_eq!(resolve_ollama_local_host(&creds), "http://192.168.1.5:11434");
        let url =
            build_url(&ProviderConfig::for_provider("ollama-local"), "m", false, 0, &creds).expect("url");
        assert_eq!(url, "http://192.168.1.5:11434/api/chat");
    }
}
