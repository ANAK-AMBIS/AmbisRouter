//! Azure OpenAI — port `open-sse/executors/azure.js` (buildUrl/buildHeaders).
//!
//! `process.env` referensi dipetakan ke tabel `EnvMap` yang diberikan pemanggil
//! supaya deterministik; pemanggil produksi mengisi dari `std::env`.

use super::credentials::{env_lookup, Credentials, EnvMap, ProviderSpecificData};
use super::ProviderConfig;

/// Default endpoint referensi (`azure.js` baris 10-11).
pub const DEFAULT_AZURE_ENDPOINT: &str = "https://api.openai.com";
/// Default api-version referensi (`azure.js` baris 14-15).
pub const DEFAULT_API_VERSION: &str = "2024-10-01-preview";
/// Default deployment referensi (`azure.js` baris 18-20).
pub const DEFAULT_DEPLOYMENT: &str = "gpt-4";

/// Padanan `AzureExecutor.buildUrl`:
/// `{endpoint}/openai/deployments/{deployment}/chat/completions?api-version={v}`.
pub fn build_url(
    config: &ProviderConfig,
    model: &str,
    _stream: bool,
    _url_index: usize,
    credentials: &Credentials,
) -> Result<String, String> {
    let _ = config; // azure tidak memakai baseUrl registry
    let psd = &credentials.provider_specific;
    let env = &EnvMap::new();
    build_url_with_env(model, credentials, psd, env)
}

/// Varian dengan env tabel eksplisit (dipakai test + pemanggil produksi).
pub fn build_url_with_env(
    model: &str,
    credentials: &Credentials,
    psd: &ProviderSpecificData,
    env: &EnvMap,
) -> Result<String, String> {
    let azure_endpoint = psd
        .azure_endpoint
        .clone()
        .or_else(|| env_lookup(env, "AZURE_ENDPOINT"))
        .unwrap_or_else(|| DEFAULT_AZURE_ENDPOINT.to_string());

    let api_version = psd
        .api_version
        .clone()
        .or_else(|| env_lookup(env, "AZURE_API_VERSION"))
        .unwrap_or_else(|| DEFAULT_API_VERSION.to_string());

    // Referensi: deployment ? model ? env ? "gpt-4".
    let deployment = psd
        .deployment
        .clone()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| {
            if !model.is_empty() && model != "null" {
                model.to_string()
            } else {
                env_lookup(env, "AZURE_DEPLOYMENT").unwrap_or_else(|| DEFAULT_DEPLOYMENT.to_string())
            }
        });

    let endpoint = azure_endpoint.trim_end_matches('/').to_string();
    Ok(format!(
        "{endpoint}/openai/deployments/{}/chat/completions?api-version={}",
        super::sigv4::escape_uri(&deployment),
        super::sigv4::escape_uri(&api_version)
    ))
}

/// Padanan `AzureExecutor.buildHeaders`: `api-key`, `OpenAI-Organization`,
/// plus `Accept: text/event-stream` saat streaming.
pub fn build_headers(
    config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    _session_id: Option<&str>,
) -> Vec<(String, String)> {
    let _ = config;
    build_headers_with_env(stream, credentials, &credentials.provider_specific, &EnvMap::new())
}

/// Varian dengan env tabel eksplisit.
pub fn build_headers_with_env(
    stream: bool,
    credentials: &Credentials,
    psd: &ProviderSpecificData,
    env: &EnvMap,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = vec![(
        "Content-Type".to_string(),
        "application/json".to_string(),
    )];

    // apiKey ? accessToken ? OPENAI_API_KEY.
    let api_key = credentials
        .api_key
        .clone()
        .or_else(|| credentials.access_token.clone())
        .or_else(|| env_lookup(env, "OPENAI_API_KEY"));
    if let Some(key) = api_key {
        headers.push(("api-key".to_string(), key));
    }

    let organization = psd
        .organization
        .clone()
        .or_else(|| env_lookup(env, "AZURE_ORGANIZATION"));
    if let Some(org) = organization {
        headers.push(("OpenAI-Organization".to_string(), org));
    }

    if stream {
        headers.push(("Accept".to_string(), "text/event-stream".to_string()));
    }
    headers
}

/// `transformRequest` azure = identitas (return body apa adanya).
pub fn transform_request(
    _config: &ProviderConfig,
    _model: &str,
    body: serde_json::Value,
    _stream: bool,
    _credentials: &Credentials,
) -> serde_json::Value {
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_uses_defaults_and_strips_trailing_slash() {
        let creds = Credentials::with_api_key("k");
        let url = build_url_with_env("gpt-4o", &creds, &creds.provider_specific, &EnvMap::new())
            .expect("url");
        assert_eq!(
            url,
            "https://api.openai.com/openai/deployments/gpt-4o/chat/completions?api-version=2024-10-01-preview"
        );
    }

    #[test]
    fn url_prefers_psd_and_env() {
        let mut psd = ProviderSpecificData::default();
        psd.azure_endpoint = Some("https://meu.azure.com/".to_string());
        psd.api_version = Some("2024-02-01".to_string());
        psd.deployment = Some("dep-a".to_string());
        let creds = Credentials::with_api_key("k");
        let url = build_url_with_env("m", &creds, &psd, &EnvMap::new()).expect("url");
        assert_eq!(
            url,
            "https://meu.azure.com/openai/deployments/dep-a/chat/completions?api-version=2024-02-01"
        );

        let mut env = EnvMap::new();
        env.insert("AZURE_ENDPOINT".to_string(), "https://env.azure.com".to_string());
        env.insert("AZURE_API_VERSION".to_string(), "vX".to_string());
        env.insert("AZURE_DEPLOYMENT".to_string(), "dep-env".to_string());
        let url = build_url_with_env("m", &creds, &ProviderSpecificData::default(), &env).expect("url");
        assert_eq!(
            url,
            // Precedensi referensi: psd.deployment || model || env — model menang atas env.
            "https://env.azure.com/openai/deployments/m/chat/completions?api-version=vX"
        );
    }

    #[test]
    fn headers_send_api_key_and_org() {
        let creds = Credentials::with_api_key("az-key");
        let headers = build_headers_with_env(true, &creds, &creds.provider_specific, &EnvMap::new());
        assert!(headers.contains(&("api-key".to_string(), "az-key".to_string())));
        assert!(headers.contains(&("Accept".to_string(), "text/event-stream".to_string())));

        let mut psd = ProviderSpecificData::default();
        psd.organization = Some("org-1".to_string());
        let headers = build_headers_with_env(false, &creds, &psd, &EnvMap::new());
        assert!(headers.contains(&("OpenAI-Organization".to_string(), "org-1".to_string())));
        assert!(!headers.iter().any(|(k, _)| k == "Accept"));
    }
}
