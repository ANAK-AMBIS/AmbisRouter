//! Vertex AI — port `open-sse/executors/vertex.js` (buildUrl/buildHeaders).
//!
//! Logika:
//! - Auth mode: SA JSON / ADC JSON di apiKey, ATAU accessToken → OAuth
//!   (Bearer). Raw key sisanya → `?key=`.
//! - `vertex-partner`: endpoint OpenAI-compatible global, project wajib.
//! - Gemini on Vertex: `/v1/projects/{pid}/locations/{loc}/publishers/google/
//!   models/{model}:{action}` bila punya project; tanpa project memakai
//!   endpoint projectless. `?alt=sse` saat streaming.
//! - Location: `providerSpecificData.location` → defaultLocation model
//!   (hanya gemini-4-argon di referensi, = "global") → "us-central1"
//!   (OAuth) / "global" (raw key).
//!
//! Token minting/refresh (JWT assertion) = Fase 6, tidak di sini. Pemanggil
//! mengisi `credentials.access_token` sebelum memanggil build_headers.

use super::credentials::{Credentials, ProviderSpecificData};
use super::ProviderConfig;

/// Location bawaan OAuth (`vertex.js` baris 98).
pub const OAUTH_DEFAULT_LOCATION: &str = "us-central1";
/// Location bawaan raw key (`vertex.js` baris 107).
pub const RAW_KEY_DEFAULT_LOCATION: &str = "global";
/// Model yang default-nya global (`registry/vertex.js` `defaultLocation`).
pub const GLOBAL_ONLY_MODEL: &str = "gemini-4-argon";

/// Hasil parse ADC user credential JSON (`gcloud auth application-default login`).
#[derive(Clone, Debug)]
pub struct AdcJson {
    pub refresh_token: String,
    pub client_id: String,
    pub client_secret: String,
    pub quota_project_id: Option<String>,
}

/// Hasil parse Service Account JSON.
#[derive(Clone, Debug)]
pub struct SaJson {
    pub project_id: String,
}

/// `parseVertexAdcJson` (`vertex.js` baris 14-30): JSON `authorized_user`
/// dengan client_id/client_secret/refresh_token.
pub fn parse_vertex_adc_json(api_key: Option<&str>) -> Option<AdcJson> {
    let raw = api_key?;
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    if parsed.get("type")?.as_str()? != "authorized_user" {
        return None;
    }
    let client_id = parsed.get("client_id")?.as_str()?.to_string();
    let client_secret = parsed.get("client_secret")?.as_str()?.to_string();
    let refresh_token = parsed.get("refresh_token")?.as_str()?.to_string();
    Some(AdcJson {
        refresh_token,
        client_id,
        client_secret,
        quota_project_id: parsed
            .get("quota_project_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    })
}

/// `parseVertexSaJson` (`services/tokenRefresh.js` baris 67-75): JSON
/// `service_account` dengan client_email/private_key/project_id.
pub fn parse_vertex_sa_json(api_key: Option<&str>) -> Option<SaJson> {
    let raw = api_key?;
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    if parsed.get("type")?.as_str()? != "service_account" {
        return None;
    }
    let client_email = parsed.get("client_email")?.as_str()?;
    let private_key = parsed.get("private_key")?.as_str()?;
    let project_id = parsed.get("project_id")?.as_str()?;
    if client_email.is_empty() || private_key.is_empty() || project_id.is_empty() {
        return None;
    }
    Some(SaJson {
        project_id: project_id.to_string(),
    })
}

/// `getModelMeta(provider, model)?.defaultLocation` — hanya model global-only
/// yang relevan untuk buildUrl; sisanya None.
fn model_default_location(provider: &str, model: &str) -> Option<&'static str> {
    if provider == "vertex" && model == GLOBAL_ONLY_MODEL {
        Some("global")
    } else {
        None
    }
}

/// Padanan `VertexExecutor.buildUrl`.
pub fn build_url(
    config: &ProviderConfig,
    model: &str,
    stream: bool,
    _url_index: usize,
    credentials: &Credentials,
) -> Result<String, String> {
    let sa_json = parse_vertex_sa_json(credentials.api_key.as_deref());
    let adc_json = parse_vertex_adc_json(credentials.api_key.as_deref());
    let uses_oauth = sa_json.is_some() || adc_json.is_some() || credentials.access_token.is_some();
    let raw_key = if uses_oauth {
        None
    } else {
        credentials.api_key.clone()
    };
    let psd = &credentials.provider_specific;
    let project_id = sa_json
        .as_ref()
        .map(|sa| sa.project_id.clone())
        .or_else(|| adc_json.as_ref().and_then(|adc| adc.quota_project_id.clone()))
        .or_else(|| psd.project_id.clone());

    if config.provider_id == "vertex-partner" {
        let project_id = project_id.ok_or_else(|| {
            "Vertex partner models require a project_id. Add it in providerSpecificData or use Service Account JSON.".to_string()
        })?;
        let url = format!(
            "https://aiplatform.googleapis.com/v1/projects/{project_id}/locations/global/endpoints/openapi/chat/completions"
        );
        return Ok(match raw_key {
            Some(key) => format!("{url}?key={key}"),
            None => url,
        });
    }

    // Gemini on Vertex
    let action = if stream { "streamGenerateContent" } else { "generateContent" };

    if uses_oauth {
        let project_id = project_id.ok_or_else(|| {
            "Vertex OAuth/ADC requires a project_id. Add quota_project_id to your ADC JSON or set providerSpecificData.projectId.".to_string()
        })?;
        let location = psd
            .location
            .clone()
            .or_else(|| model_default_location(config.provider_id, model).map(str::to_string))
            .unwrap_or_else(|| OAUTH_DEFAULT_LOCATION.to_string());
        let mut url = format!(
            "https://aiplatform.googleapis.com/v1/projects/{project_id}/locations/{location}/publishers/google/models/{}:{action}", super::sigv4::escape_uri(model)
        );
        if stream {
            url += "?alt=sse";
        }
        return Ok(url);
    }

    let location = psd
        .location
        .clone()
        .unwrap_or_else(|| RAW_KEY_DEFAULT_LOCATION.to_string());
    let mut url = match project_id {
        Some(project_id) => format!(
            "https://aiplatform.googleapis.com/v1/projects/{project_id}/locations/{location}/publishers/google/models/{}:{action}", super::sigv4::escape_uri(model)
        ),
        None => format!(
            "https://aiplatform.googleapis.com/v1/publishers/google/models/{}:{action}", super::sigv4::escape_uri(model)
        ),
    };
    if stream {
        url += "?alt=sse";
    }
    if let Some(key) = raw_key {
        url += if stream { "&key=" } else { "?key=" };
        url += &key;
    }
    Ok(url)
}

/// Padanan `VertexExecutor.buildHeaders`: Bearer hanya bila accessToken ada
/// (raw key dibawa di URL `?key=`).
pub fn build_headers(
    _config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    _session_id: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(token) = &credentials.access_token {
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    if stream {
        headers.push(("Accept".to_string(), "text/event-stream".to_string()));
    }
    headers
}

/// `transformRequest` vertex = identitas.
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

    fn creds_key(key: &str, psd: ProviderSpecificData) -> Credentials {
        Credentials {
            api_key: Some(key.to_string()),
            provider_specific: psd,
            ..Default::default()
        }
    }

    fn creds_token(token: &str, psd: ProviderSpecificData) -> Credentials {
        Credentials {
            access_token: Some(token.to_string()),
            provider_specific: psd,
            ..Default::default()
        }
    }

    #[test]
    fn raw_key_projectless_endpoint_matches_reference() {
        let creds = creds_key("test-key", ProviderSpecificData::default());
        let url = build_url(
            &ProviderConfig::for_provider("vertex"),
            "gemini-2.5-flash",
            false,
            0,
            &creds,
        )
        .expect("url");
        assert_eq!(
            url,
            "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash:generateContent?key=test-key"
        );
    }

    #[test]
    fn raw_key_with_project_and_location() {
        let mut psd = ProviderSpecificData::default();
        psd.project_id = Some("test-project".to_string());
        psd.location = Some("global".to_string());
        let creds = creds_key("test-key", psd);
        let url = build_url(
            &ProviderConfig::for_provider("vertex"),
            "gemini-4-argon",
            true,
            0,
            &creds,
        )
        .expect("url");
        assert_eq!(
            url,
            "https://aiplatform.googleapis.com/v1/projects/test-project/locations/global/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse&key=test-key"
        );
    }

    #[test]
    fn oauth_regional_with_bearer_header() {
        let mut psd = ProviderSpecificData::default();
        psd.project_id = Some("test-project".to_string());
        psd.location = Some("us-central1".to_string());
        let creds = creds_token("test-token", psd);
        let url = build_url(
            &ProviderConfig::for_provider("vertex"),
            "gemini-2.5-flash",
            false,
            0,
            &creds,
        )
        .expect("url");
        assert!(url.contains("/locations/us-central1/"));
        assert!(!url.contains("key="));
        let headers = build_headers(&ProviderConfig::for_provider("vertex"), false, &creds, None);
        assert!(headers.contains(&("Authorization".to_string(), "Bearer test-token".to_string())));
    }

    #[test]
    fn oauth_defaults_to_global_for_argon() {
        let mut psd = ProviderSpecificData::default();
        psd.project_id = Some("test-project".to_string());
        let creds = creds_token("test-token", psd);
        let url = build_url(
            &ProviderConfig::for_provider("vertex"),
            "gemini-4-argon",
            false,
            0,
            &creds,
        )
        .expect("url");
        assert!(url.contains("/locations/global/"));
    }

    #[test]
    fn partner_endpoint_with_key() {
        let mut psd = ProviderSpecificData::default();
        psd.project_id = Some("test-project".to_string());
        psd.location = Some("eu".to_string());
        let creds = creds_key("test-key", psd);
        let url = build_url(
            &ProviderConfig::for_provider("vertex-partner"),
            "partner-model",
            false,
            0,
            &creds,
        )
        .expect("url");
        assert_eq!(
            url,
            "https://aiplatform.googleapis.com/v1/projects/test-project/locations/global/endpoints/openapi/chat/completions?key=test-key"
        );
    }

    #[test]
    fn partner_without_project_errors() {
        let creds = creds_key("test-key", ProviderSpecificData::default());
        let err = build_url(
            &ProviderConfig::for_provider("vertex-partner"),
            "m",
            false,
            0,
            &creds,
        )
        .unwrap_err();
        assert!(err.contains("project_id"));
    }

    #[test]
    fn parses_adc_and_sa_json() {
        let adc = parse_vertex_adc_json(Some(
            r#"{"type":"authorized_user","client_id":"cid","client_secret":"cs","refresh_token":"rt","quota_project_id":"qp"}"#,
        ))
        .expect("adc");
        assert_eq!(adc.quota_project_id.as_deref(), Some("qp"));
        let sa = parse_vertex_sa_json(Some(
            r#"{"type":"service_account","client_email":"x@y.iam","private_key":"-----BEGIN","project_id":"proj"}"#,
        ))
        .expect("sa");
        assert_eq!(sa.project_id, "proj");
        assert!(parse_vertex_adc_json(Some("plain-key")).is_none());
    }
}
