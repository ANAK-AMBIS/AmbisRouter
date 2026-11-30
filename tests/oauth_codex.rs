//! Integrasi ringan untuk flow Codex (authorization code + local callback proxy).
//! Mock server lokal, tanpa jaringan nyata. Tidak menjalankan test penuh repo.

use ambis_router::oauth::codex;
use ambis_router::{BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore};
use axum::extract::{Form, State};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use reqwest::redirect::Policy;
use serde_json::{json, Value};
use sha2::Digest;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);

fn env_guard(values: &[(&'static str, String)]) -> EnvGuard {
    let mut saved = Vec::new();
    for (key, value) in values {
        saved.push((*key, std::env::var_os(key)));
        std::env::set_var(key, value);
    }
    EnvGuard(saved)
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, old) in &self.0 {
            match old {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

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

fn temp_usage(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-oauth-codex-{tag}-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn spawn_oauth(store: Arc<MemStore>) -> String {
    let components = Components::with_config(store, temp_usage("api"));
    let app = Router::new()
        .nest("/api/oauth", codex::router())
        .with_state(Arc::new(components));
    serve(app).await
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

fn query_value(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key {
            Some(v.to_owned())
        } else {
            None
        }
    })
}

fn jwt(payload: Value) -> String {
    format!(
        "h.{}.s",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string())
    )
}

#[derive(Default)]
struct TokenMock {
    form: Mutex<HashMap<String, String>>,
}

async fn token_handler(
    State(mock): State<Arc<TokenMock>>,
    Form(form): Form<HashMap<String, String>>,
) -> Json<Value> {
    *mock.form.lock().unwrap() = form;
    Json(json!({
        "access_token": jwt(json!({
            "sub": "access-sub",
            "https://api.openai.com/profile": { "email": "access@example.com" },
        })),
        "refresh_token": "cx-refresh",
        "id_token": jwt(json!({
            "email": "user@example.com",
            "https://api.openai.com/profile": { "email": "profile@example.com" },
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-1",
                "chatgpt_plan_type": "plus",
            },
        })),
        "expires_in": 3600,
    }))
}

async fn spawn_token_mock() -> (String, Arc<TokenMock>) {
    let mock = Arc::new(TokenMock::default());
    let app = Router::new()
        .route("/oauth/token", post(token_handler))
        .with_state(mock.clone());
    (serve(app).await, mock)
}

#[tokio::test]
async fn authorize_builds_url_with_pkce_and_extra_params() {
    let _guard = env_lock();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let body: Value = reqwest::Client::new()
        .get(format!("{base}/api/oauth/codex/authorize"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    let url = body["authUrl"].as_str().unwrap();
    assert!(url.starts_with("https://auth.openai.com/oauth/authorize?"));
    assert_eq!(
        query_value(url, "client_id").as_deref(),
        Some("app_EMoamEEZ73f0CkXaXp7hrann")
    );
    assert_eq!(
        query_value(url, "redirect_uri").as_deref(),
        Some("http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback")
    );
    assert_eq!(query_value(url, "response_type").as_deref(), Some("code"));
    assert_eq!(
        query_value(url, "scope").as_deref(),
        Some("openid%20profile%20email%20offline_access")
    );
    assert_eq!(
        query_value(url, "state").as_deref(),
        Some(body["state"].as_str().unwrap())
    );
    assert_eq!(
        query_value(url, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert_eq!(
        query_value(url, "id_token_add_organizations").as_deref(),
        Some("true")
    );
    assert_eq!(
        query_value(url, "codex_cli_simplified_flow").as_deref(),
        Some("true")
    );
    assert_eq!(query_value(url, "originator").as_deref(), Some("codex_cli_rs"));

    let verifier = body["codeVerifier"].as_str().unwrap();
    let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    assert_eq!(query_value(url, "code_challenge").as_deref(), Some(expected.as_str()));
    assert_eq!(body["codeChallenge"].as_str(), Some(expected.as_str()));
    assert_eq!(body["redirectUri"], "http://localhost:1455/auth/callback");
    assert_eq!(body["flowType"], "authorization_code_pkce");
    assert_eq!(body["fixedPort"], 1455);
    assert_eq!(body["callbackPath"], "/auth/callback");
}

#[tokio::test]
async fn exchange_saves_connection_and_scrubs_secrets() {
    let _guard = env_lock();
    let (upstream, mock) = spawn_token_mock().await;
    let _env = env_guard(&[("OAUTH_CODEX_TOKEN_URL", format!("{upstream}/oauth/token"))]);
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let res = client
        .post(format!("{base}/api/oauth/codex/exchange"))
        .json(&json!({
            "code": "cx-code",
            "redirectUri": "http://localhost:1455/auth/callback",
            "codeVerifier": "cx-verifier",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["success"], true);
    let conn = &body["connection"];
    assert_eq!(conn["provider"], "codex");
    assert_eq!(conn["auth_type"], "oauth");
    assert_eq!(conn["email"], "user@example.com");
    assert!(conn["data"]["expiresAt"].as_str().is_some());
    assert!(conn["data"]["lastRefreshAt"].as_str().is_some());
    let psd = &conn["data"]["providerSpecificData"];
    assert_eq!(psd["authMethod"], "oauth");
    assert_eq!(psd["chatgptAccountId"], "acct-1");
    assert_eq!(psd["chatgptPlanType"], "plus");
    let rendered = body.to_string();
    assert!(!rendered.contains("cx-refresh"));
    assert!(!rendered.contains("h."));
    assert!(conn["data"].get("accessToken").is_none());
    assert!(conn["data"].get("refreshToken").is_none());
    assert!(conn["data"].get("idToken").is_none());

    let form = mock.form.lock().unwrap();
    assert_eq!(form.get("grant_type").map(String::as_str), Some("authorization_code"));
    assert_eq!(
        form.get("client_id").map(String::as_str),
        Some("app_EMoamEEZ73f0CkXaXp7hrann")
    );
    assert_eq!(form.get("code").map(String::as_str), Some("cx-code"));
    assert_eq!(
        form.get("redirect_uri").map(String::as_str),
        Some("http://localhost:1455/auth/callback")
    );
    assert_eq!(form.get("code_verifier").map(String::as_str), Some("cx-verifier"));
    drop(form);

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    let stored = &snap.connections[0];
    assert_eq!(stored.provider, "codex");
    assert_eq!(stored.auth_type, "oauth");
    assert_eq!(stored.email.as_deref(), Some("user@example.com"));
    assert_eq!(stored.string("accessToken").as_deref().map(|s| s.starts_with("h.")), Some(true));
    assert_eq!(stored.string("refreshToken").as_deref(), Some("cx-refresh"));
}

#[tokio::test]
async fn exchange_missing_fields_returns_400() {
    let _guard = env_lock();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();
    for body in [
        json!({}),
        json!({ "code": "cx-code" }),
        json!({ "code": "cx-code", "redirectUri": "http://localhost:1455/auth/callback" }),
    ] {
        let res = client
            .post(format!("{base}/api/oauth/codex/exchange"))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400);
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    assert!(store.load().unwrap().connections.is_empty());
}

#[tokio::test]
async fn start_proxy_server_side_callback_then_poll_done() {
    let _guard = env_lock();
    let (upstream, _mock) = spawn_token_mock().await;
    let port = free_port();
    let _env = env_guard(&[
        ("OAUTH_CODEX_PROXY_PORT", port.to_string()),
        ("OAUTH_CODEX_TOKEN_URL", format!("{upstream}/oauth/token")),
    ]);
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let missing = client
        .get(format!("{base}/api/oauth/codex/poll-status"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 400);
    assert_eq!(
        missing.json::<Value>().await.unwrap(),
        json!({ "error": "Missing state" })
    );

    let started: Value = client
        .get(format!(
            "{base}/api/oauth/codex/start-proxy?app_port=3000&state=s-1&code_verifier=v-1&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(started["success"], true);
    assert_eq!(started["serverSide"], true);

    let callback = client
        .get(format!(
            "http://127.0.0.1:{port}/auth/callback?code=c-1&state=s-1"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(callback.status(), 200);
    let html = callback.text().await.unwrap();
    assert!(html.contains("Authentication Successful"));

    let status: Value = client
        .get(format!("{base}/api/oauth/codex/poll-status?state=s-1"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["status"], "done");
    assert_eq!(status["email"], "user@example.com");
    assert!(status["connectionId"].as_str().is_some());

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    assert_eq!(snap.connections[0].provider, "codex");
    assert_eq!(snap.connections[0].email.as_deref(), Some("user@example.com"));
}

#[tokio::test]
async fn start_proxy_fallback_redirects_to_app_port() {
    let _guard = env_lock();
    let port = free_port();
    let _env = env_guard(&[("OAUTH_CODEX_PROXY_PORT", port.to_string())]);
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::builder().redirect(Policy::none()).build().unwrap();

    let started: Value = client
        .get(format!("{base}/api/oauth/codex/start-proxy?app_port=4321"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(started["success"], true);
    assert_eq!(started["serverSide"], false);

    let callback = client
        .get(format!(
            "http://127.0.0.1:{port}/callback?code=c-2&state=unknown&x=1"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(callback.status(), 302);
    assert_eq!(
        callback.headers()["location"],
        "http://localhost:4321/callback?code=c-2&state=unknown&x=1"
    );

    let status: Value = client
        .get(format!("{base}/api/oauth/codex/poll-status?state=unknown"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["status"], "pending");
    assert!(store.load().unwrap().connections.is_empty());
}
