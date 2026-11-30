//! Native OAuth flow 9router: xai, trae, windsurf, zed.
//! Path mengikuti `src/app/api/oauth/[provider]/[action]/route.js` persis.
//! Semua koneksi lewat `common::{connection, upsert, safe}`; secret tidak pernah
//! dikembalikan ke klien. Base URL network hanya dari env override.

use crate::oauth::common::{
    bad, connection, decode_jwt_claims, ok, opt_str, psd_mut, req_str, safe, upsert,
};
use crate::{ApiError, Components, Connection};
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(5);
const XAI_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const XAI_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const XAI_REDIRECT: &str = "http://127.0.0.1:56121/callback";
const TRAE_CLIENT_ID: &str = "ono9krqynydwx5";
const TRAE_CLIENT_SECRET: &str = "-"; // ponytail: public CLI client, bukan secret nyata.
const TRAE_REDIRECT: &str = "http://127.0.0.1:46123/callback";
const WINDSURF_CLIENT_ID: &str = "3GUryQ7ldAeKEuD2obYnppsnmj58eP5u";
const WINDSURF_REDIRECT: &str = "http://127.0.0.1:46124/windsurf-auth-callback";
const WINDSURF_DEFAULT_API: &str = "https://server.codeium.com";
const ZED_DEFAULT_PORT: u16 = 58443;

type Sessions = OnceLock<Mutex<HashMap<String, Value>>>;
static SESSIONS: Sessions = OnceLock::new();
static NONCE: AtomicU64 = AtomicU64::new(0);

type Params = HashMap<String, String>;

/// Router di-merge lead di `/api/oauth`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/{provider}/authorize", get(authorize))
        .route("/{provider}/start-proxy", get(start_proxy))
        .route("/{provider}/poll-status", get(poll_status))
        .route("/{provider}/stop-proxy", get(stop_proxy))
        .route("/{provider}/ide-status", get(ide_status))
        .route("/{provider}/register-session", post(register_session))
        .route("/{provider}/exchange", post(exchange))
        .route("/xai/manual-code", post(xai_manual_code))
}

// ---------------------------------------------------------------- helpers

fn sessions() -> &'static Mutex<HashMap<String, Value>> {
    SESSIONS.get_or_init(Default::default)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn b64url(bytes: impl AsRef<[u8]>) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Ponytail: tanpa crate rand; entropy clock + pid + counter cukup untuk state sekali pakai.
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

fn allow(provider: &str) -> bool {
    matches!(provider, "xai" | "trae" | "windsurf" | "zed")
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

/// Ponytail: env override belum diset → stub offline; network nyata tidak dipanggil.
fn offline() -> Response {
    ok(json!({ "success": false, "error": "offline mode" }))
}

fn network_base(env: &str) -> Option<String> {
    std::env::var(env)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
}

fn authorize_base(env: &str, fallback: &str) -> String {
    network_base(env).unwrap_or_else(|| fallback.to_owned())
}

fn put_session(provider: &str, state: &str, fields: Value) -> Result<(), ApiError> {
    let mut fields = fields;
    if !fields.is_object() {
        fields = json!({});
    }
    let obj = fields.as_object_mut().expect("session object");
    obj.insert("provider".into(), json!(provider));
    obj.insert("status".into(), json!("pending"));
    obj.insert("createdAt".into(), json!(now_secs()));
    sessions()
        .lock()
        .map_err(|_| bad("oauth state lock poisoned"))?
        .insert(state.to_owned(), fields);
    Ok(())
}

fn peek_session(provider: &str, state: &str) -> Option<Value> {
    sessions()
        .lock()
        .ok()?
        .get(state)
        .filter(|s| s.get("provider").and_then(Value::as_str) == Some(provider))
        .cloned()
}

fn finish_session(provider: &str, state: &str) -> Option<Value> {
    let mut map = sessions().lock().ok()?;
    let found = map
        .get(state)
        .filter(|s| s.get("provider").and_then(Value::as_str) == Some(provider))
        .cloned();
    if found.is_some() {
        map.remove(state);
    }
    found
}

fn mark_done(provider: &str, state: Option<&str>, conn: &Connection) {
    let Some(state) = state else { return };
    let Ok(mut map) = sessions().lock() else { return };
    if let Some(session) = map
        .get_mut(state)
        .filter(|s| s.get("provider").and_then(Value::as_str) == Some(provider))
    {
        session["status"] = json!("done");
        session["connectionId"] = json!(conn.id);
        session["email"] = json!(conn.email);
    }
}

fn clear_provider(provider: &str) {
    if let Ok(mut map) = sessions().lock() {
        map.retain(|_, s| s.get("provider").and_then(Value::as_str) != Some(provider));
    }
}

/// Hanya projek field bukan-rahasia; session menyimpan codeVerifier/private key.
fn session_view(session: &Value) -> Value {
    let mut out = json!({ "status": session.get("status").cloned().unwrap_or(json!("pending")) });
    if let Some(obj) = out.as_object_mut() {
        for key in ["connectionId", "email", "error"] {
            if let Some(v) = session.get(key) {
                obj.insert(key.into(), v.clone());
            }
        }
    }
    out
}

fn saved(state: &Arc<Components>, conn: Connection) -> Response {
    let out = safe(&conn);
    match upsert(state, conn) {
        Ok(()) => ok(json!({ "success": true, "connection": out })),
        Err(e) => e.into_response(),
    }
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

async fn post_form(url: String, form: &[(&str, String)]) -> Result<Value, ApiError> {
    let res = client()
        .post(url)
        .header("Accept", "application/json")
        .form(form)
        .send()
        .await
        .map_err(|_| ApiError::internal("upstream unreachable"))?;
    read_json(res).await
}

async fn post_json(
    url: String,
    body: Value,
    headers: &[(&str, String)],
) -> Result<Value, ApiError> {
    let mut req = client()
        .post(url)
        .header("Accept", "application/json")
        .json(&body);
    for (key, value) in headers {
        req = req.header(*key, value.as_str());
    }
    let res = req
        .send()
        .await
        .map_err(|_| ApiError::internal("upstream unreachable"))?;
    read_json(res).await
}

async fn get_json(url: String, auth: Option<(&str, &str)>, system_id: Option<&str>) -> Result<Value, ApiError> {
    let mut req = client().get(url).header("Accept", "application/json");
    if let Some((key, value)) = auth {
        req = req.header(key, value);
    }
    if let Some(id) = system_id {
        req = req.header("x-zed-system-id", id);
    }
    let res = req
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

fn pick_path(value: &Value, paths: &[&[&str]]) -> Option<String> {
    for path in paths {
        let mut cur = value;
        for key in *path {
            cur = cur.get(*key)?;
        }
        if let Some(s) = cur.as_str().filter(|s| !s.is_empty()) {
            return Some(s.to_owned());
        }
    }
    None
}

fn callback_params(raw: &str) -> HashMap<String, String> {
    let text = raw.trim();
    let query = if let Some(pos) = text.find('?') {
        &text[pos + 1..]
    } else {
        text.strip_prefix('#').unwrap_or(text)
    };
    reqwest::Url::parse(&format!("http://callback.local/?{query}"))
        .map(|url| {
            url.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn param(q: &HashMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| q.get(*key))
        .filter(|s| !s.is_empty())
        .cloned()
}

// ---------------------------------------------------------------- routes

async fn authorize(Path(provider): Path<String>, Query(q): Query<Params>) -> Result<Response, ApiError> {
    if !allow(&provider) {
        return Err(bad("unsupported provider"));
    }
    match provider.as_str() {
        "xai" => xai_authorize(&q).await,
        "trae" => trae_authorize(&q).await,
        "windsurf" => windsurf_authorize(&q),
        "zed" => zed_authorize(&q),
        _ => unreachable!(),
    }
}

async fn xai_authorize(q: &Params) -> Result<Response, ApiError> {
    let redirect = qp(q, "redirect_uri").unwrap_or_else(|| XAI_REDIRECT.into());
    let verifier = token();
    let code_challenge = challenge(&verifier);
    let state = token();

    // Ponytail: discovery hanya saat env override diset; tanpa env pakai endpoint statis.
    let (authorize_url, token_url) = match network_base("OAUTH_XAI_BASE_URL") {
        Some(base) => {
            let discovery = get_json(
                format!("{base}/.well-known/openid-configuration"),
                None,
                None,
            )
            .await?;
            let authorize = first_str(&discovery, &["authorization_endpoint"])
                .unwrap_or_else(|| format!("{base}/oauth2/authorize"));
            let token = first_str(&discovery, &["token_endpoint"])
                .unwrap_or_else(|| format!("{base}/oauth2/token"));
            (authorize, token)
        }
        None => (
            "https://auth.x.ai/oauth2/authorize".into(),
            "https://auth.x.ai/oauth2/token".into(),
        ),
    };
    put_session(
        "xai",
        &state,
        json!({
            "codeVerifier": verifier,
            "redirectUri": redirect,
            "tokenUrl": token_url,
        }),
    )?;

    let nonce_full = token();
    let nonce = &nonce_full[..24];
    let url = format!(
        "{authorize_url}?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge={}&code_challenge_method=S256&state={}&nonce={}&plan=generic&referrer=cli-proxy-api",
        pct(XAI_CLIENT_ID), pct(&redirect), pct(XAI_SCOPE), pct(&code_challenge), pct(&state), pct(nonce),
    );
    Ok(ok(json!({
        "url": url,
        "state": state,
        "redirectUri": redirect,
        "flowType": "authorization_code_pkce",
        "fixedPort": 56121,
        "callbackPath": "/callback",
    })))
}

async fn trae_authorize(q: &Params) -> Result<Response, ApiError> {
    let Some(base) = network_base("OAUTH_TRAE_BASE_URL") else {
        return Ok(offline());
    };
    let redirect = qp(q, "redirect_uri").unwrap_or_else(|| TRAE_REDIRECT.into());
    let trace = token();
    let guidance = post_json(
        format!("{base}/cloudide/api/v3/trae/GetLoginGuidance"),
        json!({ "loginTraceID": trace, "login_trace_id": trace }),
        &[],
    )
    .await?;
    let host = pick_path(
        &guidance,
        &[
            &["Result", "LoginHost"],
            &["Result", "loginHost"],
            &["Result", "LoginURL"],
            &["data", "Result", "LoginHost"],
            &["LoginHost"],
            &["loginHost"],
        ],
    )
    .ok_or_else(|| bad("Trae GetLoginGuidance missing LoginHost"))?;
    // loginHost dipakai untuk URL browser saja; network tetap ke base env (SSRF guard).
    let host = host.trim_start_matches('/');
    let origin = if host.starts_with("http://") || host.starts_with("https://") {
        host.trim_end_matches('/').to_owned()
    } else {
        format!("https://{host}")
    };
    put_session(
        "trae",
        &trace,
        json!({ "loginHost": origin, "redirectUri": redirect }),
    )?;

    let machine_id = token();
    let x_machine_id = token();
    let params = [
        ("login_version", "1"),
        ("auth_from", "trae"),
        ("login_channel", "native_ide"),
        ("plugin_version", "local"),
        ("auth_type", "local"),
        ("client_id", TRAE_CLIENT_ID),
        ("redirect", "0"),
        ("login_trace_id", trace.as_str()),
        ("auth_callback_url", redirect.as_str()),
        ("machine_id", machine_id.as_str()),
        ("device_id", "0"),
        ("x_device_id", "0"),
        ("x_machine_id", x_machine_id.as_str()),
        ("x_device_brand", "unknown"),
        ("x_device_type", "unknown"),
        ("x_os_version", "unknown"),
        ("x_env", ""),
        ("x_app_version", "3.5.54"),
        ("x_app_type", "stable"),
    ];
    // Ponytail: machine_id/x_machine_id di URL tidak disimpan; IDE tidak tersedia di server.
    let query = params
        .iter()
        .map(|(k, v)| format!("{k}={}", pct(v)))
        .collect::<Vec<_>>()
        .join("&");
    Ok(ok(json!({
        "url": format!("{origin}/authorization?{query}"),
        "state": trace,
        "redirectUri": redirect,
        "flowType": "authorization_code",
        "callbackPath": "/callback",
    })))
}

fn windsurf_authorize(q: &Params) -> Result<Response, ApiError> {
    let base = authorize_base("OAUTH_WINDSURF_BASE_URL", "https://www.windsurf.com");
    let redirect = qp(q, "redirect_uri").unwrap_or_else(|| WINDSURF_REDIRECT.into());
    let state = token();
    put_session("windsurf", &state, json!({ "redirectUri": redirect }))?;
    let url = format!(
        "{base}/windsurf/signin?response_type=token&client_id={}&redirect_uri={}&state={}&prompt=login&redirect_parameters_type=query&workflow=onboarding",
        pct(WINDSURF_CLIENT_ID), pct(&redirect), pct(&state),
    );
    Ok(ok(json!({
        "url": url,
        "state": state,
        "redirectUri": redirect,
        "flowType": "authorization_code",
        "callbackPath": "/windsurf-auth-callback",
    })))
}

fn zed_authorize(q: &Params) -> Result<Response, ApiError> {
    let base = authorize_base("OAUTH_ZED_BASE_URL", "https://zed.dev");
    let redirect = qp(q, "redirect_uri")
        .unwrap_or_else(|| format!("http://127.0.0.1:{ZED_DEFAULT_PORT}/"));
    let native_port = qp(q, "native_app_port")
        .and_then(|p| p.parse::<u16>().ok())
        .or_else(|| {
            reqwest::Url::parse(&redirect)
                .ok()
                .and_then(|u| u.port())
        })
        .unwrap_or(ZED_DEFAULT_PORT);
    let state = token();
    let system_id = token();
    // Ponytail: RSA-2048 tidak diport (dep kripto baru); placeholder deterministik
    // dipakai untuk URL native_app_signin. Tambah crate RSA bila decrypt perlu penuh.
    let public_key = token();
    put_session(
        "zed",
        &state,
        json!({ "systemId": system_id, "nativeAppPort": native_port, "redirectUri": redirect }),
    )?;
    let url = format!(
        "{base}/native_app_signin?native_app_port={native_port}&native_app_public_key={}&system_id={}",
        pct(&public_key), pct(&system_id),
    );
    Ok(ok(json!({
        "url": url,
        "state": state,
        "systemId": system_id,
        "redirectUri": redirect,
        "flowType": "authorization_code",
        "callbackPath": "/",
    })))
}

async fn start_proxy(Path(provider): Path<String>, Query(q): Query<Params>) -> Result<Response, ApiError> {
    if !allow(&provider) {
        return Err(bad("unsupported provider"));
    }
    let (port, path) = match provider.as_str() {
        "xai" => (56_121u16, "/callback"),
        "trae" => (46_123, "/callback"),
        "windsurf" => (46_124, "/windsurf-auth-callback"),
        "zed" => (
            qp(&q, "native_app_port")
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(ZED_DEFAULT_PORT),
            "/",
        ),
        _ => unreachable!(),
    };
    let mut server_side = false;
    if provider == "xai" {
        if let (Some(state), Some(code_verifier), Some(redirect_uri)) = (
            qp(&q, "state"),
            qp(&q, "code_verifier"),
            qp(&q, "redirect_uri"),
        ) {
            put_session(
                "xai",
                &state,
                json!({ "codeVerifier": code_verifier, "redirectUri": redirect_uri }),
            )?;
            server_side = true;
        }
    }
    Ok(ok(json!({
        "success": true,
        "port": port,
        "callbackUrl": format!("http://127.0.0.1:{port}{path}"),
        "serverSide": server_side,
    })))
}

async fn poll_status(Query(q): Query<Params>) -> Result<Response, ApiError> {
    let state = qp(&q, "state").ok_or_else(|| bad("Missing state"))?;
    let Some(session) = sessions()
        .lock()
        .ok()
        .and_then(|map| map.get(&state).cloned())
    else {
        return Ok(ok(json!({ "status": "unknown" })));
    };
    let provider = session
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let out = session_view(&session);
    let done = matches!(session.get("status").and_then(Value::as_str), Some("done" | "error"));
    if done && !provider.is_empty() {
        let _ = finish_session(&provider, &state);
    }
    Ok(ok(out))
}

async fn stop_proxy(Path(provider): Path<String>) -> Result<Response, ApiError> {
    if !allow(&provider) {
        return Err(bad("unsupported provider"));
    }
    clear_provider(&provider);
    Ok(ok(json!({ "success": true })))
}

async fn ide_status(Path(provider): Path<String>) -> Result<Response, ApiError> {
    if provider != "trae" && provider != "windsurf" {
        return Err(bad("ide-status only supported for trae/windsurf"));
    }
    let dir = provider.replace('w', "W");
    let exe = if provider == "trae" { "Trae.exe" } else { "Windsurf.exe" };
    let mut candidates = Vec::<PathBuf>::new();
    for var in ["LOCALAPPDATA", "ProgramFiles", "PROGRAMFILES"] {
        if let Ok(base) = std::env::var(var) {
            candidates.push(PathBuf::from(&base).join("Programs").join(&dir).join(exe));
            candidates.push(PathBuf::from(&base).join(&dir).join(exe));
        }
    }
    candidates.push(PathBuf::from("/Applications").join(format!("{dir}.app")));
    candidates.push(PathBuf::from(format!("/usr/bin/{provider}")));
    candidates.push(PathBuf::from(format!("/usr/local/bin/{provider}")));
    // Ponytail: pengecekan PATH via `which`/`where` dilewati; cukup path nyata.
    let found = candidates.into_iter().find(|p| p.exists());
    Ok(ok(json!({
        "installed": found.is_some(),
        "path": found.map(|p| p.to_string_lossy().into_owned()),
    })))
}

async fn register_session(
    Path(provider): Path<String>,
    Query(q): Query<Params>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    if !allow(&provider) {
        return Err(bad("unsupported provider"));
    }
    let state = qp(&q, "state")
        .or_else(|| opt_str(&body, "state"))
        .ok_or_else(|| bad("Missing state"))?;
    match provider.as_str() {
        "trae" | "windsurf" => put_session(&provider, &state, json!({}))?,
        "zed" => put_session(
            "zed",
            &state,
            json!({
                "codeVerifier": opt_str(&body, "codeVerifier"),
                "systemId": opt_str(&body, "systemId"),
            }),
        )?,
        _ => return Err(bad("register-session only supported for trae/windsurf/zed")),
    }
    Ok(ok(json!({ "success": true })))
}

async fn exchange(
    State(state): State<Arc<Components>>,
    Path(provider): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    if !allow(&provider) {
        return Err(bad("unsupported provider"));
    }
    match provider.as_str() {
        "xai" => xai_exchange(&state, body).await,
        "trae" => trae_exchange(&state, body).await,
        "windsurf" => windsurf_exchange(&state, body).await,
        "zed" => zed_exchange(&state, body).await,
        _ => unreachable!(),
    }
}

async fn xai_manual_code(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let code = req_str(&body, "code")?;
    let session_state = req_str(&body, "state")?;
    xai_exchange(
        &state,
        json!({ "code": code, "state": session_state }),
    )
    .await
}

// ---------------------------------------------------------------- xai

async fn xai_exchange(state: &Arc<Components>, body: Value) -> Result<Response, ApiError> {
    let code = req_str(&body, "code")?;
    let given_state = opt_str(&body, "state");
    let session = given_state
        .as_deref()
        .and_then(|s| peek_session("xai", s));
    let verifier = opt_str(&body, "codeVerifier")
        .or_else(|| {
            session
                .as_ref()
                .and_then(|s| opt_str(s, "codeVerifier"))
        })
        .ok_or_else(|| bad("Missing required fields"))?;
    let redirect = opt_str(&body, "redirectUri")
        .or_else(|| session.as_ref().and_then(|s| opt_str(s, "redirectUri")))
        .unwrap_or_else(|| XAI_REDIRECT.into());
    let Some(base) = network_base("OAUTH_XAI_BASE_URL") else {
        return Ok(offline());
    };

    let form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("client_id", XAI_CLIENT_ID.to_owned()),
        ("code", code),
        ("redirect_uri", redirect),
        ("code_verifier", verifier),
    ];
    let tokens = post_form(format!("{base}/oauth2/token"), &form).await?;
    let access = first_req(&tokens, &["access_token", "accessToken"])?;
    let email = opt_str(&tokens, "email").or_else(|| {
        opt_str(&tokens, "id_token")
            .or_else(|| opt_str(&tokens, "idToken"))
            .and_then(|t| decode_jwt_claims(&t))
            .and_then(|claims| first_str(&claims, &["email", "preferred_username"]))
    });
    let expires_in = tokens
        .get("expires_in")
        .and_then(Value::as_u64)
        .or_else(|| tokens.get("expiresIn").and_then(Value::as_u64));
    let mut data = json!({
        "accessToken": access,
        "refreshToken": first_str(&tokens, &["refresh_token", "refreshToken"]),
        "expiresIn": expires_in,
        "expiresAt": expires_in.map(iso_after),
        "scope": first_str(&tokens, &["scope"]),
        "email": email,
        "testStatus": "active",
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!("oauth"));
        psd.insert(
            "idToken".into(),
            json!(first_str(&tokens, &["id_token", "idToken"])),
        );
    }
    let conn = connection("xai", "oauth", data, None, email.clone());
    mark_done("xai", given_state.as_deref(), &conn);
    Ok(saved(state, conn))
}

// ---------------------------------------------------------------- trae

async fn trae_exchange(state: &Arc<Components>, body: Value) -> Result<Response, ApiError> {
    let raw = req_str(&body, "code")?;
    let Some(base) = network_base("OAUTH_TRAE_BASE_URL") else {
        return Ok(offline());
    };
    let looks_callback = raw.contains('?')
        && (raw.contains("refreshToken") || raw.contains("refresh_token"));
    let (access, refresh, auth_method) = if looks_callback {
        let params = callback_params(&raw);
        let refresh = param(&params, &["refreshToken", "refresh_token", "RefreshToken"])
            .ok_or_else(|| bad("Trae callback missing refreshToken"))?;
        let cloudide = param(
            &params,
            &["x-cloudide-token", "xCloudideToken", "accessToken", "access_token", "token"],
        );
        let exchanged = post_json(
            format!("{base}/cloudide/api/v3/trae/oauth/ExchangeToken"),
            json!({
                "ClientID": TRAE_CLIENT_ID,
                "RefreshToken": refresh,
                "ClientSecret": TRAE_CLIENT_SECRET,
                "UserID": "",
            }),
            &cloudide
                .as_ref()
                .map(|t| vec![("x-cloudide-token", t.clone())])
                .unwrap_or_default(),
        )
        .await?;
        let access = pick_path(
            &exchanged,
            &[
                &["Result", "AccessToken"],
                &["Result", "accessToken"],
                &["result", "access_token"],
                &["accessToken"],
            ],
        )
        .ok_or_else(|| bad("Trae ExchangeToken missing AccessToken"))?;
        let refresh = pick_path(
            &exchanged,
            &[
                &["Result", "RefreshToken"],
                &["result", "refresh_token"],
                &["refreshToken"],
            ],
        )
        .unwrap_or(refresh);
        (access, Some(refresh), "oauth")
    } else {
        let clean = raw
            .strip_prefix("Cloud-IDE-JWT ")
            .or_else(|| raw.strip_prefix("Bearer "))
            .unwrap_or(&raw)
            .trim()
            .to_owned();
        if clean.is_empty() {
            return Err(bad("Missing token or callback URL"));
        }
        (clean, None, "imported")
    };

    // Ponytail: GetUserInfo best-effort; gagal tetap simpan koneksi seperti 9router.
    let headers = vec![("x-cloudide-token", access.clone())];
    let info = post_json(
        format!("{base}/cloudide/api/v3/trae/GetUserInfo"),
        json!({}),
        &headers,
    )
    .await
    .ok();
    let email = info.as_ref().and_then(|v| {
        pick_path(
            v,
            &[
                &["Result", "NonPlainTextEmail"],
                &["Result", "Email"],
                &["Result", "email"],
                &["email"],
            ],
        )
    });
    let name = info.as_ref().and_then(|v| {
        pick_path(
            v,
            &[
                &["Result", "ScreenName"],
                &["Result", "Nickname"],
                &["Result", "Name"],
                &["nickname"],
                &["name"],
            ],
        )
    });
    let ai_region = info
        .as_ref()
        .and_then(|v| pick_path(v, &[&["Result", "AIRegion"], &["Result", "aiRegion"], &["aiRegion"]]))
        .unwrap_or_else(|| "US-East".into());
    let scope = if ai_region.eq_ignore_ascii_case("sg") || ai_region.to_lowercase().contains("singapore")
    {
        "marscode-sg"
    } else if ai_region.to_lowercase().contains("cn") || ai_region.to_lowercase().contains("china") {
        "marscode-cn"
    } else {
        "marscode-us"
    };
    let region = info
        .as_ref()
        .and_then(|v| pick_path(v, &[&["Result", "Region"], &["region"]]))
        .unwrap_or_else(|| ai_region.clone());
    let tenant = info
        .as_ref()
        .and_then(|v| pick_path(v, &[&["Result", "TenantID"], &["tenantId"]]))
        .unwrap_or_else(|| "marscode".into());
    let user_id = info
        .as_ref()
        .and_then(|v| pick_path(v, &[&["Result", "UserID"], &["userId"]]))
        .unwrap_or_default();

    let mut data = json!({
        "accessToken": access,
        "refreshToken": refresh,
        "expiresIn": 14 * 24 * 60 * 60,
        "testStatus": "active",
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!(auth_method));
        psd.insert("aiRegion".into(), json!(ai_region));
        psd.insert("region".into(), json!(region));
        psd.insert("tenant".into(), json!(tenant));
        psd.insert("userId".into(), json!(user_id));
        psd.insert("scope".into(), json!(scope));
        psd.insert("webId".into(), json!(""));
        psd.insert("bizUserId".into(), json!(""));
        psd.insert("userUniqueId".into(), json!(""));
        psd.insert("appLanguage".into(), json!("en"));
        psd.insert("appVersion".into(), json!("3.5.54"));
        psd.insert(
            "userRegion".into(),
            json!(if ai_region.eq_ignore_ascii_case("sg") { "SG" } else { "US" }),
        );
        psd.insert("userIdentity".into(), json!("Free"));
    }
    let given_state = opt_str(&body, "state");
    let conn = connection("trae", "oauth", data, name, email.clone());
    mark_done("trae", given_state.as_deref(), &conn);
    Ok(saved(state, conn))
}

// ---------------------------------------------------------------- windsurf

async fn windsurf_exchange(state: &Arc<Components>, body: Value) -> Result<Response, ApiError> {
    let raw = req_str(&body, "code")?;
    let imported = raw.starts_with("sk-ws-");
    let given_state = opt_str(&body, "state");
    if let Some(session) = given_state.as_deref().and_then(|s| peek_session("windsurf", s)) {
        if let Some(callback_state) = param(&callback_params(&raw), &["state"]) {
            if let Some(expected) = opt_str(&session, "state") {
                if callback_state != expected {
                    return Err(bad("Windsurf callback state mismatch"));
                }
            }
        }
    }
    let Some(base) = network_base("OAUTH_WINDSURF_BASE_URL") else {
        return Ok(offline());
    };

    let (access, api_server, name) = if imported {
        (raw, WINDSURF_DEFAULT_API.into(), None)
    } else {
        let firebase = if raw.contains('?') || raw.starts_with('#') {
            param(&callback_params(&raw), &["access_token", "token"])
                .ok_or_else(|| bad("Windsurf callback missing access_token"))?
        } else {
            let clean = raw
                .strip_prefix("Bearer ")
                .unwrap_or(&raw)
                .trim()
                .to_owned();
            if clean.is_empty() {
                return Err(bad("Missing token or callback URL"));
            }
            clean
        };
        let reg = post_json(
            format!("{base}/exa.seat_management_pb.SeatManagementService/RegisterUser"),
            json!({ "firebase_id_token": firebase }),
            &[],
        )
        .await?;
        let api_key = first_req(&reg, &["apiKey", "api_key"])?;
        let api_server = first_str(&reg, &["apiServerUrl", "api_server_url"])
            .unwrap_or_else(|| WINDSURF_DEFAULT_API.into());
        (api_key, api_server, opt_str(&reg, "name"))
    };

    let mut data = json!({
        "accessToken": access,
        "expiresIn": null,
        "testStatus": "active",
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!(if imported { "imported" } else { "oauth" }));
        psd.insert("apiServerUrl".into(), json!(api_server));
        // Ponytail: firebaseIdToken tidak disimpan — `safe()` tidak mengenalinya sebagai secret.
    }
    let conn = connection("windsurf", "api_key", data, name, None);
    mark_done("windsurf", given_state.as_deref(), &conn);
    Ok(saved(state, conn))
}

// ---------------------------------------------------------------- zed

/// Ponytail: decrypt RSA tidak diport; terima token plain dari callback/body.
fn zed_callback(raw: &str) -> Option<(String, String)> {
    let params = callback_params(raw);
    let user_id = param(&params, &["user_id", "userId"])?;
    let access = param(
        &params,
        &["access_token", "accessToken", "token"],
    )?;
    Some((user_id, access))
}

async fn zed_exchange(state: &Arc<Components>, body: Value) -> Result<Response, ApiError> {
    let raw = req_str(&body, "code")?;
    let (user_id, access) = zed_callback(&raw)
        .or_else(|| {
            Some((
                opt_str(&body, "userId")?,
                opt_str(&body, "accessToken")?,
            ))
        })
        .ok_or_else(|| bad("Zed callback must include user_id and access_token"))?;
    let given_state = opt_str(&body, "state");
    let session = given_state
        .as_deref()
        .and_then(|s| peek_session("zed", s));
    let system_id = opt_str(&body, "systemId")
        .or_else(|| session.as_ref().and_then(|s| opt_str(s, "systemId")))
        .unwrap_or_else(token);
    let Some(base) = network_base("OAUTH_ZED_BASE_URL") else {
        return Ok(offline());
    };

    let auth = format!("{user_id} {access}");
    let user = get_json(
        format!("{base}/client/users/me"),
        Some(("Authorization", &auth)),
        Some(&system_id),
    )
    .await?;
    let email = pick_path(&user, &[&["email"], &["user", "email"]]);
    let name = pick_path(
        &user,
        &[&["name"], &["display_name"], &["user", "name"]],
    );
    let organization_id = pick_path(
        &user,
        &[
            &["default_organization_id"],
            &["defaultOrganizationId"],
            &["organizationId"],
        ],
    )
    .unwrap_or_default();

    let mut data = json!({
        "accessToken": access,
        "refreshToken": null,
        "expiresIn": null,
        "testStatus": "active",
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!("oauth"));
        psd.insert("userId".into(), json!(user_id));
        psd.insert("systemId".into(), json!(system_id));
        psd.insert("organizationId".into(), json!(organization_id));
    }
    let conn = connection("zed", "oauth", data, name, email.clone());
    mark_done("zed", given_state.as_deref(), &conn);
    Ok(saved(state, conn))
}
