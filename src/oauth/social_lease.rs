//! Kiro social (Google/GitHub) + MiniMax Code auth-lease flows dari 9router.
//! Path mengikuti route 9router persis, relatif terhadap `/api/oauth`.
//! Semua koneksi lewat `common::{connection, upsert, safe}`; secret tidak pernah
//! dikembalikan ke klien. Base URL network hanya dari env override — klien tidak
//! bisa menyuntik URL.

use crate::oauth::common::{
    bad, connection, decode_jwt_claims, ok, opt_str, psd_mut, req_str, safe, upsert,
};
use crate::{ApiError, Components, Connection};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Component as PathComponent, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(5);
const KIRO_REDIRECT: &str = "kiro://kiro.kiroAgent/authenticate-success";

type Params = HashMap<String, String>;
static NONCE: AtomicU64 = AtomicU64::new(0);

/// Router di-merge lead di `/api/oauth`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/kiro/social-authorize", get(kiro_social_authorize))
        .route("/kiro/social-exchange", post(kiro_social_exchange))
        .route("/minimax-code/lease-connect", post(mcode_lease_connect))
        .route("/minimax-code/lease-status", get(mcode_lease_status))
        .route("/minimax-code-global/lease-connect", post(mcode_global_lease_connect))
        .route("/minimax-code-global/lease-status", get(mcode_global_lease_status))
}

// ---------------------------------------------------------------- helpers

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn b64url(bytes: impl AsRef<[u8]>) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Ponytail: tanpa crate rand; entropy clock + pid + counter cukup untuk state/PKCE sekali pakai.
fn token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = NONCE.fetch_add(1, Ordering::Relaxed) as u128;
    let pid = std::process::id() as u128;
    b64url(Sha256::digest((nanos ^ (pid << 64) ^ (seq << 32)).to_le_bytes()))
}

fn challenge(verifier: &str) -> String {
    b64url(Sha256::digest(verifier.as_bytes()))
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

fn qp(q: &Params, key: &str) -> Option<String> {
    q.get(key).cloned().filter(|s| !s.is_empty())
}

fn network_base(env: &str) -> Option<String> {
    std::env::var(env)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
}

/// Ponytail: env base URL belum diset → stub offline; jangan fetch URL arbitrer klien.
fn offline() -> Response {
    ok(json!({ "success": false, "error": "offline mode" }))
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default()
}

async fn read_json(res: reqwest::Response) -> Result<Value, ApiError> {
    let status = res.status();
    if !status.is_success() {
        // Body sengaja dibuang: bisa berisi code/token.
        return Err(ApiError::internal(format!("upstream returned {status}")));
    }
    res.json::<Value>()
        .await
        .map_err(|_| ApiError::internal("invalid upstream JSON"))
}

async fn post_json(url: String, body: Value) -> Result<Value, ApiError> {
    let res = client()
        .post(url)
        .header("Accept", "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|_| ApiError::internal("upstream unreachable"))?;
    read_json(res).await
}

fn first_str(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| opt_str(value, key))
}

fn first_req(value: &Value, keys: &[&str]) -> Result<String, ApiError> {
    first_str(value, keys).ok_or_else(|| bad(format!("{} is required", keys[0])))
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Ponytail: tanpa chrono; samakan format `common::now_iso` untuk waktu depan.
fn iso_after(delta: u64) -> String {
    let secs = now_secs().saturating_add(delta);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn saved(state: &Arc<Components>, conn: Connection) -> Response {
    let out = safe(&conn);
    match upsert(state, conn) {
        Ok(()) => ok(json!({ "success": true, "connection": out })),
        Err(e) => e.into_response(),
    }
}

// ---------------------------------------------------------------- paths (HOME only)

fn home_dir() -> Option<PathBuf> {
    let raw = std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })?;
    normalize_abs(raw.trim()).or_else(|| Some(PathBuf::from(raw.trim())))
}

/// Resolve `.`/`..` secara leksikal tanpa menyentuh filesystem.
fn normalize_abs(raw: &str) -> Option<PathBuf> {
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            PathComponent::CurDir => {}
            PathComponent::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

fn norm_key(path: &Path) -> String {
    let text = path
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn under_home(path: &Path, home: &Path) -> bool {
    let key = norm_key(path);
    let base = norm_key(home);
    key == base || key.starts_with(&format!("{base}/"))
}

/// Terima override dari body/query; default `~/.minimax`. Tolak path di luar HOME.
fn resolve_dir(raw: Option<String>) -> Result<(String, PathBuf), ApiError> {
    let home = home_dir().ok_or_else(|| bad("HOME is not configured"))?;
    let path = match raw {
        Some(value) if !value.trim().is_empty() => normalize_abs(value.trim())
            .ok_or_else(|| bad("dataDir must be an absolute path inside HOME"))?,
        _ => home.join(".minimax"),
    };
    if !under_home(&path, &home) {
        return Err(bad("dataDir must be inside HOME"));
    }
    Ok((norm_key(&path), path))
}

/// ID lease deterministik dari path — pemanggilan ulang tidak bikin koneksi ganda.
fn lease_id(provider: &str, key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    let hash: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{provider}-lease-{hash}")
}

fn lease_dir_key(conn: &Connection) -> Option<String> {
    let raw = conn
        .object("providerSpecificData")?
        .get("mcodeDataDir")?
        .as_str()?;
    normalize_abs(raw).map(|path| norm_key(&path))
}

// ---------------------------------------------------------------- kiro social

async fn kiro_social_authorize(Query(q): Query<Params>) -> Result<Response, ApiError> {
    let provider = qp(&q, "provider")
        .ok_or_else(|| bad("Invalid provider. Use 'google' or 'github'"))?;
    if !matches!(provider.as_str(), "google" | "github") {
        return Err(bad("Invalid provider. Use 'google' or 'github'"));
    }
    let Some(base) = network_base("OAUTH_KIRO_SOCIAL_BASE_URL") else {
        // ponytail: tanpa env base URL → stub aman, network tidak dipanggil.
        return Ok(offline());
    };

    let verifier = token();
    let code_challenge = challenge(&verifier);
    let state = token();
    let idp = if provider == "google" { "Google" } else { "Github" };
    let url = format!(
        "{base}/login?idp={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}&prompt=select_account",
        pct(idp),
        pct(KIRO_REDIRECT),
        pct(&code_challenge),
        pct(&state),
    );
    Ok(ok(json!({
        "authUrl": url,
        "state": state,
        "codeVerifier": verifier,
        "codeChallenge": code_challenge,
        "provider": provider,
    })))
}

async fn kiro_social_exchange(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let code = req_str(&body, "code")?;
    let code_verifier = req_str(&body, "codeVerifier")?;
    let provider = req_str(&body, "provider")?;
    if !matches!(provider.as_str(), "google" | "github") {
        return Err(bad("Invalid provider"));
    }
    let Some(base) = network_base("OAUTH_KIRO_SOCIAL_BASE_URL") else {
        // ponytail: tanpa env base URL → stub aman, network tidak dipanggil.
        return Ok(offline());
    };

    let tokens = post_json(
        format!("{base}/oauth/token"),
        json!({
            "code": code,
            "code_verifier": code_verifier,
            "redirect_uri": KIRO_REDIRECT,
        }),
    )
    .await?;
    let access = first_req(&tokens, &["accessToken", "access_token"])?;
    let refresh = first_str(&tokens, &["refreshToken", "refresh_token"]);
    let profile_arn = first_str(&tokens, &["profileArn", "profile_arn"]);
    let expires_in = tokens
        .get("expiresIn")
        .and_then(Value::as_u64)
        .or_else(|| tokens.get("expires_in").and_then(Value::as_u64))
        .unwrap_or(3600);
    let email = decode_jwt_claims(&access)
        .and_then(|claims| first_str(&claims, &["email", "preferred_username", "sub"]));

    let mut data = json!({
        "accessToken": access,
        "refreshToken": refresh,
        "expiresIn": expires_in,
        "expiresAt": iso_after(expires_in),
        "email": email,
        "testStatus": "active",
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!(provider));
        psd.insert("provider".into(), json!(capitalize(&provider)));
        psd.insert("profileArn".into(), json!(profile_arn));
    }
    let conn = connection("kiro", "oauth", data, None, email.clone());
    Ok(saved(&state, conn))
}

// ---------------------------------------------------------------- minimax lease

async fn mcode_lease_connect(
    state: State<Arc<Components>>,
    q: Query<Params>,
    body: Json<Value>,
) -> Result<Response, ApiError> {
    lease_connect_impl("minimax-code", state, q, body).await
}

async fn mcode_global_lease_connect(
    state: State<Arc<Components>>,
    q: Query<Params>,
    body: Json<Value>,
) -> Result<Response, ApiError> {
    lease_connect_impl("minimax-code-global", state, q, body).await
}

async fn mcode_lease_status(q: Query<Params>) -> Result<Response, ApiError> {
    lease_status_impl("minimax-code", q).await
}

async fn mcode_global_lease_status(q: Query<Params>) -> Result<Response, ApiError> {
    lease_status_impl("minimax-code-global", q).await
}

async fn lease_connect_impl(
    provider: &str,
    State(state): State<Arc<Components>>,
    Query(q): Query<Params>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let raw = opt_str(&body, "dataDir")
        .or_else(|| opt_str(&body, "data_dir"))
        .or_else(|| qp(&q, "dataDir"))
        .or_else(|| qp(&q, "data_dir"));
    let (key, path) = resolve_dir(raw)?;

    // Cek eksistensi path saja (metadata), bukan isi file. Path di luar HOME
    // sudah ditolak `resolve_dir` sebelum pemanggilan ini.
    if !path.exists() {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            message: "MiniMax Code desktop data dir not found".into(),
        });
    }

    let id = lease_id(provider, &key);
    let data_dir = path.to_string_lossy().into_owned();
    let snap = state.loader.snapshot();
    if let Some(existing) = snap.connections.iter().find(|c| {
        c.provider == provider
            && c.auth_type == "mcode-lease"
            && (c.id == id || lease_dir_key(c).as_deref() == Some(key.as_str()))
    }) {
        return Ok(ok(json!({
            "success": true,
            "connection": safe(existing),
            "reused": true,
        })));
    }

    let name = if provider == "minimax-code-global" {
        "MiniMax Desktop (Lease, Global)"
    } else {
        "MiniMax Desktop (Lease)"
    };
    let mut data = json!({ "expiresIn": null, "testStatus": "active" });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!("mcode-lease"));
        psd.insert("mcodeDataDir".into(), json!(data_dir));
    }
    let mut conn = connection(provider, "mcode-lease", data, Some(name.into()), None);
    conn.id = id;
    Ok(saved(&state, conn))
}

async fn lease_status_impl(
    _provider: &str,
    Query(q): Query<Params>,
) -> Result<Response, ApiError> {
    let raw = qp(&q, "data_dir").or_else(|| qp(&q, "dataDir"));
    let (_key, path) = resolve_dir(raw)?;
    let data_dir = path.to_string_lossy().into_owned();
    if path.exists() {
        Ok(ok(json!({
            "found": true,
            "dataDir": data_dir,
            "status": "active",
        })))
    } else {
        Ok(ok(json!({
            "found": false,
            "dataDir": data_dir,
            "error": "BROKER_UNAVAILABLE",
            "message": "MiniMax Code desktop data dir not found",
        })))
    }
}
