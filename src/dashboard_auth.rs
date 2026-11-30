//! Auth dashboard gaya 9router: password + JWT (HS256) dalam cookie `auth_token`.
//! Modul ini opsional: `admin_auth::require_admin` (Basic) tetap boleh jalan duluan.

use axum::{
    body::Body,
    extract::{OriginalUri, State},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, SET_COOKIE},
        HeaderMap, Request, StatusCode,
    },
    middleware::Next,
    response::Response,
    Json,
};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;

use crate::{ApiError, Components, Snapshot};

const TOKEN_COOKIE: &str = "auth_token";
const TOKEN_TTL: i64 = 86_400;
const DEFAULT_PASSWORD: &str = "123456";
const BCRYPT_COST: u32 = 10;

type HmacSha256 = Hmac<Sha256>;

/// Secret JWT: env `JWT_SECRET`, lalu file `<data_dir()>/jwt-secret`, lalu buat baru.
pub fn jwt_secret() -> Vec<u8> {
    if let Ok(value) = std::env::var("JWT_SECRET") {
        if !value.is_empty() {
            return value.into_bytes();
        }
    }

    let path = crate::data_dir().join("jwt-secret");
    if let Ok(bytes) = std::fs::read(&path) {
        // File urandom berisi byte biner; jangan trim. Format teks (env-style) boleh trim.
        if bytes.len() == 32 {
            return bytes;
        }
        let start = bytes
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .unwrap_or(bytes.len());
        let end = bytes
            .iter()
            .rposition(|b| !b.is_ascii_whitespace())
            .map_or(start, |i| i + 1);
        if end > start {
            return bytes[start..end].to_vec();
        }
    }

    let secret = generate_secret();
    persist_secret(&path, &secret);
    secret
}

fn generate_secret() -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
            let mut bytes = [0u8; 32];
            if file.read_exact(&mut bytes).is_ok() {
                return bytes.to_vec();
            }
        }
    }
    // ponytail: std tidak punya CSPRNG di Windows; fallback time+PID+counter via SHA-256.
    // Tidak kriptografis kuat. Ganti ke `getrandom` / BCryptGenRandom bila perlu entropy asli.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(nanos.to_be_bytes());
    hasher.update(std::process::id().to_be_bytes());
    hasher.update(n.to_be_bytes());
    hasher.update((&COUNTER as *const _ as usize).to_be_bytes());
    hasher.finalize().to_vec()
}

fn persist_secret(path: &Path, secret: &[u8]) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(parent);
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
        {
            let _ = file.write_all(secret);
        }
    }
    #[cfg(not(unix))]
    let _ = std::fs::write(path, secret);
}

/// Tanda tangan HS256: base64url(header).base64url(claims).base64url(HMAC-SHA256).
pub fn sign_jwt(claims: &Value) -> Result<String, ApiError> {
    sign_jwt_with_secret(claims, &jwt_secret())
}

fn sign_jwt_with_secret(claims: &Value, secret: &[u8]) -> Result<String, ApiError> {
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let to_bytes = |value: &Value| {
        serde_json::to_vec(value).map_err(|e| ApiError::internal(format!("jwt claims: {e}")))
    };
    let header = engine.encode(to_bytes(&json!({ "alg": "HS256", "typ": "JWT" }))?);
    let payload = engine.encode(to_bytes(claims)?);
    let input = format!("{header}.{payload}");
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| ApiError::internal(format!("jwt secret: {e}")))?;
    mac.update(input.as_bytes());
    let signature = engine.encode(mac.finalize().into_bytes());
    Ok(format!("{input}.{signature}"))
}

/// Verifikasi signature, `authenticated: true`, dan `exp` (detik Unix).
pub fn verify_jwt(token: &str) -> Result<Value, ApiError> {
    verify_jwt_with_secret(token, &jwt_secret())
}

fn verify_jwt_with_secret(token: &str, secret: &[u8]) -> Result<Value, ApiError> {
    let invalid = || ApiError::bad("invalid token");
    let mut parts = token.split('.');
    let (header, payload, signature) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(h), Some(p), Some(s), None) => (h, p, s),
        _ => return Err(invalid()),
    };
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let signature = engine.decode(signature).map_err(|_| invalid())?;

    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| ApiError::internal(format!("jwt secret: {e}")))?;
    mac.update(format!("{header}.{payload}").as_bytes());
    mac.verify_slice(&signature).map_err(|_| invalid())?;

    let bytes = engine.decode(payload).map_err(|_| invalid())?;
    let claims: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if claims.get("authenticated").and_then(Value::as_bool) != Some(true) {
        return Err(invalid());
    }
    let exp = claims
        .get("exp")
        .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
        .ok_or_else(invalid)?;
    if unix_secs() >= exp {
        return Err(ApiError::bad("token expired"));
    }
    Ok(claims)
}

fn unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Sidik jari password material. Berubah saat reset password → token lama mati.
fn fingerprint(material: &str) -> String {
    Sha256::digest(material.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn stored_password(snap: &Snapshot) -> Option<&str> {
    snap.settings
        .extra
        .get("password")
        .or_else(|| snap.settings.extra.get("passwordHash"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn default_password() -> String {
    std::env::var("INITIAL_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_PASSWORD.into())
}

fn password_material(snap: &Snapshot) -> String {
    stored_password(snap)
        .map(str::to_owned)
        .unwrap_or_else(default_password)
}

fn password_matches(password: &str, material: &str) -> bool {
    if material.starts_with("$2") {
        bcrypt::verify(password, material).unwrap_or(false)
    } else {
        // ponytail: perbandingan literal untuk password awal; ganti ke verify bcrypt
        // saat password default diubah jadi hash saat first-run.
        password == material
    }
}

fn require_login(snap: &Snapshot) -> bool {
    snap.settings
        .extra
        .get("requireLogin")
        .or_else(|| snap.settings.extra.get("require_login"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn has_password(snap: &Snapshot) -> bool {
    stored_password(snap).is_some()
}

/// Middleware baca config dari disk (tanpa `State`) supaya bisa dipasang apa adanya.
fn disk_snapshot() -> Option<Snapshot> {
    let text = std::fs::read_to_string(crate::data_dir().join("ambis-config.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn is_public(path: &str) -> bool {
    if path == "/api/auth" || path.starts_with("/api/auth/") || path.starts_with("/v1/") {
        return true;
    }
    if !path.starts_with("/api/") {
        return true;
    }
    matches!(
        path,
        "/api/health"
            | "/api/init"
            | "/api/tags"
            | "/api/version"
            | "/api/settings/require-login"
    )
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == TOKEN_COOKIE).then(|| value.trim().to_owned())
        })
}

fn token_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(token) = cookie_token(headers) {
        return Some(token);
    }
    if let Some(bearer) = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(bearer.to_owned());
    }
    headers
        .get("x-9r-cli-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .map(|v| v.strip_prefix("Bearer ").unwrap_or(v))
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn token_valid(token: &str, snap: &Snapshot) -> bool {
    let expected = fingerprint(&password_material(snap));
    verify_jwt(token).is_ok_and(|claims| {
        claims.get("authenticated").and_then(Value::as_bool) == Some(true)
            && claims.get("pwd").and_then(Value::as_str) == Some(expected.as_str())
    })
}

fn json_response(status: StatusCode, value: Value, cookie: Option<String>) -> Response {
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header(SET_COOKIE, cookie);
    }
    builder
        .body(Body::from(value.to_string()))
        .expect("valid response builder")
}

fn unauthorized() -> Response {
    json_response(
        StatusCode::UNAUTHORIZED,
        json!({ "error": "unauthorized" }),
        None,
    )
}

/// Middleware opsional. Tidak mengirim challenge Basic — `admin_auth` masih berdiri sendiri.
pub async fn require_dashboard_auth(req: Request<Body>, next: Next) -> Response {
    // Middleware dipasang di router yang di-nest di `/api`: Uri sudah kebuang prefix.
    let path = req
        .extensions()
        .get::<OriginalUri>()
        .map(|uri| uri.path().to_owned())
        .unwrap_or_else(|| req.uri().path().to_owned());
    if is_public(&path) {
        return next.run(req).await;
    }
    let Some(snap) = disk_snapshot() else {
        return next.run(req).await;
    };
    if !require_login(&snap) {
        return next.run(req).await;
    }
    let Some(token) = token_from_headers(req.headers()) else {
        return unauthorized();
    };
    if token_valid(&token, &snap) {
        next.run(req).await
    } else {
        unauthorized()
    }
}

/// `GET /api/auth/status`
pub async fn status(State(state): State<Arc<Components>>, headers: HeaderMap) -> Response {
    let snap = state.loader.snapshot();
    let authenticated = token_from_headers(&headers)
        .is_some_and(|token| token_valid(&token, &snap));
    json_response(
        StatusCode::OK,
        json!({
            "authenticated": authenticated,
            "requireLogin": require_login(&snap),
            "hasPassword": has_password(&snap),
            "authMode": "password",
            // ponytail: OIDC/SAML masuk backlog, sengaja tidak diimplementasi.
            "oidcConfigured": false,
        }),
        None,
    )
}

/// `POST /api/auth/login` body `{ "password": "..." }`
pub async fn login(State(state): State<Arc<Components>>, Json(body): Json<Value>) -> Response {
    let snap = state.loader.snapshot();
    let material = password_material(&snap);
    let supplied = body.get("password").and_then(Value::as_str);
    if !supplied.is_some_and(|password| password_matches(password, &material)) {
        return json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Invalid password" }),
            None,
        );
    }

    let now = unix_secs();
    let claims = json!({
        "authenticated": true,
        "sub": "dashboard",
        "iat": now,
        "exp": now + TOKEN_TTL,
        "pwd": fingerprint(&material),
    });
    match sign_jwt(&claims) {
        Ok(token) => json_response(
            StatusCode::OK,
            json!({ "success": true }),
            Some(format!(
                "{TOKEN_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={TOKEN_TTL}"
            )),
        ),
        Err(err) => json_response(err.status, json!({ "error": err.message }), None),
    }
}

/// `POST /api/auth/logout`
pub async fn logout() -> Response {
    json_response(
        StatusCode::OK,
        json!({ "success": true }),
        Some(clear_cookie()),
    )
}

fn clear_cookie() -> String {
    format!("{TOKEN_COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")
}

/// `POST /api/auth/reset-password` body `{ currentPassword, newPassword }`
pub async fn reset_password(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let snap = state.loader.snapshot();
    let material = password_material(&snap);
    let current = body
        .get("currentPassword")
        .or_else(|| body.get("current_password"))
        .and_then(Value::as_str);
    if !current.is_some_and(|password| password_matches(password, &material)) {
        return json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Invalid password" }),
            None,
        );
    }
    let new_password = body
        .get("newPassword")
        .or_else(|| body.get("new_password"))
        .and_then(Value::as_str)
        .filter(|password| !password.is_empty());
    let Some(new_password) = new_password else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "newPassword required" }),
            None,
        );
    };
    let hash = match bcrypt::hash(new_password, BCRYPT_COST) {
        Ok(hash) => hash,
        Err(err) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": err.to_string() }),
                None,
            )
        }
    };

    let mut next = (*snap).clone();
    let mut settings = next.settings.clone();
    let mut value = settings.to_value();
    value["password"] = json!(hash);
    settings.apply(&value);
    next.settings = settings;

    if let Err(err) = state.config.save(&next) {
        return json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": err.to_string() }),
            None,
        );
    }
    state.loader.invalidate();
    json_response(
        StatusCode::OK,
        json!({ "success": true }),
        Some(clear_cookie()),
    )
}
