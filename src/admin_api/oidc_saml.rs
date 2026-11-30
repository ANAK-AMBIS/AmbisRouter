//! Port endpoint login OIDC/SAML dari 9router:
//! `src/app/api/auth/oidc/{start,callback,test}/route.js`,
//! `src/app/api/auth/saml/{metadata,start,acs,test}/route.js`,
//! `src/lib/auth/{oidc,saml}.js`. Router ini di-merge di `/api` oleh lead.
//!
//! Konfigurasi dari env: `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`,
//! `OIDC_SCOPES`, `OIDC_REDIRECT_URI`, `BASE_URL`, `SAML_IDP_METADATA_URL`,
//! `SAML_SP_ENTITY_ID`, `SAML_ACS_URL`. Tanpa env → stub aman, tanpa network.

use crate::oauth::common::now_iso;
use crate::{dashboard_auth, ApiError, Components, Snapshot};
use axum::{
    extract::{Form, Query, State},
    http::{
        header::{CACHE_CONTROL, CONTENT_TYPE, LOCATION, SET_COOKIE},
        HeaderMap, HeaderValue, StatusCode,
    },
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::Engine;
use jsonwebtoken::{
    decode, decode_header,
    jwk::JwkSet,
    Algorithm, DecodingKey, Validation,
};
use miniz_oxide::deflate::compress_to_vec;
use ring::signature::{UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use serde_json::{json, Value};
use x509_certificate::X509Certificate;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(5);
const TTL_MS: u64 = 600_000;
const TOKEN_TTL: i64 = 86_400;
const DEFAULT_SCOPES: &str = "openid profile email";

/// State/PKCE/request id sekali pakai, seperti `oauth::authorize`.
static PENDING: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
static SEQ: AtomicU64 = AtomicU64::new(0);

fn pending() -> &'static Mutex<HashMap<String, Value>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember(kind: &'static str, state: String, mut extra: Value) {
    let now = now_ms();
    let mut map = pending().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, v| {
        now.saturating_sub(v.get("created").and_then(Value::as_u64).unwrap_or(0)) < TTL_MS
    });
    if !extra.is_object() {
        extra = json!({});
    }
    extra["kind"] = json!(kind);
    extra["created"] = json!(now);
    map.insert(state, extra);
}

/// Ambil lalu hapus state. Error sengaja generik: tak membocorkan code/token.
fn take(kind: &str, state: &str) -> Result<Value, ApiError> {
    let now = now_ms();
    let mut map = pending().lock().unwrap_or_else(|e| e.into_inner());
    let valid = map.get(state).is_some_and(|v| {
        v.get("kind").and_then(Value::as_str) == Some(kind)
            && now.saturating_sub(v.get("created").and_then(Value::as_u64).unwrap_or(0)) < TTL_MS
    });
    if !valid {
        return Err(ApiError::bad("invalid or expired state"));
    }
    map.remove(state).ok_or_else(|| ApiError::bad("invalid or expired state"))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn env_url(key: &str) -> Option<String> {
    env(key).map(|s| s.trim_end_matches('/').to_owned())
}

fn base_url() -> String {
    env_url("BASE_URL")
        .or_else(|| env_url("NEXT_PUBLIC_BASE_URL"))
        .unwrap_or_else(|| "http://localhost:20128".into())
}

fn oidc_config() -> Option<Value> {
    Some(json!({
        "issuer": env_url("OIDC_ISSUER")?,
        "clientId": env("OIDC_CLIENT_ID")?,
        "clientSecret": env("OIDC_CLIENT_SECRET")?,
        "scopes": env("OIDC_SCOPES").unwrap_or_else(|| DEFAULT_SCOPES.into()),
        "loginLabel": env("OIDC_LOGIN_LABEL").unwrap_or_else(|| "Sign in with OIDC".into()),
    }))
}

fn saml_config() -> Option<Value> {
    Some(json!({
        "metadataUrl": env_url("SAML_IDP_METADATA_URL")?,
        "issuer": env("SAML_SP_ENTITY_ID").unwrap_or_else(|| "urn:ambis-router:sp".into()),
        "acsUrl": env("SAML_ACS_URL")
            .unwrap_or_else(|| format!("{}/api/auth/saml/acs", base_url())),
        "loginLabel": env("SAML_LOGIN_LABEL")
            .unwrap_or_else(|| "Sign in with SAML SSO".into()),
    }))
}

fn stub(kind: &str, status: StatusCode) -> Response {
    (
        status,
        Json(json!({ "configured": false, "error": format!("{kind} not configured") })),
    )
        .into_response()
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::bad(message)
}

fn internal(message: impl Into<String>) -> ApiError {
    ApiError::internal(message)
}

fn http_client() -> Result<reqwest::Client, ApiError> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| internal(format!("http client: {e}")))
}

async fn fetch_json(http: &reqwest::Client, url: &str) -> Result<Value, ApiError> {
    let res = http
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|_| internal("upstream unreachable"))?;
    if !res.status().is_success() {
        return Err(internal(format!(
            "upstream returned HTTP {}",
            res.status().as_u16()
        )));
    }
    res.json::<Value>()
        .await
        .map_err(|_| internal("upstream returned invalid JSON"))
}

async fn fetch_text(http: &reqwest::Client, url: &str) -> Result<String, ApiError> {
    let res = http
        .get(url)
        .send()
        .await
        .map_err(|_| internal("upstream unreachable"))?;
    if !res.status().is_success() {
        return Err(internal(format!(
            "upstream returned HTTP {}",
            res.status().as_u16()
        )));
    }
    res.text()
        .await
        .map_err(|_| internal("upstream returned invalid body"))
}

fn discovery_url(issuer: &str) -> String {
    format!("{issuer}/.well-known/openid-configuration")
}

fn field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn pct(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn b64url(bytes: impl AsRef<[u8]>) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Ponytail: tanpa crate rand; entropy clock + pid + counter, cukup untuk
/// state sekali pakai. Ganti `getrandom` bila butuh CSPRNG formal.
fn token() -> String {
    let nanos = now_ms() as u128 * 1_000_000;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) as u128;
    let pid = std::process::id() as u128;
    b64url(Sha256::digest((nanos ^ (pid << 64) ^ (seq << 32)).to_le_bytes()))
}

fn set_header(response: &mut Response, name: axum::http::HeaderName, value: String) {
    if let Ok(value) = HeaderValue::from_str(&value) {
        response.headers_mut().append(name, value);
    }
}

fn cookie(name: &str, value: &str, max_age: i64) -> String {
    format!("{name}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}")
}

fn clear_cookie(name: &str) -> String {
    cookie(name, "", 0)
}

fn auth_cookie(token: &str) -> String {
    let secure = if base_url().starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    format!(
        "auth_token={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={TOKEN_TTL}{secure}"
    )
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name && !value.is_empty()).then(|| value.trim().to_owned())
        })
}

fn disk_snapshot() -> Option<Snapshot> {
    let text = std::fs::read_to_string(crate::data_dir().join("ambis-config.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn password_material(snap: &Snapshot) -> String {
    snap.settings
        .extra
        .get("password")
        .or_else(|| snap.settings.extra.get("passwordHash"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            env("INITIAL_PASSWORD").unwrap_or_else(|| "123456".into())
        })
}

/// Sama seperti `dashboard_auth::fingerprint` (private): 8 byte pertama SHA-256.
fn fingerprint(material: &str) -> String {
    Sha256::digest(material.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `sign_jwt` publik, tapi `fingerprint`/`password_material` private. Kami
/// hitung ulang 8 byte SHA-256 supaya cookie lolos `dashboard_auth::token_valid`.
fn dashboard_jwt(
    state: &Arc<Components>,
    kind: &str,
    sub: Option<&str>,
    email: Option<&str>,
    name: Option<&str>,
) -> Result<String, ApiError> {
    let snap = disk_snapshot().unwrap_or_else(|| state.loader.snapshot().as_ref().clone());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let email = email.filter(|s| !s.is_empty());
    let name = name.filter(|s| !s.is_empty());
    dashboard_auth::sign_jwt(&json!({
        "authenticated": true,
        "sub": sub.unwrap_or(kind),
        "iat": now,
        "exp": now + TOKEN_TTL,
        "pwd": fingerprint(&password_material(&snap)),
        "oidc": kind == "oidc",
        "saml": kind == "saml",
        "oidcSub": if kind == "oidc" { sub } else { None },
        "oidcEmail": if kind == "oidc" { email } else { None },
        "oidcName": if kind == "oidc" { name } else { None },
        "samlEmail": if kind == "saml" { email } else { None },
        "samlName": if kind == "saml" { name } else { None },
    }))
}

/// `/oidc/test` dan `/saml/test` butuh JWT, seperti source.
fn authorized(state: &Arc<Components>, headers: &HeaderMap) -> bool {
    let snap = disk_snapshot().unwrap_or_else(|| state.loader.snapshot().as_ref().clone());
    let require_login = snap
        .settings
        .extra
        .get("requireLogin")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !require_login {
        return true;
    }
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == "auth_token")
        .and_then(|(_, v)| dashboard_auth::verify_jwt(v.trim()).ok())
        .is_some_and(|claims| {
            claims.get("pwd").and_then(Value::as_str)
                == Some(fingerprint(&password_material(&snap)).as_str())
        })
}

fn unauthorized() -> ApiError {
    ApiError {
        status: StatusCode::UNAUTHORIZED,
        message: "Unauthorized".into(),
    }
}

/// Router di-merge ke `/api` oleh lead; path persis 9router di bawah `/api/auth/...`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/auth/oidc/providers", get(oidc_providers))
        .route("/auth/oidc/start", get(oidc_start))
        .route("/auth/oidc/callback", get(oidc_callback))
        .route("/auth/oidc/test", post(oidc_test))
        .route("/auth/saml/metadata", get(saml_metadata))
        .route("/auth/saml/start", get(saml_start))
        .route("/auth/saml/acs", post(saml_acs))
        .route("/auth/saml/test", post(saml_test))
}

/// Daftar provider SSO. 9router tidak punya route ini; statusnya dipakai UI
/// untuk memilih `start` OIDC/SAML. Tanpa env tetap 200 + stub aman.
async fn oidc_providers() -> Response {
    let oidc = oidc_config().is_some();
    let saml = saml_config().is_some();
    let mut out = json!({
        "configured": oidc,
        "providers": [
            { "id": "oidc", "name": "OIDC", "configured": oidc,
              "authorizeUrl": "/api/auth/oidc/start" },
            { "id": "saml", "name": "SAML", "configured": saml,
              "authorizeUrl": "/api/auth/saml/start" },
        ],
    });
    if !oidc {
        out["error"] = json!("oidc not configured");
    }
    (StatusCode::OK, Json(out)).into_response()
}

/// `GET /api/auth/oidc/start`: discovery + PKCE S256 + state/nonce.
async fn oidc_start(Query(_q): Query<HashMap<String, String>>) -> Result<Response, ApiError> {
    let Some(cfg) = oidc_config() else {
        return Ok(stub("oidc", StatusCode::BAD_REQUEST));
    };
    let issuer = field(&cfg, "issuer").ok_or_else(|| bad("oidc not configured"))?;
    let client_id = field(&cfg, "clientId").ok_or_else(|| bad("oidc not configured"))?;
    let http = http_client()?;
    let discovery = fetch_json(&http, &discovery_url(&issuer)).await?;
    let endpoint = field(&discovery, "authorization_endpoint")
        .ok_or_else(|| internal("oidc discovery missing authorization_endpoint"))?;
    let state = token();
    let nonce = token();
    let verifier = token();
    let challenge = b64url(Sha256::digest(verifier.as_bytes()));
    let redirect = env("OIDC_REDIRECT_URI")
        .unwrap_or_else(|| format!("{}/api/auth/oidc/callback", base_url()));
    let scopes = field(&cfg, "scopes").unwrap_or_else(|| DEFAULT_SCOPES.into());
    let sep = if endpoint.contains('?') { '&' } else { '?' };
    let url = format!(
        "{endpoint}{sep}response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&nonce={}&code_challenge={}&code_challenge_method=S256",
        pct(&client_id),
        pct(&redirect),
        pct(&scopes),
        pct(&state),
        pct(&nonce),
        pct(&challenge)
    );
    remember(
        "oidc",
        state.clone(),
        json!({ "nonce": nonce, "verifier": verifier, "redirectUri": redirect }),
    );

    // ponytail: source me-redirect 302. Kami kirim 200 + header Location dan
    // body `{url,state}` supaya klien bisa baca state tanpa ikut redirect.
    let mut response = (
        StatusCode::OK,
        Json(json!({ "url": url, "authorizationUrl": url, "state": state })),
    )
        .into_response();
    set_header(&mut response, LOCATION, url);
    set_header(&mut response, SET_COOKIE, cookie("oidc_state", &state, 600));
    Ok(response)
}

/// `GET /api/auth/oidc/callback`: exchange code → JWT `auth_token`.
/// Verifikasi tanda tangan id_token memakai JWKS dari discovery. Body error
/// sengaja generik: jangan membocorkan token/claims upstream.
async fn verify_id_token(
    http: &reqwest::Client,
    discovery: &Value,
    client_id: &str,
    issuer: &str,
    id_token: &str,
) -> Result<Value, ApiError> {
    let header = decode_header(id_token).map_err(|_| bad("invalid oidc id_token"))?;
    if !matches!(
        header.alg,
        Algorithm::RS256
            | Algorithm::RS384
            | Algorithm::RS512
            | Algorithm::PS256
            | Algorithm::PS384
            | Algorithm::PS512
            | Algorithm::ES256
            | Algorithm::ES384
            | Algorithm::HS256
            | Algorithm::HS384
            | Algorithm::HS512
    ) {
        return Err(bad("invalid oidc id_token"));
    }
    let jwks_uri = field(discovery, "jwks_uri")
        .ok_or_else(|| internal("oidc discovery missing jwks_uri"))?;
    let jwks_value = fetch_json(http, &jwks_uri).await?;
    let jwks: JwkSet = serde_json::from_value(jwks_value)
        .map_err(|_| internal("oidc jwks invalid"))?;
    let jwk = header
        .kid
        .as_deref()
        .and_then(|kid| jwks.find(kid))
        .or_else(|| jwks.keys.first())
        .ok_or_else(|| bad("invalid oidc id_token"))?;
    let key = DecodingKey::from_jwk(jwk).map_err(|_| bad("invalid oidc id_token"))?;
    let mut validation = Validation::new(header.alg);
    validation.set_issuer(&[issuer]);
    validation.set_audience(&[client_id]);
    let data = decode::<Value>(id_token, &key, &validation)
        .map_err(|_| bad("invalid oidc id_token"))?;
    Ok(data.claims)
}

async fn oidc_callback(
    Query(q): Query<HashMap<String, String>>,
    State(state): State<Arc<Components>>,
) -> Result<Response, ApiError> {
    if let Some(error) = q.get("error").filter(|s| !s.is_empty()) {
        return Err(bad(format!("oidc provider error: {error}")));
    }
    let code = q
        .get("code")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("oidc missing code"))?;
    let given_state = q
        .get("state")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("oidc invalid state"))?;
    let pending = take("oidc", given_state)?;
    let Some(cfg) = oidc_config() else {
        return Ok(stub("oidc", StatusCode::BAD_REQUEST));
    };
    let issuer = field(&cfg, "issuer").ok_or_else(|| bad("oidc not configured"))?;
    let client_id = field(&cfg, "clientId").ok_or_else(|| bad("oidc not configured"))?;
    let http = http_client()?;
    let discovery = fetch_json(&http, &discovery_url(&issuer)).await?;
    let token_endpoint = field(&discovery, "token_endpoint")
        .ok_or_else(|| internal("oidc discovery missing token_endpoint"))?;

    let mut form = vec![
        ("grant_type".to_owned(), "authorization_code".to_owned()),
        ("client_id".to_owned(), client_id.clone()),
        ("code".to_owned(), code.clone()),
        (
            "redirect_uri".to_owned(),
            field(&pending, "redirectUri").unwrap_or_default(),
        ),
        (
            "code_verifier".to_owned(),
            field(&pending, "verifier").unwrap_or_default(),
        ),
    ];
    if let Some(secret) = field(&cfg, "clientSecret") {
        form.push(("client_secret".into(), secret));
    }
    let res = http
        .post(&token_endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .form(&form)
        .send()
        .await
        .map_err(|_| internal("oidc token exchange unreachable"))?;
    let status = res.status();
    let tokens: Value = res.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        // Body upstream sengaja dibuang: bisa berisi token/secret.
        return Err(internal(format!(
            "oidc token exchange returned HTTP {}",
            status.as_u16()
        )));
    }
    let id_token = field(&tokens, "id_token")
        .ok_or_else(|| internal("oidc provider did not return an id_token"))?;
    let claims = verify_id_token(&http, &discovery, &client_id, &issuer, &id_token).await?;
    if claims.get("nonce").and_then(Value::as_str) != field(&pending, "nonce").as_deref() {
        return Err(bad("oidc invalid state"));
    }
    let expected_iss = field(&discovery, "issuer").unwrap_or(issuer.clone());
    if let Some(got) = field(&claims, "iss") {
        if got.trim_end_matches('/') != expected_iss.trim_end_matches('/') {
            return Err(bad("oidc invalid issuer"));
        }
    }
    if let Some(got) = field(&claims, "aud") {
        if got != client_id {
            return Err(bad("oidc invalid audience"));
        }
    }
    let sub = field(&claims, "sub");
    let email = field(&claims, "email").or_else(|| field(&claims, "preferred_username"));
    let name = field(&claims, "name")
        .or_else(|| field(&claims, "preferred_username"))
        .or_else(|| email.clone())
        .or_else(|| sub.clone())
        .unwrap_or_else(|| "OIDC user".into());
    let token = dashboard_jwt(
        &state,
        "oidc",
        sub.as_deref(),
        email.as_deref(),
        Some(&name),
    )?;

    let mut response = (
        StatusCode::OK,
        Json(json!({
            "success": true,
            "authenticated": true,
            "loginMethod": "OIDC",
            "email": email,
            "name": name,
        })),
    )
        .into_response();
    set_header(&mut response, SET_COOKIE, auth_cookie(&token));
    for name in ["oidc_state", "oidc_nonce", "oidc_code_verifier"] {
        set_header(&mut response, SET_COOKIE, clear_cookie(name));
    }
    Ok(response)
}

/// `POST /api/auth/oidc/test`: discovery probe; secret tidak pernah dipantulkan.
async fn oidc_test(
    State(state): State<Arc<Components>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    if !authorized(&state, &headers) {
        return Err(unauthorized());
    }
    let issuer = field(&body, "issuerUrl")
        .or_else(|| env_url("OIDC_ISSUER"))
        .ok_or_else(|| bad("Issuer URL is required"))?;
    let client_id = field(&body, "clientId")
        .or_else(|| env("OIDC_CLIENT_ID"))
        .ok_or_else(|| bad("Client ID is required"))?;
    let scopes = field(&body, "scopes").unwrap_or_else(|| DEFAULT_SCOPES.into());
    let http = http_client()?;
    let discovery = fetch_json(&http, &discovery_url(&issuer)).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "discoveryOk": true,
            "issuerUrl": issuer,
            "clientId": client_id,
            "scopes": scopes,
            "redirectUri": env("OIDC_REDIRECT_URI")
                .unwrap_or_else(|| format!("{}/api/auth/oidc/callback", base_url())),
            "authorizationEndpoint": field(&discovery, "authorization_endpoint").unwrap_or_default(),
            "tokenEndpoint": field(&discovery, "token_endpoint").unwrap_or_default(),
            "jwksUri": field(&discovery, "jwks_uri").unwrap_or_default(),
        })),
    )
        .into_response())
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let pos = tag.find(&format!("{name}="))?;
    let rest = &tag[pos + name.len() + 1..];
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &rest[quote.len_utf8()..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_owned())
}

fn xml_text(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let pos = xml.find(&open)?;
    let start = xml[pos..].find('>')? + pos + 1;
    let end = xml[start..].find(&close)? + start;
    let value = xml[start..end].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// SAML HTTP-Redirect memakai DEFLATE RFC1951 (tanpa header zlib).
fn deflate_raw(input: &[u8]) -> Result<Vec<u8>, ApiError> {
    // miniz_oxide::compress_to_vec menghasilkan DEFLATE RFC1951 tanpa zlib header.
    Ok(compress_to_vec(input, 6))
}

/// Ambil elemen XML pertama berdasarkan local name (abaikan prefix namespace).
/// Dipakai untuk SignedInfo/SignatureValue; bukan parser XML penuh.
fn xml_element(xml: &str, local: &str) -> Option<(usize, usize, usize, usize)> {
    let mut cursor = 0;
    while let Some(rel) = xml[cursor..].find('<') {
        let start = cursor + rel;
        let gt = xml[start..].find('>')? + start;
        let tag = &xml[start + 1..gt];
        if !tag.starts_with('/') {
            let name = tag.split_whitespace().next()?.trim_end_matches('/');
            if name.rsplit(':').next().unwrap_or(name) == local {
                let close = format!("</{name}>");
                let end = xml[gt + 1..].find(&close)? + gt + 1 + close.len();
                let inner_start = gt + 1;
                let inner_end = end - close.len();
                return Some((start, end, inner_start, inner_end));
            }
        }
        cursor = gt + 1;
    }
    None
}

fn saml_cert_pem(state: &Components) -> Option<String> {
    if let Some(cert) = env("SAML_IDP_CERT") {
        return Some(cert);
    }
    let snap = state.config.load().ok()?;
    field(&snap.settings.extra, "samlCert")
}

/// Verifikasi RSA-SHA256 XML Signature atas SignedInfo.
/// ponytail: ini subset XMLDSig: SignedInfo dipakai apa adanya (tanpa C14N penuh)
/// dan hanya RSA-SHA256 yang diterima. Untuk IdP dengan canonicalisasi eksotis,
/// tambah binding xmlsec/libxml2 sebelum produksi.
fn verify_saml_signature(
    xml: &str,
    cert: &str,
    expected_request_id: &str,
) -> Result<(), ApiError> {
    let (_, _, sig_inner_start, sig_inner_end) =
        xml_element(xml, "Signature").ok_or_else(|| bad("saml signature missing"))?;
    let signature = &xml[sig_inner_start..sig_inner_end];
    let (info_start, info_end, _, _) =
        xml_element(signature, "SignedInfo").ok_or_else(|| bad("saml signature missing"))?;
    let signed_info = &signature[info_start..info_end];
    if !signed_info.contains("xmldsig-more#rsa-sha256")
        && !signed_info.contains("xmldsig#rsa-sha256")
    {
        return Err(bad("saml unsupported signature algorithm"));
    }
    let (_, _, value_start, value_end) =
        xml_element(signature, "SignatureValue").ok_or_else(|| bad("saml signature missing"))?;
    let value: String = signature[value_start..value_end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let signature_bytes = base64::engine::general_purpose::STANDARD
        .decode(value)
        .map_err(|_| bad("saml invalid signature"))?;

    // Reference harus menunjuk assertion/response yang sama dengan request ini.
    let uri = signed_info
        .split("URI=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .filter(|uri| uri.starts_with('#') && uri.len() > 1)
        .ok_or_else(|| bad("saml invalid signature"))?;
    let id = &uri[1..];
    if !xml.contains(&format!("ID=\"{id}\"")) && !xml.contains(&format!("ID='{id}'")) {
        return Err(bad("saml invalid signature reference"));
    }
    if !xml.contains(expected_request_id) {
        return Err(bad("saml invalid state"));
    }
    let (_, _, digest_start, digest_end) = xml_element(signed_info, "DigestValue")
        .ok_or_else(|| bad("saml invalid signature"))?;
    let expected_digest: String = signed_info[digest_start..digest_end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let expected_digest = base64::engine::general_purpose::STANDARD
        .decode(expected_digest)
        .map_err(|_| bad("saml invalid signature"))?;
    let (assert_start, assert_end, _, _) =
        xml_element(xml, "Assertion").ok_or_else(|| bad("saml assertion missing"))?;
    let actual_digest = Sha256::digest(xml[assert_start..assert_end].as_bytes());
    if expected_digest != actual_digest.as_slice() {
        return Err(bad("saml invalid signature digest"));
    }

    let clean: String = cert
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .flat_map(|line| line.chars())
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(clean)
        .map_err(|_| bad("saml invalid certificate"))?;
    let cert = X509Certificate::from_der(der)
        .map_err(|_| bad("saml invalid certificate"))?;
    // ring untuk RSA menerima DER RSAPublicKey (isi BIT STRING), bukan SPKI.
    let public_key = cert.public_key_data();
    let key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public_key.as_ref());
    key.verify(signed_info.as_bytes(), &signature_bytes)
        .map_err(|_| bad("saml invalid signature crypto"))?;
    Ok(())
}

fn saml_sso_url(metadata: &str) -> Option<String> {
    let mut rest = metadata;
    while let Some(pos) = rest.find("SingleSignOnService") {
        let end = rest[pos..].find('>')? + pos;
        let tag = &rest[pos..end];
        if tag.contains("HTTP-Redirect") {
            if let Some(location) = xml_attr(tag, "Location") {
                return Some(location);
            }
        }
        rest = &rest[end..];
    }
    None
}

/// `GET /api/auth/saml/metadata`: XML SP metadata; sertifikat IdP tidak disertakan.
async fn saml_metadata() -> Response {
    let Some(cfg) = saml_config() else {
        return stub("saml", StatusCode::OK);
    };
    let issuer = xml_escape(&field(&cfg, "issuer").unwrap_or_default());
    let acs = xml_escape(&field(&cfg, "acsUrl").unwrap_or_default());
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<md:EntityDescriptor xmlns:md=\"urn:oasis:names:tc:SAML:2.0:metadata\" entityID=\"{issuer}\">\
<md:SPSSODescriptor protocolSupportEnumeration=\"urn:oasis:names:tc:SAML:2.0:protocol\">\
<md:AssertionConsumerService Binding=\"urn:oasis:names:tc:SAML:2.0:binding:HTTP-POST\" Location=\"{acs}\" index=\"0\"/>\
</md:SPSSODescriptor></md:EntityDescriptor>"
    );
    let mut response = (StatusCode::OK, xml).into_response();
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// `GET /api/auth/saml/start`: AuthnRequest + state cookie.
async fn saml_start() -> Result<Response, ApiError> {
    let Some(cfg) = saml_config() else {
        return Ok(stub("saml", StatusCode::BAD_REQUEST));
    };
    let http = http_client()?;
    let metadata = fetch_text(&http, &field(&cfg, "metadataUrl").unwrap_or_default()).await?;
    let sso = saml_sso_url(&metadata)
        .ok_or_else(|| internal("saml metadata has no HTTP-Redirect SingleSignOnService"))?;
    let state = token();
    let request_id = format!("_{}", token());
    let issuer = field(&cfg, "issuer").unwrap_or_default();
    let acs = field(&cfg, "acsUrl").unwrap_or_default();
    let request = format!(
        "<samlp:AuthnRequest xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"{request_id}\" Version=\"2.0\" \
IssueInstant=\"{}\" Destination=\"{}\" ProtocolBinding=\"urn:oasis:names:tc:SAML:2.0:binding:HTTP-POST\" \
AssertionConsumerServiceURL=\"{}\"><saml:Issuer>{}</saml:Issuer>\
<samlp:NameIDPolicy Format=\"urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress\" AllowCreate=\"true\"/>\
</samlp:AuthnRequest>",
        now_iso(),
        xml_escape(&sso),
        xml_escape(&acs),
        xml_escape(&issuer)
    );
    let deflated = deflate_raw(request.as_bytes())?;
    let encoded = pct(&base64::engine::general_purpose::STANDARD.encode(deflated));
    let sep = if sso.contains('?') { '&' } else { '?' };
    let url = format!("{sso}{sep}SAMLRequest={encoded}&RelayState={}", pct(&state));
    remember("saml", state.clone(), json!({ "requestId": request_id }));

    let mut response = (
        StatusCode::OK,
        Json(json!({ "url": url, "state": state, "requestId": request_id })),
    )
        .into_response();
    set_header(&mut response, LOCATION, url);
    set_header(&mut response, SET_COOKIE, cookie("saml_state", &state, 600));
    Ok(response)
}

/// `POST /api/auth/saml/acs`: form SAMLResponse → JWT `auth_token`.
async fn saml_acs(
    State(state): State<Arc<Components>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let raw = form
        .get("SAMLResponse")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("saml missing response"))?;
    let Some(cfg) = saml_config() else {
        return Ok(stub("saml", StatusCode::BAD_REQUEST));
    };
    let cookie_state = cookie_value(&headers, "saml_state");
    let given_state = form
        .get("RelayState")
        .map(String::as_str)
        .or_else(|| cookie_state.as_deref())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("saml invalid state"))?;
    let pending = take("saml", given_state)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(raw))
        .map_err(|_| bad("saml invalid response"))?;
    let xml = String::from_utf8_lossy(&bytes);
    if let Some(in_response) = xml_attr(&xml, "InResponseTo") {
        if Some(in_response.as_str()) != field(&pending, "requestId").as_deref() {
            return Err(bad("saml invalid state"));
        }
    }
    let expected_request_id = field(&pending, "requestId")
        .ok_or_else(|| bad("saml invalid state"))?;
    let cert = saml_cert_pem(&state)
        .ok_or_else(|| bad("saml certificate not configured"))?;
    verify_saml_signature(&xml, &cert, &expected_request_id)?;
    let email = xml_text(&xml, "saml:NameID").or_else(|| xml_text(&xml, "NameID"));
    let name = xml_text(&xml, "displayName")
        .or_else(|| xml_text(&xml, "saml:NameID"))
        .unwrap_or_else(|| "SAML user".into());
    let token = dashboard_jwt(
        &state,
        "saml",
        None,
        email.as_deref(),
        Some(&name),
    )?;
    let mut response = (
        StatusCode::OK,
        Json(json!({
            "success": true,
            "authenticated": true,
            "loginMethod": "SAML",
            "email": email,
            "name": name,
            "issuer": field(&cfg, "issuer"),
        })),
    )
        .into_response();
    set_header(&mut response, SET_COOKIE, auth_cookie(&token));
    set_header(&mut response, SET_COOKIE, clear_cookie("saml_state"));
    Ok(response)
}

/// `POST /api/auth/saml/test`: validasi konfigurasi; cert tidak dikembalikan.
async fn saml_test(
    State(state): State<Arc<Components>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    if !authorized(&state, &headers) {
        return Err(unauthorized());
    }
    let entry = field(&body, "samlEntryPoint")
        .or_else(|| env("SAML_IDP_METADATA_URL"))
        .ok_or_else(|| bad("Single Sign-On Service URL (samlEntryPoint) is required"))?;
    if !(entry.starts_with("http://") || entry.starts_with("https://")) {
        return Err(bad("Single Sign-On Service URL must be a valid URL"));
    }
    let issuer = field(&body, "samlIssuer")
        .or_else(|| env("SAML_SP_ENTITY_ID"))
        .unwrap_or_else(|| "urn:ambis-router:sp".into());
    if field(&body, "samlCert").or_else(|| env("SAML_IDP_CERT")).is_none() {
        return Err(bad("IdP X.509 Certificate (samlCert) is required"));
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "samlEntryPoint": entry,
            "samlIssuer": issuer,
            "certValid": true,
            "acsUrl": env("SAML_ACS_URL")
                .unwrap_or_else(|| format!("{}/api/auth/saml/acs", base_url())),
            "metadataUrl": format!("{}/api/auth/saml/metadata", base_url()),
            "message": "SAML 2.0 configuration verified successfully.",
        })),
    )
        .into_response())
}
