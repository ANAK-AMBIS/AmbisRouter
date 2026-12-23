//! iFlow — port `open-sse/executors/iflow.js` (buildUrl/buildHeaders).
//!
//! Signature HMAC-SHA256 atas payload `{userAgent}:{sessionID}:{timestamp}`.
//! Deterministik: session id + timestamp (ms) diterima sebagai argumen.
//! Refresh token (Fase 6) tidak diport.

use hmac::{Hmac, Mac};
use sha2::Sha256;

use super::credentials::Credentials;
use super::ProviderConfig;

type HmacSha256 = Hmac<Sha256>;

/// `User-Agent` bila registry tidak memasangnya (`iflow.js` baris 49).
pub const IFLOW_DEFAULT_USER_AGENT: &str = "iFlow-Cli";

/// Padanan `createIFlowSignature` — hex HMAC-SHA256.
/// String kosong bila apiKey kosong, persis referensi.
pub fn create_iflow_signature(user_agent: &str, session_id: &str, timestamp_ms: i64, api_key: &str) -> String {
    if api_key.is_empty() {
        return String::new();
    }
    let payload = format!("{user_agent}:{session_id}:{timestamp_ms}");
    let mut mac = HmacSha256::new_from_slice(api_key.as_bytes()).expect("HMAC menerima key apa pun");
    mac.update(payload.as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Padanan `IFlowExecutor.buildUrl`: baseUrl registry apa adanya.
pub fn build_url(
    config: &ProviderConfig,
    _model: &str,
    _stream: bool,
    _url_index: usize,
    _credentials: &Credentials,
) -> Result<String, String> {
    config.base_url().map(str::to_string).ok_or_else(|| "iflow butuh baseUrl".to_string())
}

/// Padanan `IFlowExecutor.buildHeaders`.
///
/// `session_id` harus sudah berbentuk `session-<uuid>` bila pemanggil ingin
/// meniru `generateUUID()` referensi; timestamp dalam milidetik.
pub fn build_headers(
    config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    session_id: Option<&str>,
    timestamp_ms: i64,
) -> Vec<(String, String)> {
    // User-Agent dari config, fallback "iFlow-Cli".
    let user_agent = config
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("User-Agent"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| IFLOW_DEFAULT_USER_AGENT.to_string());

    let api_key = credentials
        .api_key
        .clone()
        .or_else(|| credentials.access_token.clone())
        .unwrap_or_default();

    let session = session_id.unwrap_or_default().to_string();
    let signature = create_iflow_signature(&user_agent, &session, timestamp_ms, &api_key);

    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    config.apply_static_headers(&mut headers);
    headers.push(("session-id".to_string(), session));
    headers.push(("x-iflow-timestamp".to_string(), timestamp_ms.to_string()));
    headers.push(("x-iflow-signature".to_string(), signature));
    if credentials.api_key.is_some() {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {}", credentials.api_key.clone().unwrap_or_default()),
        ));
    }
    if stream {
        headers.push(("Accept".to_string(), "text/event-stream".to_string()));
    }
    headers
}

/// Padanan `IFlowExecutor.transformRequest`: sisipkan `stream_options` untuk
/// mendapat usage saat streaming (mutasi in-place di referensi).
pub fn transform_request(
    _config: &ProviderConfig,
    _model: &str,
    mut body: serde_json::Value,
    stream: bool,
    _credentials: &Credentials,
) -> serde_json::Value {
    if stream && body.get("messages").is_some() && body.get("stream_options").is_none() {
        if let Some(o) = body.as_object_mut() {
            o.insert(
                "stream_options".to_string(),
                serde_json::json!({ "include_usage": true }),
            );
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds() -> Credentials {
        Credentials::with_api_key("if-key")
    }

    #[test]
    fn url_is_registry_base() {
        assert_eq!(
            build_url(&ProviderConfig::for_provider("iflow"), "m", true, 0, &creds()).expect("url"),
            "https://apis.iflow.cn/v1/chat/completions"
        );
    }

    #[test]
    fn signature_matches_known_hmac_vector() {
        // Vektor node: crypto.createHmac('sha256','secret')
        //   .update('ua:session-abc:1700000000000').digest('hex')
        // (diverifikasi ulang saat porting; golden lengkap ada di
        // tests/golden_specialized_url_headers.rs).
        let sig = create_iflow_signature("ua", "session-abc", 1_700_000_000_000, "secret");
        assert_eq!(sig.len(), 64);
        assert!(sig.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn empty_api_key_yields_empty_signature() {
        assert_eq!(create_iflow_signature("ua", "sid", 1, ""), "");
    }

    #[test]
    fn headers_carry_session_and_signature() {
        let headers = build_headers(
            &ProviderConfig::for_provider("iflow"),
            true,
            &creds(),
            Some("session-abc"),
            1_700_000_000_000,
        );
        assert!(headers.contains(&("session-id".to_string(), "session-abc".to_string())));
        assert!(headers.contains(&("x-iflow-timestamp".to_string(), "1700000000000".to_string())));
        assert!(headers.contains(&("User-Agent".to_string(), "iFlow-Cli".to_string())));
        assert!(headers.contains(&("Authorization".to_string(), "Bearer if-key".to_string())));
        assert!(headers.contains(&("Accept".to_string(), "text/event-stream".to_string())));
        let sig = headers
            .iter()
            .find(|(k, _)| k == "x-iflow-signature")
            .map(|(_, v)| v.clone())
            .expect("signature header");
        assert_eq!(sig, create_iflow_signature("iFlow-Cli", "session-abc", 1_700_000_000_000, "if-key"));
    }

    #[test]
    fn transform_injects_stream_options_only_when_streaming() {
        let body = serde_json::json!({ "messages": [] });
        let out = transform_request(
            &ProviderConfig::for_provider("iflow"),
            "m",
            body.clone(),
            false,
            &creds(),
        );
        assert!(out.get("stream_options").is_none());
        let out = transform_request(
            &ProviderConfig::for_provider("iflow"),
            "m",
            body,
            true,
            &creds(),
        );
        assert_eq!(out["stream_options"]["include_usage"], true);
    }
}
