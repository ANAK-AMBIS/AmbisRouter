use ambis_router::{
    admin_api::oidc_saml, dashboard_auth, BridgeError, Components, ConfigStore, Snapshot,
    WritableConfigStore,
};
use axum::{
    extract::Form,
    http::{header::SET_COOKIE, HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use base64::Engine;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use miniz_oxide::inflate::decompress_to_vec;
use ring::signature::{UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use serde_json::{json, Value};
use sha2::Digest;
use x509_certificate::{
    signing::InMemorySigningKeyPair,
    testutil::{rsa_cert, rsa_private_key},
    KeyInfoSigner, Sign, Signer,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

struct MemStore(Mutex<Snapshot>);

impl ConfigStore for MemStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

impl WritableConfigStore for MemStore {
    fn save(&self, snap: &Snapshot) -> Result<(), BridgeError> {
        *self.0.lock().unwrap() = snap.clone();
        Ok(())
    }

    fn import_from(&self, other: &dyn ConfigStore) -> Result<Snapshot, BridgeError> {
        let snap = other.load()?;
        self.save(&snap)?;
        Ok(snap)
    }
}

fn temp_usage_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-oidc-saml-{tag}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn() -> String {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let components = Components::with_config(store, temp_usage_path("api"));
    let app = Router::new()
        .nest("/api", oidc_saml::router())
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// Env global: test yang mengubah env harus serial.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn env_guard() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn clear_oidc_env() {
    for key in [
        "OIDC_ISSUER",
        "OIDC_CLIENT_ID",
        "OIDC_CLIENT_SECRET",
        "OIDC_REDIRECT_URI",
        "OIDC_SCOPES",
        "OIDC_LOGIN_LABEL",
    ] {
        std::env::remove_var(key);
    }
}

fn clear_saml_env() {
    for key in [
        "SAML_IDP_METADATA_URL",
        "SAML_SP_ENTITY_ID",
        "SAML_ACS_URL",
        "SAML_LOGIN_LABEL",
        "SAML_IDP_CERT",
    ] {
        std::env::remove_var(key);
    }
}

fn b64url_bytes(value: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value)
}

const JWT_KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

async fn mock_idp() -> String {
    async fn discovery(headers: HeaderMap) -> Json<Value> {
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("127.0.0.1");
        let base = format!("http://{host}");
        Json(json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "jwks_uri": format!("{base}/jwks"),
        }))
    }

    async fn token(
        headers: HeaderMap,
        Form(mut form): Form<HashMap<String, String>>,
    ) -> Json<Value> {
        // code dibawa test sebagai `code.<nonce>` supaya mock bisa menaruh nonce
        // yang sama dengan state yang disimpan endpoint /start.
        let code = form.remove("code").unwrap_or_default();
        let nonce = code.strip_prefix("code.").unwrap_or("wrong-nonce");
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("127.0.0.1");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let claims = json!({
            "iss": format!("http://{host}"),
            "aud": "test-client",
            "sub": "oidc-user",
            "email": "oidc@example.com",
            "name": "OIDC User",
            "nonce": nonce,
            "iat": now,
            "exp": now + 3600,
        });
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some("test-key".into());
        let id_token = encode(&header, &claims, &EncodingKey::from_secret(JWT_KEY)).unwrap();
        Json(json!({
            "access_token": "mock-access-token",
            "id_token": id_token,
            "token_type": "Bearer",
        }))
    }

    async fn jwks() -> Json<Value> {
        Json(json!({
            "keys": [{
                "kty": "oct",
                "k": b64url_bytes(JWT_KEY),
                "kid": "test-key",
                "alg": "HS256",
                "use": "sig",
            }],
        }))
    }

    let app = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(token))
        .route("/jwks", get(jwks));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split('?').nth(1)?;
    let prefix = format!("{key}=");
    let raw = query
        .split('&')
        .find_map(|part| part.strip_prefix(&prefix))?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn cookie_value(response: &reqwest::Response, name: &str) -> String {
    response
        .headers()
        .get(SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .find_map(|pair| {
            let (k, v) = pair.trim().split_once('=')?;
            (k == name).then(|| v.trim().to_owned())
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn oidc_providers_stub_when_unconfigured() {
    let _guard = env_guard();
    clear_oidc_env();
    let base = spawn().await;
    let res = reqwest::Client::new()
        .get(format!("{base}/api/auth/oidc/providers"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["configured"], false);
    assert_eq!(body["error"], "oidc not configured");
    let providers = body["providers"].as_array().expect("providers array");
    assert_eq!(providers.len(), 2);
    assert_eq!(providers[0]["id"], "oidc");
    assert_eq!(providers[0]["configured"], false);
}

#[tokio::test]
async fn oidc_start_builds_authorization_url_with_state_and_pkce() {
    let _guard = env_guard();
    clear_oidc_env();
    let idp = mock_idp().await;
    let base = spawn().await;
    std::env::set_var("OIDC_ISSUER", &idp);
    std::env::set_var("OIDC_CLIENT_ID", "test-client");
    std::env::set_var("OIDC_CLIENT_SECRET", "test-secret");
    std::env::set_var(
        "OIDC_REDIRECT_URI",
        format!("{base}/api/auth/oidc/callback"),
    );

    let res = reqwest::Client::new()
        .get(format!("{base}/api/auth/oidc/start"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let state_cookie = cookie_value(&res, "oidc_state");
    let body: Value = res.json().await.unwrap();
    let url = body["url"].as_str().expect("authorization URL");
    let state = body["state"].as_str().expect("state").to_owned();
    assert!(url.starts_with(&format!("{idp}/authorize")));
    assert_eq!(query_param(url, "response_type").as_deref(), Some("code"));
    assert_eq!(query_param(url, "client_id").as_deref(), Some("test-client"));
    assert_eq!(query_param(url, "code_challenge_method").as_deref(), Some("S256"));
    assert!(query_param(url, "code_challenge").is_some_and(|v| !v.is_empty()));
    assert_eq!(query_param(url, "state").as_deref(), Some(state.as_str()));
    assert!(query_param(url, "nonce").is_some_and(|v| !v.is_empty()));
    assert_eq!(state_cookie, state);
    clear_oidc_env();
}

#[tokio::test]
async fn oidc_callback_invalid_state_is_400() {
    let _guard = env_guard();
    clear_oidc_env();
    let base = spawn().await;
    std::env::set_var("OIDC_ISSUER", "http://127.0.0.1:1");
    std::env::set_var("OIDC_CLIENT_ID", "test-client");
    std::env::set_var("OIDC_CLIENT_SECRET", "test-secret");

    let res = reqwest::Client::new()
        .get(format!(
            "{base}/api/auth/oidc/callback?code=abc&state=bogus"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "invalid or expired state");
    clear_oidc_env();
}

#[tokio::test]
async fn oidc_callback_mock_exchange_sets_auth_token_cookie() {
    let _guard = env_guard();
    clear_oidc_env();
    std::env::set_var("JWT_SECRET", "oidc-saml-test-secret-not-for-production");
    let idp = mock_idp().await;
    let base = spawn().await;
    std::env::set_var("OIDC_ISSUER", &idp);
    std::env::set_var("OIDC_CLIENT_ID", "test-client");
    std::env::set_var("OIDC_CLIENT_SECRET", "test-secret");
    std::env::set_var(
        "OIDC_REDIRECT_URI",
        format!("{base}/api/auth/oidc/callback"),
    );

    let client = reqwest::Client::new();
    let started = client
        .get(format!("{base}/api/auth/oidc/start"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let state = started["state"].as_str().unwrap().to_owned();
    let nonce = query_param(started["url"].as_str().unwrap(), "nonce").unwrap();

    let res = client
        .get(format!(
            "{base}/api/auth/oidc/callback?code=code.{nonce}&state={state}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let auth_cookie = cookie_value(&res, "auth_token");
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["loginMethod"], "OIDC");
    assert_eq!(body["email"], "oidc@example.com");
    assert!(body.to_string().contains("mock-access-token") == false);
    assert!(body.to_string().contains("test-secret") == false);
    assert!(!auth_cookie.is_empty());
    assert!(dashboard_auth::verify_jwt(&auth_cookie).is_ok());
    clear_oidc_env();
}

#[tokio::test]
async fn saml_metadata_stub_when_unconfigured() {
    let _guard = env_guard();
    clear_saml_env();
    let base = spawn().await;
    let res = reqwest::Client::new()
        .get(format!("{base}/api/auth/saml/metadata"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["configured"], false);
    assert_eq!(body["error"], "saml not configured");
}

#[tokio::test]
async fn saml_acs_invalid_payload_is_400() {
    let _guard = env_guard();
    clear_saml_env();
    let base = spawn().await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/auth/saml/acs"))
        .form(&[("RelayState", "anything")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "saml missing response");
}

fn b64_std(bytes: impl AsRef<[u8]>) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn inflate_raw(input: &[u8]) -> String {
    let out = decompress_to_vec(input).unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

async fn mock_saml_idp() -> String {
    async fn metadata(headers: HeaderMap) -> String {
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("127.0.0.1");
        format!(
            "<EntityDescriptor xmlns=\"urn:oasis:names:tc:SAML:2.0:metadata\">\
<IDPSSODescriptor protocolSupportEnumeration=\"urn:oasis:names:tc:SAML:2.0:protocol\">\
<SingleSignOnService Binding=\"urn:oasis:names:tc:SAML:2.0:binding:HTTP-Redirect\" \
Location=\"http://{host}/sso\"/></IDPSSODescriptor></EntityDescriptor>"
        )
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, axum::routing::get(metadata)).await.unwrap()
    });
    base
}

fn signed_saml_response(request_id: &str, key: &InMemorySigningKeyPair) -> String {
    let signed_info = format!(
        "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">\
<ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"/>\
<ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/>\
<ds:Reference URI=\"#assert-1\"><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/>\
<ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>",
        digest = b64_std([0u8; 32])
    );
    // DigestValue dihitung ulang setelah assertion final dibentuk.
    let assertion = format!(
        "<saml:Assertion xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"assert-1\">\
<saml:Issuer>idp</saml:Issuer><saml:Subject><saml:NameID>saml@example.com</saml:NameID>\
</saml:Subject></saml:Assertion>"
    );
    let digest = b64_std(sha2::Sha256::digest(assertion.as_bytes()));
    let signed_info = signed_info.replace(&b64_std([0u8; 32]), &digest);
    let signature = key.try_sign(signed_info.as_bytes()).unwrap();
    let cert = rsa_cert();
    assert_eq!(cert.public_key_data().as_ref(), key.public_key_data().as_ref());
    let public_key = cert.public_key_data();
    let verifier = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public_key.as_ref());
    assert!(
        verifier
            .verify(signed_info.as_bytes(), signature.as_ref())
            .is_ok(),
        "local signature sanity check failed"
    );
    format!(
        "<samlp:Response xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
ID=\"resp-1\" InResponseTo=\"{request_id}\">{assertion}\
<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{signed_info}\
<ds:SignatureValue>{}</ds:SignatureValue></ds:Signature></samlp:Response>",
        b64_std(signature)
    )
}

#[tokio::test]
async fn saml_acs_signed_response_sets_auth_token_cookie() {
    let _guard = env_guard();
    clear_saml_env();
    std::env::set_var("JWT_SECRET", "saml-test-secret-not-for-production");
    let idp = mock_saml_idp().await;
    let base = spawn().await;
    std::env::set_var("SAML_IDP_METADATA_URL", format!("{idp}/metadata"));
    std::env::set_var("SAML_SP_ENTITY_ID", "urn:ambis-router:sp");
    std::env::set_var("SAML_ACS_URL", format!("{base}/api/auth/saml/acs"));
    std::env::set_var("SAML_IDP_CERT", rsa_cert().encode_pem());

    let client = reqwest::Client::new();
    let started = client
        .get(format!("{base}/api/auth/saml/start"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let state = started["state"].as_str().unwrap().to_owned();
    let request_id = started["requestId"].as_str().unwrap().to_owned();
    let url = started["url"].as_str().unwrap();
    let raw_request = query_param(url, "SAMLRequest").unwrap();
    let deflated = base64::engine::general_purpose::STANDARD
        .decode(raw_request)
        .unwrap();
    let request_xml = inflate_raw(&deflated);
    assert!(request_xml.contains("<samlp:AuthnRequest"));
    assert!(request_xml.contains(&request_id));

    let key = rsa_private_key();
    let response = signed_saml_response(&request_id, &key);
    let res = client
        .post(format!("{base}/api/auth/saml/acs"))
        .form(&[
            ("SAMLResponse", b64_std(response.as_bytes())),
            ("RelayState", state),
        ])
        .send()
        .await
        .unwrap();
    let status = res.status();
    let auth_cookie = cookie_value(&res, "auth_token");
    let body: Value = res.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["loginMethod"], "SAML");
    assert_eq!(body["email"], "saml@example.com");
    assert!(!auth_cookie.is_empty());
    assert!(dashboard_auth::verify_jwt(&auth_cookie).is_ok());
    clear_saml_env();
}
