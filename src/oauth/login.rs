//! Login GitHub Copilot dan Gemini CLI dari dashboard.
//!
//! Bentuknya sama dengan CodeBuddy: `device-code` memberi halaman login, lalu dashboard bertanya
//! ke `poll` sampai koneksinya tersimpan. Token tidak pernah ditulis ke log.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use ambis_engine::registry::Registry;
use axum::extract::{Query, State};
use axum::http::{header::HOST, HeaderMap};
use axum::response::{Html, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::RequestBuilder;
use serde_json::{json, Value};

use super::common::{bad, connection, ok, psd_mut, req_str, safe, upsert};
use super::refresh::{copilot_token_request, google_client, patch};
use crate::{outbound, ApiError, Components, Connection};

const TTL: Duration = Duration::from_secs(15 * 60);
const TIMEOUT: Duration = Duration::from_secs(30);
const GOOGLE_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform \
    https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile";
const CODE_ASSIST: &str = "https://cloudcode-pa.googleapis.com/v1internal";

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/github/device-code", get(github_start))
        .route("/github/poll", post(github_poll))
        .route("/gemini-cli/device-code", get(gemini_start))
        .route("/gemini-cli/callback", get(gemini_callback))
        .route("/gemini-cli/poll", post(gemini_poll))
}

/// Login Gemini yang sedang ditunggu, menurut `state`-nya.
struct Login {
    started: Instant,
    redirect: String,
    /// Hasilnya, setelah Google mengembalikan pengguna ke sini.
    result: Option<Result<Value, String>>,
}

fn logins() -> MutexGuard<'static, HashMap<String, Login>> {
    static LOGINS: OnceLock<Mutex<HashMap<String, Login>>> = OnceLock::new();
    LOGINS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn target<'a>(state: &'a Components, url: &'a str) -> &'a str {
    state.tokens.endpoint.as_deref().unwrap_or(url)
}

/// Isi jawaban yang gagal tidak ikut ke pesan error karena bisa memuat token.
async fn answer(state: &Components, request: RequestBuilder) -> Result<Value, ApiError> {
    let snap = state.loader.snapshot();
    let blank = connection("login", "oauth", json!({}), None, None);
    let request = request.timeout(TIMEOUT).header("Accept", "application/json");
    let response = outbound::send(&snap, &blank, request)
        .await
        .map_err(|_| ApiError::internal("server login tidak bisa dihubungi"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(ApiError::internal(format!("server login menjawab HTTP {}", status.as_u16())));
    }
    response.json().await.map_err(|_| ApiError::internal("jawaban server login bukan JSON"))
}

fn fatal(message: impl Into<String>) -> Response {
    ok(json!({ "success": false, "pending": false, "fatal": true, "error": message.into() }))
}

fn pending(interval: Option<u64>) -> Response {
    ok(json!({ "success": false, "pending": true, "error": "authorization_pending", "interval": interval }))
}

fn github_client() -> &'static str {
    Registry::global().get("github").and_then(|p| text(&p.oauth, "clientId")).unwrap_or("Iv1.b507a08c87ecfe98")
}

async fn github_start(State(state): State<Arc<Components>>) -> Result<Response, ApiError> {
    let request = outbound::client()
        .post(target(&state, "https://github.com/login/device/code"))
        .form(&[("client_id", github_client()), ("scope", "read:user")]);
    let answer = answer(&state, request).await?;
    let field = |key: &str| {
        text(&answer, key).ok_or_else(|| ApiError::internal("GitHub tidak mengirim kode login"))
    };
    let (device, code, page) = (field("device_code")?, field("user_code")?, field("verification_uri")?);
    Ok(ok(json!({
        "state": device,
        "device_code": device,
        "user_code": code,
        "authUrl": page,
        "verification_uri": page,
        "interval": answer["interval"],
        "expires_in": answer["expires_in"],
    })))
}

async fn github_poll(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let device = req_str(&body, "deviceCode")?;
    let request = outbound::client()
        .post(target(&state, "https://github.com/login/oauth/access_token"))
        .form(&[
            ("client_id", github_client()),
            ("device_code", device.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ]);
    let tokens = answer(&state, request).await?;
    let mut data = match (patch(&tokens), text(&tokens, "error")) {
        (Ok(data), _) => data,
        (Err(_), Some("authorization_pending" | "slow_down")) => {
            return Ok(pending(tokens["interval"].as_u64()));
        }
        (Err(_), Some("access_denied")) => return Ok(fatal("Login ditolak di halaman GitHub.")),
        (Err(_), Some("expired_token")) => return Ok(fatal("Kode login sudah kedaluwarsa. Mulai lagi.")),
        (Err(_), _) => return Ok(fatal("GitHub menolak kode login ini. Mulai lagi.")),
    };
    let access = data["accessToken"].as_str().unwrap_or("").to_string();
    let endpoint = state.tokens.endpoint.as_deref();
    let copilot = match answer(&state, copilot_token_request(endpoint, &access)).await {
        Ok(copilot) if text(&copilot, "token").is_some() => copilot,
        _ => return Ok(fatal("Akun GitHub ini tidak punya akses ke Copilot.")),
    };
    let request = outbound::client()
        .get(target(&state, "https://api.github.com/user"))
        .bearer_auth(&access)
        .header("User-Agent", "GitHubCopilotChat/0.38.0");
    // Profil hanya untuk nama koneksi; login tetap berhasil tanpanya.
    let user = answer(&state, request).await.unwrap_or(Value::Null);
    let login = text(&user, "login").map(str::to_string);
    let email = text(&user, "email").map(str::to_string);
    let specific = psd_mut(&mut data);
    specific.insert("copilotToken".into(), copilot["token"].clone());
    specific.insert("copilotTokenExpiresAt".into(), copilot["expires_at"].clone());
    for (key, field) in [("githubUserId", "id"), ("githubLogin", "login"), ("githubName", "name"), ("githubEmail", "email")] {
        specific.insert(key.into(), user[field].clone());
    }
    // GitHub sering menyembunyikan email; nama akun tetap membedakan koneksinya.
    let identity = email.or_else(|| login.clone());
    let conn = connection("github", "oauth", data, login, identity);
    upsert(&state, conn.clone())?;
    Ok(ok(json!({ "success": true, "connection": safe(&conn) })))
}

fn google(state: &Components) -> Result<(String, String), String> {
    if state.tokens.endpoint.is_some() {
        return Ok(("client-tes".into(), "rahasia-tes".into()));
    }
    let blank = connection("gemini-cli", "oauth", json!({}), None, None);
    google_client(&blank).unwrap_or(Err("client OAuth Google tidak dikenal")).map_err(str::to_string)
}

async fn gemini_start(State(state): State<Arc<Components>>, headers: HeaderMap) -> Result<Response, ApiError> {
    let (client, _) = google(&state).map_err(bad)?;
    let host = headers.get(HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    // Google hanya mau mengembalikan aplikasi desktop ke komputer yang sama.
    if !["localhost", "127.0.0.1"].contains(&host.split(':').next().unwrap_or("")) {
        return Err(bad("Buka dashboard lewat http://localhost untuk login Gemini CLI"));
    }
    let redirect = format!("http://{host}/api/oauth/gemini-cli/callback");
    let key = super::authorize::token();
    let url = reqwest::Url::parse_with_params(
        "https://accounts.google.com/o/oauth2/v2/auth",
        &[
            ("client_id", client.as_str()),
            ("response_type", "code"),
            ("redirect_uri", &redirect),
            ("scope", GOOGLE_SCOPES),
            ("state", &key),
            ("access_type", "offline"),
            ("prompt", "consent"),
        ],
    )
    .map_err(|_| ApiError::internal("alamat login Google tidak valid"))?;
    let mut logins = logins();
    logins.retain(|_, login| login.started.elapsed() < TTL);
    logins.insert(key.clone(), Login { started: Instant::now(), redirect, result: None });
    Ok(ok(json!({ "state": key, "device_code": key, "authUrl": url.as_str(), "verification_uri": url.as_str() })))
}

async fn gemini_callback(
    State(state): State<Arc<Components>>,
    Query(query): Query<HashMap<String, String>>,
) -> Html<String> {
    let page = |title: &str, message: &str| {
        Html(format!(
            "<!doctype html><meta charset=\"utf-8\"><title>{title}</title>\
             <body style=\"font-family:system-ui;margin:15vh auto;max-width:28rem;text-align:center\">\
             <h1>{title}</h1><p>{message}</p>"
        ))
    };
    let key = query.get("state").cloned().unwrap_or_default();
    // Kosongkan alamat kembalinya, supaya satu login hanya bisa ditukar sekali.
    let redirect = logins()
        .get_mut(&key)
        .filter(|login| login.started.elapsed() < TTL && login.result.is_none())
        .map(|login| std::mem::take(&mut login.redirect))
        .filter(|redirect| !redirect.is_empty());
    let Some(redirect) = redirect else {
        return page("Login tidak dikenal", "Mulai lagi login dari dashboard AmbisRouter.");
    };
    let result = match query.get("code") {
        Some(code) => gemini_exchange(&state, code, &redirect).await,
        None => Err("Login dibatalkan di halaman Google.".to_string()),
    };
    let done = result.is_ok();
    if let Some(login) = logins().get_mut(&key) {
        login.result = Some(result);
    }
    if done {
        page("Login berhasil", "Tab ini boleh ditutup. Kembali ke dashboard AmbisRouter.")
    } else {
        page("Login gagal", "Kembali ke dashboard AmbisRouter untuk melihat penyebabnya.")
    }
}

async fn gemini_poll(Json(body): Json<Value>) -> Result<Response, ApiError> {
    let key = req_str(&body, "deviceCode")?;
    let mut logins = logins();
    let Some(login) = logins.get(&key).filter(|login| login.started.elapsed() < TTL) else {
        return Ok(fatal("Login sudah kedaluwarsa. Mulai lagi."));
    };
    if login.result.is_none() {
        return Ok(pending(None));
    }
    let result = logins.remove(&key).and_then(|login| login.result);
    Ok(match result {
        Some(Ok(conn)) => ok(json!({ "success": true, "connection": conn })),
        Some(Err(message)) => fatal(message),
        None => pending(None),
    })
}

async fn gemini_exchange(state: &Arc<Components>, code: &str, redirect: &str) -> Result<Value, String> {
    let (client, secret) = google(state)?;
    let request = outbound::client().post(target(state, "https://oauth2.googleapis.com/token")).form(&[
        ("grant_type", "authorization_code"),
        ("client_id", client.as_str()),
        ("client_secret", secret.as_str()),
        ("code", code),
        ("redirect_uri", redirect),
    ]);
    let tokens = answer(state, request).await.map_err(|_| "Google menolak kode login.")?;
    let mut data = patch(&tokens).map_err(|_| "Google tidak mengirim token.")?;
    let access = data["accessToken"].as_str().unwrap_or("").to_string();
    let request = outbound::client()
        .get(target(state, "https://www.googleapis.com/oauth2/v1/userinfo?alt=json"))
        .bearer_auth(&access);
    let user = answer(state, request).await.unwrap_or(Value::Null);
    let project = gemini_project(state, &access).await.ok_or(
        "Google tidak memberi proyek Gemini Code Assist untuk akun ini. \
         Jalankan Gemini CLI sekali dengan akun yang sama, lalu login lagi di sini.",
    )?;
    data["projectId"] = json!(project);
    psd_mut(&mut data).insert("projectId".into(), json!(project));
    let email = text(&user, "email").map(str::to_string);
    let conn: Connection = connection("gemini-cli", "oauth", data, email.clone(), email);
    upsert(state, conn.clone()).map_err(|_| "Koneksi gagal disimpan.")?;
    Ok(safe(&conn))
}

/// Proyek Code Assist akun ini; akun yang belum pernah memakainya didaftarkan dulu.
async fn gemini_project(state: &Components, access: &str) -> Option<String> {
    let metadata = json!({ "ideType": "IDE_UNSPECIFIED", "platform": "PLATFORM_UNSPECIFIED", "pluginType": "GEMINI" });
    let ask = |method: &str, body: Value| {
        let url = format!("{CODE_ASSIST}:{method}");
        let request = outbound::client().post(target(state, &url)).bearer_auth(access).json(&body);
        async move { answer(state, request).await.ok() }
    };
    let project = |answer: &Value| {
        let field = &answer["cloudaicompanionProject"];
        field.as_str().or(field["id"].as_str()).map(str::trim).filter(|id| !id.is_empty()).map(str::to_string)
    };
    let known = ask("loadCodeAssist", json!({ "metadata": metadata })).await?;
    if let Some(id) = project(&known) {
        return Some(id);
    }
    let tiers = known["allowedTiers"].as_array();
    let tier = tiers
        .and_then(|tiers| tiers.iter().find(|tier| tier["isDefault"] == true))
        .and_then(|tier| text(tier, "id"))
        .unwrap_or("free-tier");
    for _ in 0..5 {
        let answer = ask("onboardUser", json!({ "tierId": tier, "metadata": metadata })).await?;
        if answer["done"] == true {
            return project(&answer["response"]);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    None
}
