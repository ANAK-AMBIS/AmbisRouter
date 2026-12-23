//! Golden test `specialized_url_headers` (Fase 3C).
//!
//! Nilai expected disalin dari unit test referensi 9router (`tests/unit/*.test.js`),
//! BUKAN dari hasil port ini sendiri. Setiap kasus memanggil fungsi
//! build_url/build_headers khusus dengan kredensial hermetik + argumen
//! deterministic (session id, project slug, timestamp, amz-date) dan
//! membandingkan dengan nilai referensi.
//!
//! Rujukan referensi:
//! - `tests/unit/azure.test.js`
//! - `tests/unit/bedrock-provider.test.js`, `tests/unit/aws-sigv4.test.js`
//! - `tests/unit/vertex-location.test.js` (7 URL)
//! - `tests/unit/gemini-cli.test.js`
//! - `tests/unit/github.test.js`
//! - `tests/unit/iflow.test.js`
//! - `tests/unit/ollama-local.test.js`
//! - `tests/unit/commandcode-headers.test.js`

use ambis_engine::executor_specialized::azure;
use ambis_engine::executor_specialized::bedrock;
use ambis_engine::executor_specialized::codex;
use ambis_engine::executor_specialized::commandcode;
use ambis_engine::executor_specialized::credentials::{Credentials, ProviderSpecificData};
use ambis_engine::executor_specialized::gemini_cli;
use ambis_engine::executor_specialized::github;
use ambis_engine::executor_specialized::iflow;
use ambis_engine::executor_specialized::ollama_local;
use ambis_engine::executor_specialized::vertex;
use ambis_engine::executor_specialized::ProviderConfig;

fn cfg(provider: &str) -> ProviderConfig {
    ProviderConfig::for_provider(provider)
}

fn psd_with(apply: impl FnOnce(&mut ProviderSpecificData)) -> ProviderSpecificData {
    let mut psd = ProviderSpecificData::default();
    apply(&mut psd);
    psd
}

fn expect_header<'a>(headers: &'a [(String, String)], name: &str) -> &'a str {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("header {name:?} missing"))
        .1
        .as_str()
}

// ---------------------------------------------------------------------------
// Azure — `tests/unit/azure.test.js`
// ---------------------------------------------------------------------------
#[test]
fn azure_url_defaults_match_reference() {
    // Referensi: endpoint default https://api.openai.com, apiVersion
    // 2024-10-01-preview, deployment default gpt-4.
    let creds = Credentials::with_api_key("az-key");
    let url = azure::build_url(&cfg("azure"), "gpt-4", true, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://api.openai.com/openai/deployments/gpt-4/chat/completions?api-version=2024-10-01-preview"
    );
}

#[test]
fn azure_url_with_psd_matches_reference() {
    let psd = psd_with(|p| {
        p.azure_endpoint = Some("https://my-resource.openai.azure.com".to_string());
        p.deployment = Some("my-deploy".to_string());
        p.api_version = Some("2023-03-15-preview".to_string());
        p.organization = Some("org-123".to_string());
    });
    let creds = Credentials {
        api_key: Some("az-key".to_string()),
        provider_specific: psd,
        ..Default::default()
    };
    let url = azure::build_url(&cfg("azure"), "ignored", false, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://my-resource.openai.azure.com/openai/deployments/my-deploy/chat/completions?api-version=2023-03-15-preview"
    );
    let headers = azure::build_headers(&cfg("azure"), false, &creds, None);
    assert_eq!(expect_header(&headers, "api-key"), "az-key");
    assert_eq!(expect_header(&headers, "OpenAI-Organization"), "org-123");
    assert_eq!(expect_header(&headers, "Content-Type"), "application/json");
}

// ---------------------------------------------------------------------------
// Bedrock — `tests/unit/bedrock-provider.test.js` + `aws-sigv4.test.js`
// ---------------------------------------------------------------------------
#[test]
fn bedrock_url_and_sigv4_match_reference() {
    let psd = psd_with(|p| {
        p.access_key_id = Some("AKIDEXAMPLE".to_string());
        p.region = Some("us-east-1".to_string());
    });
    let creds = Credentials {
        api_key: Some("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string()),
        provider_specific: psd,
        ..Default::default()
    };
    let model = "us.anthropic.claude-sonnet-4-20250514-v1:0";
    let url = bedrock::build_url(&cfg("bedrock"), model, true, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://bedrock-runtime.us-east-1.amazonaws.com/model/us.anthropic.claude-sonnet-4-20250514-v1%3A0/invoke-with-response-stream"
    );

    // Signature vektor aws-sigv4.test.js (deterministik dengan jam injected).
    let aws = bedrock::resolve_static_credentials(&creds).expect("aws");
    let signed = bedrock::sign_bedrock_request(
        model,
        true,
        r#"{"anthropic_version":"bedrock-2023-05-31","messages":[]}"#,
        &creds,
        &aws,
        "20150830T123600Z",
        "20150830",
    )
    .expect("sign");
    assert_eq!(
        signed.authorization,
        "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/bedrock/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature=53d28679a943780f541a376e6ae08bb2b10379169a756a881a166d63132c94ab"
    );
    assert_eq!(expect_header(&signed.headers, "x-amz-date"), "20150830T123600Z");
}

// ---------------------------------------------------------------------------
// Codex — `tests/unit/codex.test.js` (origin session headers)
// ---------------------------------------------------------------------------
#[test]
fn codex_url_and_origin_headers_match_reference() {
    let creds = Credentials::with_access_token("sess");
    let url = codex::build_url(&cfg("codex"), "gpt-5.6-sol", true, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://chatgpt.com/backend-api/codex/responses"
    );
    let headers = codex::build_headers(&cfg("codex"), true, &creds, Some("req-123"));
    assert_eq!(expect_header(&headers, "originator"), "codex_cli_rs");
    assert_eq!(expect_header(&headers, "User-Agent"), "codex_cli_rs/0.159.0");
    assert_eq!(expect_header(&headers, "version"), "0.159.0");
    assert_eq!(expect_header(&headers, "Authorization"), "Bearer sess");
    assert_eq!(expect_header(&headers, "Content-Type"), "application/json");
    assert_eq!(expect_header(&headers, "Accept"), "text/event-stream");
}

// ---------------------------------------------------------------------------
// Command Code — `tests/unit/commandcode-headers.test.js`
// ---------------------------------------------------------------------------
#[test]
fn commandcode_url_and_headers_match_reference() {
    let creds = Credentials::with_api_key("cc-key");
    let url = commandcode::build_url(&cfg("commandcode"), "m", true, 0, &creds).expect("url");
    assert_eq!(url, "https://api.commandcode.ai/alpha/generate");
    let headers = commandcode::build_headers(
        &cfg("commandcode"),
        true,
        &creds,
        Some("my-project"),
        Some("session-thread"),
    );
    assert_eq!(expect_header(&headers, "User-Agent"), "cli");
    assert_eq!(expect_header(&headers, "x-command-code-version"), "1.88.0");
    assert_eq!(expect_header(&headers, "x-cli-environment"), "production");
    assert_eq!(expect_header(&headers, "x-cli-surface"), "cli");
    assert_eq!(expect_header(&headers, "x-taste-learning"), "false");
    assert_eq!(expect_header(&headers, "x-project-slug"), "my-project");
    assert_eq!(expect_header(&headers, "x-session-id"), "session-thread");
    assert_eq!(expect_header(&headers, "Authorization"), "Bearer cc-key");
    assert_eq!(expect_header(&headers, "Accept"), "text/event-stream");
}

// ---------------------------------------------------------------------------
// Gemini CLI — `tests/unit/gemini-cli.test.js`
// ---------------------------------------------------------------------------
#[test]
fn gemini_cli_url_and_headers_match_reference() {
    let creds = Credentials::with_access_token("google-token");
    let url = gemini_cli::build_url(&cfg("gemini-cli"), "gemini-2.5-pro", true, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse"
    );
    let headers = gemini_cli::build_headers(
        &cfg("gemini-cli"),
        true,
        &creds,
        Some("gemini-2.5-pro"),
    );
    assert_eq!(expect_header(&headers, "Authorization"), "Bearer google-token");
    assert!(expect_header(&headers, "User-Agent").starts_with("GeminiCLI/0.34.0/gemini-2.5-pro ("));
    assert_eq!(
        expect_header(&headers, "X-Goog-Api-Client"),
        "google-genai-sdk/1.41.0 gl-node/v22.19.0"
    );
    assert_eq!(expect_header(&headers, "Accept"), "text/event-stream");
}

// ---------------------------------------------------------------------------
// GitHub Copilot — `tests/unit/github.test.js`
// ---------------------------------------------------------------------------
#[test]
fn github_url_and_copilot_headers_match_reference() {
    let mut creds = Credentials::with_access_token("gho_token");
    creds.copilot_token = Some("tid=abc".to_string());
    let url = github::build_url(&cfg("github"), "claude-sonnet-4-5", true, 0, &creds).expect("url");
    assert_eq!(url, "https://api.githubcopilot.com/chat/completions");
    let headers = github::build_headers(&cfg("github"), true, &creds, Some("rid-1"));
    assert_eq!(expect_header(&headers, "Authorization"), "Bearer tid=abc");
    assert_eq!(expect_header(&headers, "Content-Type"), "application/json");
    assert_eq!(expect_header(&headers, "copilot-integration-id"), "vscode-chat");
    assert_eq!(expect_header(&headers, "editor-version"), "vscode/1.110.0");
    assert_eq!(expect_header(&headers, "editor-plugin-version"), "copilot-chat/0.38.0");
    assert_eq!(expect_header(&headers, "user-agent"), "GitHubCopilotChat/0.38.0");
    assert_eq!(expect_header(&headers, "openai-intent"), "conversation-panel");
    assert_eq!(expect_header(&headers, "x-github-api-version"), "2025-04-01");
    assert_eq!(expect_header(&headers, "X-Initiator"), "user");
    assert_eq!(expect_header(&headers, "anthropic-version"), "2023-06-01");
    assert_eq!(expect_header(&headers, "Accept"), "text/event-stream");
}

// ---------------------------------------------------------------------------
// iFlow — `tests/unit/iflow.test.js`
// ---------------------------------------------------------------------------
#[test]
fn iflow_url_and_signature_headers_match_reference() {
    let creds = Credentials::with_api_key("iflow-key");
    let url = iflow::build_url(&cfg("iflow"), "m", true, 0, &creds).expect("url");
    assert_eq!(url, "https://apis.iflow.cn/v1/chat/completions");
    let headers = iflow::build_headers(
        &cfg("iflow"),
        true,
        &creds,
        Some("session-<uuid>"),
        1_700_000_000_000,
    );
    assert_eq!(expect_header(&headers, "User-Agent"), "iFlow-Cli");
    assert_eq!(expect_header(&headers, "session-id"), "session-<uuid>");
    assert_eq!(expect_header(&headers, "x-iflow-timestamp"), "1700000000000");
    assert_eq!(expect_header(&headers, "Authorization"), "Bearer iflow-key");
    // Signature = hex HMAC-SHA256("iFlow-Cli:session-<uuid>:1700000000000", iflow-key).
    assert_eq!(
        expect_header(&headers, "x-iflow-signature"),
        &iflow::create_iflow_signature("iFlow-Cli", "session-<uuid>", 1_700_000_000_000, "iflow-key")
    );
}

// ---------------------------------------------------------------------------
// Ollama Local — `tests/unit/ollama-local.test.js`
// ---------------------------------------------------------------------------
#[test]
fn ollama_local_url_matches_reference() {
    let creds = Credentials::default();
    let url = ollama_local::build_url(&cfg("ollama-local"), "m", false, 0, &creds).expect("url");
    assert_eq!(url, "http://localhost:11434/api/chat");

    let mut creds = Credentials::default();
    creds.provider_specific.base_url = Some("http://192.168.1.5:11434/".to_string());
    let url = ollama_local::build_url(&cfg("ollama-local"), "m", false, 0, &creds).expect("url");
    assert_eq!(url, "http://192.168.1.5:11434/api/chat");
}

// ---------------------------------------------------------------------------
// Vertex — `tests/unit/vertex-location.test.js` (7 URL kasus)
// ---------------------------------------------------------------------------
#[test]
fn vertex_raw_key_projectless_url_matches_reference() {
    // Referensi `vertex-location.test.js`: raw API key tanpa projectId →
    // endpoint projectless dengan `?key=`.
    let creds = Credentials::with_api_key("test-key");
    let url = vertex::build_url(&cfg("vertex"), "gemini-2.5-flash", false, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash:generateContent?key=test-key"
    );
}

#[test]
fn vertex_raw_key_with_project_url_matches_reference() {
    let psd = psd_with(|p| {
        p.project_id = Some("test-project".to_string());
        p.location = Some("us-central1".to_string());
    });
    let creds = Credentials {
        api_key: Some("test-key".to_string()),
        provider_specific: psd,
        ..Default::default()
    };
    let url = vertex::build_url(&cfg("vertex"), "gemini-2.5-flash", true, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://aiplatform.googleapis.com/v1/projects/test-project/locations/us-central1/publishers/google/models/gemini-2.5-flash:streamGenerateContent?alt=sse&key=test-key"
    );
}

#[test]
fn vertex_oauth_url_matches_reference() {
    // OAuth (accessToken) → Bearer header, URL tanpa `?key=`.
    let psd = psd_with(|p| {
        p.project_id = Some("test-project".to_string());
        p.location = Some("europe-west4".to_string());
    });
    let creds = Credentials {
        access_token: Some("test-token".to_string()),
        provider_specific: psd,
        ..Default::default()
    };
    let url = vertex::build_url(&cfg("vertex"), "gemini-2.5-flash", false, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://aiplatform.googleapis.com/v1/projects/test-project/locations/europe-west4/publishers/google/models/gemini-2.5-flash:generateContent"
    );
    let headers = vertex::build_headers(&cfg("vertex"), false, &creds, None);
    assert_eq!(expect_header(&headers, "Authorization"), "Bearer test-token");
    assert!(!headers.iter().any(|(k, _)| k == "Accept"));
}

#[test]
fn vertex_partner_url_matches_reference() {
    let psd = psd_with(|p| {
        p.project_id = Some("test-project".to_string());
        p.location = Some("eu".to_string());
    });
    let creds = Credentials {
        api_key: Some("test-key".to_string()),
        provider_specific: psd,
        ..Default::default()
    };
    let url = vertex::build_url(&cfg("vertex-partner"), "partner-model", true, 0, &creds).expect("url");
    assert_eq!(
        url,
        "https://aiplatform.googleapis.com/v1/projects/test-project/locations/global/endpoints/openapi/chat/completions?key=test-key"
    );
}