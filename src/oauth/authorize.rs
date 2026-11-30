//! Authorization-code flow GitLab + iFlow (port 9router).
//! State/PKCE hidup di memory proses. Secret tidak pernah dipakai dalam log/error.

use crate::oauth::common::{bad, connection, ok, opt_str, psd_mut, req_str, safe, upsert};
use crate::{ApiError, Components};
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TTL: Duration = Duration::from_secs(10 * 60);
const DEFAULT_REDIRECT: &str = "http://localhost:8080/callback";
const IFLOW_CLIENT_ID: &str = "10009311001";
const IFLOW_CLIENT_SECRET: &str = "4Z3YjXycVsQvyGF1etiNlIBB4RsqSDtW";

#[derive(Clone)]
struct Pending {
    provider: &'static str,
    code_verifier: String,
    redirect_uri: String,
    created: Instant,
    base_url: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
}

static PENDING: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
static NONCE: AtomicU64 = AtomicU64::new(0);

fn pending_map() -> &'static Mutex<HashMap<String, Pending>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Router di-merge ke `/api/oauth` oleh lead.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/gitlab/authorize", get(gitlab_authorize))
        .route("/gitlab/exchange", post(gitlab_exchange))
        .route("/iflow/authorize", get(iflow_authorize))
        .route("/iflow/exchange", post(iflow_exchange))
}

fn base_url(env_key: &str, fallback: &str) -> String {
    std::env::var(env_key)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn gitlab_base() -> String {
    base_url("OAUTH_GITLAB_BASE_URL", "https://gitlab.com")
}

fn iflow_base() -> String {
    base_url("OAUTH_IFLOW_BASE_URL", "https://iflow.cn")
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

/// Ponytail: tanpa crate rand; entropy dari clock + pid + counter, cukup untuk
/// state sekali pakai. Tambah `rand`/`getrandom` bila butuh CSPRNG formal.
fn token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = NONCE.fetch_add(1, Ordering::Relaxed) as u128;
    let pid = std::process::id() as u128;
    b64url(Sha256::digest((nanos ^ (pid << 64) ^ (seq << 32)).to_le_bytes()))
}

fn start(
    provider: &'static str,
    base_url: String,
    client_id: String,
    client_secret: Option<String>,
    redirect_uri: String,
) -> (String, String, String) {
    let verifier = token();
    let challenge = challenge(&verifier);
    let state = token();
    let mut map = pending_map().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, p| p.created.elapsed() < TTL);
    map.insert(
        state.clone(),
        Pending {
            provider,
            code_verifier: verifier.clone(),
            redirect_uri,
            created: Instant::now(),
            base_url: Some(base_url),
            client_id: Some(client_id),
            client_secret,
        },
    );
    (state, verifier, challenge)
}

/// Ambil dan hapus state sekali pakai. Error sengaja generik: tak membocorkan
/// state/code/token ke response.
fn take(state: &str, provider: &'static str) -> Result<Pending, ApiError> {
    let mut map = pending_map().lock().unwrap_or_else(|e| e.into_inner());
    let valid = map
        .get(state)
        .is_some_and(|p| p.provider == provider && p.created.elapsed() < TTL);
    if !valid {
        return Err(bad("invalid or expired state"));
    }
    map.remove(state).ok_or_else(|| bad("invalid or expired state"))
}

type Params = HashMap<String, String>;

fn qp(q: &Params, key: &str) -> Option<String> {
    q.get(key).cloned().filter(|s| !s.is_empty())
}

fn http_err(e: reqwest::Error) -> ApiError {
    match e.status() {
        Some(s) => ApiError::internal(format!("upstream returned {s}")),
        None => ApiError::internal("upstream unreachable"),
    }
}

async fn post_form(
    url: &str,
    form: &[(&str, String)],
    basic: Option<(&str, &str)>,
) -> Result<Value, ApiError> {
    let mut req = reqwest::Client::new()
        .post(url)
        .header("Accept", "application/json")
        .form(form);
    if let Some((user, pass)) = basic {
        req = req.basic_auth(user, Some(pass));
    }
    let res = req.send().await.map_err(http_err)?;
    if !res.status().is_success() {
        return Err(ApiError::internal(format!(
            "upstream returned {}",
            res.status()
        )));
    }
    res.json::<Value>()
        .await
        .map_err(|_| ApiError::internal("invalid upstream JSON"))
}

async fn get_json(url: &str, bearer: Option<&str>) -> Result<Value, ApiError> {
    let mut req = reqwest::Client::new()
        .get(url)
        .header("Accept", "application/json");
    if let Some(token) = bearer {
        req = req.bearer_auth(token);
    }
    let res = req.send().await.map_err(http_err)?;
    if !res.status().is_success() {
        return Err(ApiError::internal(format!(
            "upstream returned {}",
            res.status()
        )));
    }
    res.json::<Value>()
        .await
        .map_err(|_| ApiError::internal("invalid upstream JSON"))
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

async fn gitlab_authorize(Query(q): Query<Params>) -> Result<Response, ApiError> {
    // redirect_uri tidak ada di spesifikasi route; tetap diterima supaya
    // exchange bisa memakai nilai yang sama (parity generateAuthData 9router).
    let base = qp(&q, "baseUrl").unwrap_or_else(gitlab_base);
    let client_id = qp(&q, "clientId").unwrap_or_default();
    let client_secret = qp(&q, "clientSecret");
    let redirect = qp(&q, "redirectUri")
        .or_else(|| qp(&q, "redirect_uri"))
        .unwrap_or_else(|| DEFAULT_REDIRECT.into());
    let (state, _verifier, code_challenge) = start(
        "gitlab",
        base.clone(),
        client_id.clone(),
        client_secret,
        redirect.clone(),
    );
    let url = format!(
        "{}/oauth/authorize?client_id={}&redirect_uri={}&response_type=code&scope=api&state={}&code_challenge={}&code_challenge_method=S256",
        base.trim_end_matches('/'),
        pct(&client_id),
        pct(&redirect),
        pct(&state),
        pct(&code_challenge),
    );
    // Ponytail: `{url,state}` dipilih (bukan redirect 302) sesuai kontrak UI.
    Ok(ok(json!({ "url": url, "state": state })))
}

async fn gitlab_exchange(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let given_state = req_str(&body, "state")?;
    let code = req_str(&body, "code")?;
    let pending = take(&given_state, "gitlab")?;

    let base = opt_str(&body, "baseUrl")
        .or(pending.base_url.clone())
        .unwrap_or_else(gitlab_base);
    let client_id = opt_str(&body, "clientId")
        .or(pending.client_id.clone())
        .unwrap_or_default();
    let client_secret = opt_str(&body, "clientSecret")
        .or(pending.client_secret.clone())
        .unwrap_or_default();
    let redirect = opt_str(&body, "redirectUri").unwrap_or(pending.redirect_uri.clone());
    let base = base.trim_end_matches('/').to_owned();

    let mut form = vec![
        ("client_id", client_id.clone()),
        ("grant_type", "authorization_code".into()),
        ("code", code),
        ("redirect_uri", redirect),
        ("code_verifier", pending.code_verifier.clone()),
    ];
    if !client_secret.is_empty() {
        form.push(("client_secret", client_secret.clone()));
    }

    let tokens = post_form(&format!("{base}/oauth/token"), &form, None).await?;
    let access = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::internal("gitlab token response missing access_token"))?;
    let user = get_json(&format!("{base}/api/v4/user"), Some(access)).await?;

    let email = user
        .get("email")
        .and_then(Value::as_str)
        .or_else(|| user.get("public_email").and_then(Value::as_str))
        .map(str::to_owned);
    let name = str_field(&user, "name");
    let username = str_field(&user, "username");

    let mut data = json!({
        "accessToken": access,
        "refreshToken": str_field(&tokens, "refresh_token"),
        "expiresIn": tokens.get("expires_in").and_then(Value::as_u64).unwrap_or(0),
        "scope": str_field(&tokens, "scope"),
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("username".into(), json!(username));
        psd.insert("email".into(), json!(email.clone().unwrap_or_default()));
        psd.insert("name".into(), json!(name.clone()));
        psd.insert("baseUrl".into(), json!(base));
        psd.insert("clientId".into(), json!(client_id));
        psd.insert("clientSecret".into(), json!(client_secret));
        psd.insert("authKind".into(), json!("oauth"));
    }
    let conn = connection("gitlab", "oauth", data, Some(name), email);
    upsert(&state, conn.clone())?;
    Ok(ok(json!({ "connection": safe(&conn) })))
}

async fn iflow_authorize(Query(q): Query<Params>) -> Result<Response, ApiError> {
    let redirect = qp(&q, "redirectUri")
        .or_else(|| qp(&q, "redirect_uri"))
        .unwrap_or_else(|| "http://localhost:8080/callback".into());
    let client_id = qp(&q, "clientId").unwrap_or_else(|| IFLOW_CLIENT_ID.into());
    let base = iflow_base();
    let (state, _verifier, code_challenge) = start(
        "iflow",
        base.clone(),
        client_id.clone(),
        None,
        redirect.clone(),
    );
    let url = format!(
        "{}/oauth?loginMethod=phone&type=phone&redirect={}&state={}&client_id={}&code_challenge={}&code_challenge_method=S256",
        base.trim_end_matches('/'),
        pct(&redirect),
        pct(&state),
        pct(&client_id),
        pct(&code_challenge),
    );
    Ok(ok(json!({ "url": url, "state": state })))
}

async fn iflow_exchange(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let given_state = req_str(&body, "state")?;
    let code = req_str(&body, "code")?;
    let pending = take(&given_state, "iflow")?;

    let client_id = opt_str(&body, "clientId")
        .or(pending.client_id.clone())
        .unwrap_or_else(|| IFLOW_CLIENT_ID.into());
    let client_secret = opt_str(&body, "clientSecret")
        .or(pending.client_secret.clone())
        .unwrap_or_else(|| IFLOW_CLIENT_SECRET.into());
    let redirect = opt_str(&body, "redirectUri").unwrap_or(pending.redirect_uri.clone());
    let base = iflow_base().trim_end_matches('/').to_owned();

    let form = vec![
        ("grant_type", "authorization_code".into()),
        ("code", code),
        ("redirect_uri", redirect),
        ("client_id", client_id.clone()),
        ("client_secret", client_secret.clone()),
    ];
    let tokens = post_form(
        &format!("{base}/oauth/token"),
        &form,
        Some((&client_id, &client_secret)),
    )
    .await?;
    let access = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::internal("iflow token response missing access_token"))?;

    // getUserInfo wajib sukses dan mengembalikan apiKey (parity postExchange).
    let info = get_json(
        &format!("{base}/api/oauth/getUserInfo?accessToken={}", pct(access)),
        None,
    )
    .await?;
    if !info.get("success").and_then(Value::as_bool).unwrap_or(false) {
        return Err(ApiError::internal("iflow user info failed"));
    }
    let user = info.get("data").cloned().unwrap_or_else(|| json!({}));
    let api_key = str_field(&user, "apiKey");
    if api_key.trim().is_empty() {
        return Err(ApiError::internal("empty API key returned from iFlow"));
    }
    let email = {
        let e = str_field(&user, "email");
        if e.is_empty() {
            let p = str_field(&user, "phone");
            if p.is_empty() { None } else { Some(p) }
        } else {
            Some(e)
        }
    };
    let name = {
        let n = str_field(&user, "nickname");
        if n.is_empty() { str_field(&user, "name") } else { n }
    };

    let mut data = json!({
        "accessToken": access,
        "refreshToken": str_field(&tokens, "refresh_token"),
        "expiresIn": tokens.get("expires_in").and_then(Value::as_u64).unwrap_or(0),
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("apiKey".into(), json!(api_key));
        psd.insert("email".into(), json!(email.clone().unwrap_or_default()));
        psd.insert("nickname".into(), json!(name.clone()));
        psd.insert("baseUrl".into(), json!(base));
        psd.insert("clientId".into(), json!(client_id));
        psd.insert("clientSecret".into(), json!(client_secret));
        psd.insert("authKind".into(), json!("oauth"));
    }
    let conn = connection("iflow", "oauth", data, Some(name), email);
    upsert(&state, conn.clone())?;
    Ok(ok(json!({ "connection": safe(&conn) })))
}
