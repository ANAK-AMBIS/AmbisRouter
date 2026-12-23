//! Amazon Bedrock — port `open-sse/executors/bedrock.js` bagian deterministik:
//! buildUrl (model family check + region + escape), transformRequest
//! (anthropic_version), buildHeaders (Accept eventstream), dan SigV4 signing
//! via [super::sigv4].
//!
//! Profil AWS/SSO (`shared/awsCredentials.js` mode "profile") TIDAK diport —
//! butuh SDK kredensial; Fase 6/bagian B yang menambahkan. Resolusi statis
//! (accessKeyId/secretAccessKey/sessionToken + region + validasi regex)
//! diport di modul ini karena SigV4 perlu menandatangani dengan key itu.

use super::credentials::{Credentials, EnvMap};
use super::sigv4::{escape_uri, sign_request, AwsCredentials, SignRequest};
use super::ProviderConfig;

/// `config/awsConstants.js#BEDROCK`.
pub const BEDROCK_SERVICE: &str = "bedrock";
pub const BEDROCK_DEFAULT_REGION: &str = "us-east-1";
pub const BEDROCK_ANTHROPIC_VERSION: &str = "bedrock-2023-05-31";
pub const BEDROCK_STREAM_PATH: &str = "invoke-with-response-stream";
pub const BEDROCK_INVOKE_PATH: &str = "invoke";

/// `AWS_REGION_PATTERN` (`awsConstants.js` baris 34).
pub fn is_valid_aws_region(region: &str) -> bool {
    region.len() >= 1
        && region.len() <= 31
        && region.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && region
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Wire format executor ini: "claude" (Anthropic) atau "openai" (xAI Grok).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BedrockWire {
    Claude,
    Openai,
}

impl BedrockWire {
    /// Pola family model (`modelFamilyPatterns`), dibangun manual dari regex:
    /// `(^|[./])anthropic\.` dan `(^|[./])xai\.`.
    pub fn model_matches_family(self, model: &str) -> bool {
        let marker = match self {
            BedrockWire::Claude => "anthropic.",
            BedrockWire::Openai => "xai.",
        };
        let bytes = model.as_bytes();
        let mut start = 0usize;
        while let Some(pos) = model[start..].find(marker) {
            let abs = start + pos;
            let before_ok = abs == 0
                || bytes[abs - 1] == b'.'
                || bytes[abs - 1] == b'/';
            if before_ok {
                return true;
            }
            start = abs + 1;
            if start >= model.len() {
                break;
            }
        }
        false
    }

    /// Hint pesan error (`modelFamilyHints`).
    pub fn family_hint(self) -> &'static str {
        match self {
            BedrockWire::Claude => {
                "an Anthropic model, e.g. \"us.anthropic.claude-sonnet-4-5-20250929-v1:0\""
            }
            BedrockWire::Openai => "an xAI model, e.g. \"us.xai.grok-4.6\"",
        }
    }
}

/// Padanan `resolveRegion(credentials, env)`: psd.region → AWS_REGION →
/// AWS_DEFAULT_REGION → "us-east-1", dengan trim + validasi regex.
pub fn resolve_region(
    credentials: &Credentials,
    env: &EnvMap,
) -> Result<String, String> {
    let candidates: [(Option<String>, &str); 4] = [
        (
            credentials.provider_specific.region.clone(),
            "providerSpecificData.region",
        ),
        (env.get("AWS_REGION").cloned(), "the AWS_REGION environment variable"),
        (
            env.get("AWS_DEFAULT_REGION").cloned(),
            "the AWS_DEFAULT_REGION environment variable",
        ),
        (
            Some(BEDROCK_DEFAULT_REGION.to_string()),
            "the built-in default",
        ),
    ];
    let (raw_region, source) = candidates
        .iter()
        .find(|(value, _)| value.as_deref().is_some_and(|v| !v.is_empty()))
        .map(|(value, source)| (value.clone().unwrap_or_default(), *source))
        .expect("default region selalu ada");

    let region = raw_region.trim().to_string();
    if !is_valid_aws_region(&region) {
        return Err(format!(
            "Invalid AWS region {raw_region:?} from {source}. A region looks like \"us-east-1\": lowercase letters, digits and hyphens only. It is used to build the Bedrock hostname, so anything else is rejected rather than sent to an unintended host."
        ));
    }
    Ok(region)
}

/// Kredensial statis (mode "static"): apiKey = secretAccessKey,
/// psd.accessKeyId = access key id, psd.sessionToken opsional.
/// ASIA… tanpa sessionToken ditolak, sesuai `readStaticCredentials`.
pub fn resolve_static_credentials(credentials: &Credentials) -> Result<AwsCredentials, String> {
    let psd = &credentials.provider_specific;
    let access_key_id = psd.access_key_id.clone().unwrap_or_default();
    let secret_access_key = credentials.api_key.clone().unwrap_or_default();

    if access_key_id.is_empty() || secret_access_key.is_empty() {
        return Err(
            "Bedrock static credentials are incomplete. Set the AWS secret access key as the provider API key and providerSpecificData.accessKeyId to the AWS access key id, or set providerSpecificData.profile to use a local AWS profile instead."
                .to_string(),
        );
    }

    if access_key_id.starts_with("ASIA") && psd.session_token.is_none() {
        return Err(
            "This looks like a temporary AWS access key (ASIA…) but no sessionToken was provided. Add providerSpecificData.sessionToken, or use providerSpecificData.profile so credentials are resolved and refreshed automatically."
                .to_string(),
        );
    }

    Ok(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token: psd.session_token.clone(),
    })
}

/// Padanan `BedrockExecutor.buildUrl` (dengan wire format eksplisit).
pub fn build_url(
    config: &ProviderConfig,
    model: &str,
    stream: bool,
    _url_index: usize,
    credentials: &Credentials,
) -> Result<String, String> {
    build_url_with_env(config, model, stream, credentials, &EnvMap::new())
}

/// Varian dengan env tabel eksplisit (untuk test hermetik).
pub fn build_url_with_env(
    _config: &ProviderConfig,
    model: &str,
    stream: bool,
    credentials: &Credentials,
    env: &EnvMap,
) -> Result<String, String> {
    build_url_for_wire(BedrockWire::Claude, model, stream, credentials, env)
}

/// Inti buildUrl dengan wire format eksplisit (bedrock-xai memakai Openai).
pub fn build_url_for_wire(
    wire: BedrockWire,
    model: &str,
    stream: bool,
    credentials: &Credentials,
    env: &EnvMap,
) -> Result<String, String> {
    let region = resolve_region(credentials, env)?;

    if !wire.model_matches_family(model) {
        return Err(format!(
            "Bedrock model {model:?} is not supported by the provider, which expects {}. Model families on Bedrock use different request and response shapes, so each gets its own provider entry rather than failing mid-stream after the call is billed.",
            wire.family_hint()
        ));
    }

    let action = if stream { BEDROCK_STREAM_PATH } else { BEDROCK_INVOKE_PATH };
    Ok(format!(
        "https://bedrock-runtime.{region}.amazonaws.com/model/{}/{action}",
        escape_uri(model)
    ))
}

/// Padanan `BedrockExecutor.buildHeaders` (pra-signing): Content-Type +
/// Accept eventstream/json.
pub fn build_headers(
    _config: &ProviderConfig,
    stream: bool,
    _credentials: &Credentials,
    _session_id: Option<&str>,
) -> Vec<(String, String)> {
    vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        (
            "Accept".to_string(),
            if stream {
                "application/vnd.amazon.eventstream".to_string()
            } else {
                "application/json".to_string()
            },
        ),
    ]
}

/// Padanan `BedrockExecutor.transformRequest`: buang `model` + `stream`,
/// wire claude menambah `anthropic_version` SETELAH spread (client version
/// boleh menang? tidak — versi bedrock menimpa).
pub fn transform_request_for_wire(
    wire: BedrockWire,
    _model: &str,
    mut body: serde_json::Value,
    _stream: bool,
    _credentials: &Credentials,
) -> serde_json::Value {
    if let Some(o) = body.as_object_mut() {
        o.remove("model");
        o.remove("stream");
        if wire == BedrockWire::Claude {
            o.insert(
                "anthropic_version".to_string(),
                serde_json::Value::String(BEDROCK_ANTHROPIC_VERSION.to_string()),
            );
        }
    }
    body
}

/// Padanan `BedrockExecutor.transformRequest` (wire claude).
pub fn transform_request(
    _config: &ProviderConfig,
    model: &str,
    body: serde_json::Value,
    stream: bool,
    credentials: &Credentials,
) -> serde_json::Value {
    transform_request_for_wire(BedrockWire::Claude, model, body, stream, credentials)
}

/// Hasil penandatanganan request Bedrock.
pub struct SignedBedrockRequest {
    pub url: String,
    /// Header final termasuk Authorization + x-amz-date (+ token sesi).
    pub headers: Vec<(String, String)>,
    pub authorization: String,
}

/// Padanan `execute()` bagian signing (`signAwsRequest`) dengan jam injected:
/// `amz_date` = "20150830T123600Z", `date_stamp` = "20150830".
///
/// Content-Length sengaja tidak ditandatangani (fetch yang set), sama seperti
/// referensi. Query string ditolak oleh sigv4::sign_request.
pub fn sign_bedrock_request(
    model: &str,
    stream: bool,
    body: &str,
    credentials: &Credentials,
    aws: &AwsCredentials,
    amz_date: &str,
    date_stamp: &str,
) -> Result<SignedBedrockRequest, String> {
    let env = EnvMap::new();
    let url = build_url_for_wire(BedrockWire::Claude, model, stream, credentials, &env)?;
    // Referensi menandatangani hanya Content-Type (+host+x-amz-date yang
    // ditambah signer); `Accept` dikirim tapi tidak masuk canonical signature.
    let mut base_headers = build_headers(&ProviderConfig::for_provider("bedrock"), stream, credentials, None);
    base_headers.retain(|(k, _)| k.eq_ignore_ascii_case("Content-Type"));
    let mut signed = sign_request(&SignRequest {
        method: "POST",
        url: &url,
        headers: &base_headers,
        body,
        region: &resolve_region(credentials, &env)?,
        service: BEDROCK_SERVICE,
        credentials: aws,
        double_encode_path: true,
        amz_date,
        date_stamp,
    })?;
    // `Accept` dikirim tanpa ditandatangani (mencerminkan fetch referensi).
    if stream && !signed.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Accept")) {
        signed.headers.push((
            "Accept".to_string(),
            "application/vnd.amazon.eventstream".to_string(),
        ));
    }
    if !signed.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Authorization")) {
        signed
            .headers
            .push(("Authorization".to_string(), signed.authorization.clone()));
    }
    Ok(SignedBedrockRequest {
        url,
        headers: signed.headers,
        authorization: signed.authorization,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor_specialized::credentials::ProviderSpecificData;

    fn static_creds() -> Credentials {
        let mut psd = ProviderSpecificData::default();
        psd.access_key_id = Some("AKIDEXAMPLE".to_string());
        psd.region = Some("eu-central-1".to_string());
        Credentials {
            api_key: Some("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string()),
            provider_specific: psd,
            ..Default::default()
        }
    }

    const MODEL: &str = "us.anthropic.claude-sonnet-4-20250514-v1:0";

    #[test]
    fn url_matches_reference_golden() {
        let creds = static_creds();
        let url = build_url(&ProviderConfig::for_provider("bedrock"), MODEL, true, 0, &creds).expect("url");
        assert_eq!(
            url,
            "https://bedrock-runtime.eu-central-1.amazonaws.com/model/us.anthropic.claude-sonnet-4-20250514-v1%3A0/invoke-with-response-stream"
        );
        let url = build_url(&ProviderConfig::for_provider("bedrock"), MODEL, false, 0, &creds).expect("url");
        assert!(url.ends_with("/invoke"));
    }

    #[test]
    fn region_from_env_then_default() {
        let mut env = EnvMap::new();
        env.insert("AWS_REGION".to_string(), "ap-northeast-1".to_string());
        let creds = Credentials::default();
        let url = build_url_with_env(
            &ProviderConfig::for_provider("bedrock"),
            MODEL,
            true,
            &creds,
            &env,
        )
        .expect("url");
        assert!(url.contains("bedrock-runtime.ap-northeast-1."));

        let url = build_url_with_env(
            &ProviderConfig::for_provider("bedrock"),
            MODEL,
            true,
            &creds,
            &EnvMap::new(),
        )
        .expect("url");
        assert!(url.contains("bedrock-runtime.us-east-1."));
    }

    #[test]
    fn region_validation_rejects_host_injection() {
        let mut psd = ProviderSpecificData::default();
        psd.region = Some("evil.com/x".to_string());
        let creds = Credentials {
            provider_specific: psd,
            ..Default::default()
        };
        assert!(resolve_region(&creds, &EnvMap::new()).is_err());
    }

    #[test]
    fn family_check_rejects_wrong_model() {
        let creds = static_creds();
        let err = build_url(
            &ProviderConfig::for_provider("bedrock"),
            "meta.llama3-70b-instruct-v1:0",
            true,
            0,
            &creds,
        )
        .unwrap_err();
        assert!(err.contains("not supported by"));
        // xai model valid untuk wire openai.
        assert!(BedrockWire::Openai.model_matches_family("us.xai.grok-4.6"));
        assert!(BedrockWire::Claude.model_matches_family("us.anthropic.claude-sonnet-4-5"));
        assert!(BedrockWire::Claude.model_matches_family("anthropic.claude-3-haiku"));
        assert!(!BedrockWire::Claude.model_matches_family("us.xai.grok"));
    }

    #[test]
    fn transform_strips_model_and_pins_anthropic_version() {
        let creds = static_creds();
        let body = serde_json::json!({
            "model": MODEL,
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }],
            "max_tokens": 8
        });
        let out = transform_request(&ProviderConfig::for_provider("bedrock"), MODEL, body, true, &creds);
        assert!(out.get("model").is_none());
        assert!(out.get("stream").is_none());
        assert_eq!(out["anthropic_version"], "bedrock-2023-05-31");
        assert_eq!(out["max_tokens"], 8);

        // Wire openai: tanpa anthropic_version.
        let out = transform_request_for_wire(
            BedrockWire::Openai,
            MODEL,
            serde_json::json!({ "model": "m", "messages": [] }),
            true,
            &creds,
        );
        assert!(out.get("anthropic_version").is_none());
    }

    #[test]
    fn incomplete_static_credentials_rejected() {
        let creds = Credentials::default();
        assert!(resolve_static_credentials(&creds).is_err());
        let mut psd = ProviderSpecificData::default();
        psd.access_key_id = Some("ASIAEXAMPLE".to_string());
        let creds = Credentials {
            api_key: Some("secret".to_string()),
            provider_specific: psd,
            ..Default::default()
        };
        let err = resolve_static_credentials(&creds).unwrap_err();
        assert!(err.contains("sessionToken"));
    }

    #[test]
    fn sigv4_signing_is_deterministic_and_matches_aws4_vector() {
        let mut creds = static_creds();
        // Vektor aws4 referensi pakai us-east-1; static_creds() default eu-central-1.
        creds.provider_specific.region = Some("us-east-1".to_string());
        let aws = resolve_static_credentials(&creds).expect("aws creds");
        let body = r#"{"anthropic_version":"bedrock-2023-05-31","messages":[]}"#;
        let signed = sign_bedrock_request(MODEL, true, body, &creds, &aws, "20150830T123600Z", "20150830")
            .expect("sign");
        // Vektor aws-sigv4.test.js referensi (diverifikasi dengan aws4).
        assert_eq!(
            signed.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/bedrock/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date, \
             Signature=53d28679a943780f541a376e6ae08bb2b10379169a756a881a166d63132c94ab"
                .replace("             ", "")
        );
    }
}
