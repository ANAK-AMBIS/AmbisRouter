//! Codex (OpenAI) authorization-code + PKCE flow, port dari 9router.
//! Callback proxy singleton di loopback. Code/token tidak pernah ditulis ke log.

use crate::oauth::common::{self, bad, ok, psd_mut, req_str, safe, upsert};
use crate::{ApiError, Components, Connection};
use axum::extract::{Query, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const SCOPE: &str = "openid profile email offline_access";
const FIXED_PORT: u16 = 1455;
const CALLBACK_PATH: &str = "/auth/callback";
const DEFAULT_REDIRECT: &str = "http://localhost:1455/auth/callback";
const SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const PROXY_TIMEOUT: Duration = Duration::from_secs(5 * 60);

type Params = HashMap<String, String>;
type Stopper = Arc<Mutex<Option<oneshot::Sender<()>>>>;

fn qp(q: &Params, key: &str) -> Option<String> {
    q.get(key).cloned().filter(|s| !s.is_empty())
}

fn env_value(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_owned())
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

fn challenge(verifier: &str) -> String {
    b64url(Sha256::digest(verifier.as_bytes()))
}

static NONCE: AtomicU64 = AtomicU64::new(0);

/// Ponytail: tanpa crate rand; entropy clock + pid + counter cukup untuk state
/// sekali pakai. Tambah `getrandom` bila butuh CSPRNG formal.
fn token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = NONCE.fetch_add(1, Ordering::Relaxed) as u128;
    let pid = std::process::id() as u128;
    b64url(Sha256::digest((nanos ^ (pid << 64) ^ (seq << 32)).to_le_bytes()))
}

/// Ponytail: tanpa chrono; epoch detik + expires_in*1000 diformat UTC manual.
fn iso_after(delta_secs: u64) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_add(delta_secs);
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

fn first_str(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

fn claims(token: &str) -> Option<Value> {
    common::decode_jwt_claims(token).filter(Value::is_object)
}

/// Router di-merge ke `/api/oauth` oleh lead.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/codex/authorize", get(authorize))
        .route("/codex/start-proxy", get(start_proxy))
        .route("/codex/poll-status", get(poll_status))
        .route("/codex/exchange", post(exchange))
}

async fn authorize(Query(q): Query<Params>) -> Response {
    let redirect = qp(&q, "redirect_uri")
        .or_else(|| qp(&q, "redirectUri"))
        .unwrap_or_else(|| DEFAULT_REDIRECT.into());
    let verifier = token();
    let state = token();
    let code_challenge = challenge(&verifier);
    let base = env_value("OAUTH_CODEX_AUTHORIZE_URL", AUTHORIZE_URL);
    let pairs: Vec<(&str, &str)> = vec![
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", redirect.as_str()),
        ("scope", SCOPE),
        ("code_challenge", code_challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", "codex_cli_rs"),
        ("state", state.as_str()),
    ];
    let query = pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", pct(value)))
        .collect::<Vec<_>>()
        .join("&");
    ok(json!({
        "authUrl": format!("{base}?{query}"),
        "state": state,
        "codeVerifier": verifier,
        "codeChallenge": code_challenge,
        "redirectUri": redirect,
        "flowType": "authorization_code_pkce",
        "fixedPort": FIXED_PORT,
        "callbackPath": CALLBACK_PATH,
    }))
}

#[derive(Clone)]
struct Session {
    code_verifier: String,
    redirect_uri: String,
    created: Instant,
    status: &'static str,
    connection_id: Option<String>,
    email: Option<String>,
    error: Option<String>,
}

static SESSIONS: OnceLock<Mutex<ParamsSession>> = OnceLock::new();
type ParamsSession = HashMap<String, Session>;

fn sessions() -> &'static Mutex<ParamsSession> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_session(state: String, code_verifier: String, redirect_uri: String) {
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, s| s.created.elapsed() < SESSION_TTL);
    map.insert(
        state,
        Session {
            code_verifier,
            redirect_uri,
            created: Instant::now(),
            status: "pending",
            connection_id: None,
            email: None,
            error: None,
        },
    );
}

fn pending_session(state: &str) -> Option<Session> {
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, s| s.created.elapsed() < SESSION_TTL);
    map.get(state).cloned()
}

fn finish_session(state: &str, status: &'static str, connection_id: Option<String>, email: Option<String>, error: Option<String>) {
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(session) = map.get_mut(state) {
        session.status = status;
        session.connection_id = connection_id;
        session.email = email;
        session.error = error;
    }
}

struct Proxy {
    id: u64,
    server: JoinHandle<()>,
    _timeout: JoinHandle<()>,
}

static PROXY: OnceLock<tokio::sync::Mutex<Option<Proxy>>> = OnceLock::new();
static PROXY_SEQ: AtomicU64 = AtomicU64::new(0);

fn proxy_slot() -> &'static tokio::sync::Mutex<Option<Proxy>> {
    PROXY.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn fire_stop(stop: &Stopper) {
    if let Some(tx) = stop.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = tx.send(());
    }
}

async fn clear_proxy_if(id: u64) {
    let mut slot = proxy_slot().lock().await;
    if slot.as_ref().is_some_and(|proxy| proxy.id == id) {
        *slot = None;
    }
}

#[derive(Clone)]
struct ProxyState {
    components: Arc<Components>,
    app_port: String,
    stop: Stopper,
    proxy_id: u64,
}

async fn stop_proxy(proxy: &ProxyState) {
    fire_stop(&proxy.stop);
    clear_proxy_if(proxy.proxy_id).await;
}

async fn start_proxy(
    State(components): State<Arc<Components>>,
    Query(q): Query<Params>,
) -> Result<Response, ApiError> {
    let Some(app_port) = qp(&q, "app_port") else {
        return Err(bad("Missing app_port"));
    };
    let state = qp(&q, "state");
    let verifier = qp(&q, "code_verifier");
    let redirect = qp(&q, "redirect_uri");
    let session = match (&state, &verifier, &redirect) {
        (Some(state), Some(verifier), Some(redirect)) => {
            Some((state.clone(), verifier.clone(), redirect.clone()))
        }
        _ => None,
    };
    let server_side = session.is_some();

    let port = std::env::var("OAUTH_CODEX_PROXY_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(FIXED_PORT);
    let mut slot = proxy_slot().lock().await;
    if slot.as_ref().is_some_and(|proxy| !proxy.server.is_finished()) {
        if let Some((state, verifier, redirect)) = session {
            register_session(state, verifier, redirect);
        }
        return Ok(ok(json!({ "success": true, "serverSide": server_side })));
    }

    let listener = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(listener) => listener,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            return Ok(ok(json!({ "success": false, "reason": "port_busy" })));
        }
        Err(_) => return Ok(ok(json!({ "success": false, "reason": "bind_failed" }))),
    };

    let id = PROXY_SEQ.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    let stop: Stopper = Arc::new(Mutex::new(Some(tx)));
    let proxy_state = ProxyState {
        components: components.clone(),
        app_port,
        stop: stop.clone(),
        proxy_id: id,
    };
    let app = Router::new()
        .route("/callback", get(callback))
        .route("/auth/callback", get(callback))
        .with_state(proxy_state);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
    });
    let timeout_stop = stop.clone();
    let timeout = tokio::spawn(async move {
        tokio::time::sleep(PROXY_TIMEOUT).await;
        fire_stop(&timeout_stop);
        clear_proxy_if(id).await;
    });
    *slot = Some(Proxy { id, server, _timeout: timeout });
    drop(slot);
    if let Some((state, verifier, redirect)) = session {
        register_session(state, verifier, redirect);
    }
    Ok(ok(json!({ "success": true, "serverSide": server_side })))
}

async fn poll_status(Query(q): Query<Params>) -> Result<Response, ApiError> {
    let Some(state) = qp(&q, "state") else {
        return Err(bad("Missing state"));
    };
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, session| session.created.elapsed() < SESSION_TTL);
    let body = match map.get(&state) {
        Some(session) if session.status == "done" => json!({
            "status": "done",
            "connectionId": session.connection_id,
            "email": session.email,
        }),
        Some(session) if session.status == "error" => json!({
            "status": "error",
            "error": session.error,
        }),
        _ => json!({ "status": "pending" }),
    };
    Ok(ok(body))
}

fn escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn result_page(success: bool, message: &str) -> Response {
    let (icon, title) = if success {
        ("&#10003;", "Authentication Successful")
    } else {
        ("&#10007;", "Authentication Failed")
    };
    let body = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{icon} {title}</h1><p>{}</p></body></html>",
        escape(message)
    );
    (StatusCode::OK, Html(body)).into_response()
}

async fn callback(
    State(proxy): State<ProxyState>,
    uri: Uri,
    Query(q): Query<Params>,
) -> Response {
    let state = qp(&q, "state");
    let session = state.as_deref().and_then(pending_session);
    if let Some(session) = session {
        let outcome: Result<Connection, String> = match qp(&q, "error") {
            Some(error) => Err(qp(&q, "error_description").unwrap_or(error)),
            None => match qp(&q, "code") {
                Some(code) => do_exchange(
                    &proxy.components,
                    &code,
                    &session.redirect_uri,
                    &session.code_verifier,
                )
                .await
                .map_err(|e| e.message),
                None => Err("No authorization code received".into()),
            },
        };
        let response = match outcome {
            Ok(conn) => {
                finish_session(
                    state.as_deref().unwrap_or(""),
                    "done",
                    Some(conn.id),
                    conn.email,
                    None,
                );
                result_page(true, "You can close this window.")
            }
            Err(error) => {
                finish_session(
                    state.as_deref().unwrap_or(""),
                    "error",
                    None,
                    None,
                    Some(error.clone()),
                );
                result_page(false, &error)
            }
        };
        stop_proxy(&proxy).await;
        response
    } else {
        // Mode B legacy: teruskan query asli ke app, lalu hentikan proxy.
        let query = uri
            .query()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default();
        let location = format!("http://localhost:{}/callback{query}", proxy.app_port);
        stop_proxy(&proxy).await;
        let mut response = StatusCode::FOUND.into_response();
        if let Ok(value) = HeaderValue::from_str(&location) {
            response.headers_mut().insert(LOCATION, value);
        }
        response
    }
}

async fn do_exchange(
    components: &Arc<Components>,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<Connection, ApiError> {
    let url = env_value("OAUTH_CODEX_TOKEN_URL", TOKEN_URL);
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", CLIENT_ID),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
    ];
    let response = reqwest::Client::new()
        .post(&url)
        .header("Accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|_| ApiError::internal("upstream unreachable"))?;
    // Body sengaja tidak dibaca/dimausukkan ke error: bisa memuat token.
    if !response.status().is_success() {
        return Err(ApiError::internal(format!(
            "upstream returned {}",
            response.status()
        )));
    }
    let tokens: Value = response
        .json()
        .await
        .map_err(|_| ApiError::internal("invalid upstream JSON"))?;
    let access = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::internal("token response missing access_token"))?
        .to_owned();
    let id_token = common::opt_str(&tokens, "id_token");
    let refresh_token = common::opt_str(&tokens, "refresh_token");
    let expires_in = tokens.get("expires_in").and_then(Value::as_u64);

    let id_claims = id_token.as_deref().and_then(claims);
    let access_claims = claims(&access);
    let email = id_claims
        .as_ref()
        .and_then(|c| first_str(c, &["email", "https://api.openai.com/profile.email"]))
        .or_else(|| {
            access_claims.as_ref().and_then(|c| {
                first_str(
                    c,
                    &[
                        "email",
                        "https://api.openai.com/profile.email",
                        "preferred_username",
                        "sub",
                    ],
                )
            })
        });

    let mut data = json!({
        "accessToken": access,
        "refreshToken": refresh_token,
        "idToken": id_token,
        "expiresIn": expires_in,
        "expiresAt": expires_in.map(iso_after),
        "lastRefreshAt": common::now_iso(),
        "email": email,
    });
    let psd = psd_mut(&mut data);
    psd.insert("authMethod".into(), json!("oauth"));
    if let Some(id_claims) = id_claims.as_ref().or(access_claims.as_ref()) {
        let auth = id_claims.get("https://api.openai.com/auth");
        let account_id = auth
            .and_then(|a| first_str(a, &["chatgpt_account_id"]))
            .or_else(|| first_str(id_claims, &["account_id"]));
        let plan = auth
            .and_then(|a| first_str(a, &["chatgpt_plan_type"]))
            .or_else(|| first_str(id_claims, &["plan_type"]));
        if let Some(account_id) = account_id {
            psd.insert("chatgptAccountId".into(), json!(account_id));
        }
        if let Some(plan) = plan {
            psd.insert("chatgptPlanType".into(), json!(plan));
        }
    }

    let conn = common::connection("codex", "oauth", data, Some("OpenAI Codex".into()), email);
    upsert(components, conn.clone())?;
    Ok(conn)
}

async fn exchange(
    State(components): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let code = req_str(&body, "code")?;
    let redirect_uri = req_str(&body, "redirectUri")?;
    let code_verifier = req_str(&body, "codeVerifier")?;
    let conn = do_exchange(&components, &code, &redirect_uri, &code_verifier).await?;
    Ok(ok(json!({ "success": true, "connection": safe(&conn) })))
}
