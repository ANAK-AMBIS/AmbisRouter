//! Integrasi ringan untuk flow authorization-code GitLab + iFlow.
//! Mock server lokal, tanpa jaringan nyata. Tidak menjalankan test penuh repo.

use ambis_router::oauth::authorize;
use ambis_router::{BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore};
use axum::extract::{Form, State};
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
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
        "ambis-oauth-{tag}-{}-{nanos}.jsonl",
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
    let components = Components::with_config(store, temp_usage("oauth"));
    let app = Router::new()
        .nest("/api/oauth", authorize::router())
        .with_state(Arc::new(components));
    serve(app).await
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

fn challenge_of(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[derive(Default)]
struct GitlabMock {
    form: Mutex<HashMap<String, String>>,
    bearer: Mutex<Option<String>>,
}

async fn gitlab_token(
    State(mock): State<Arc<GitlabMock>>,
    Form(form): Form<HashMap<String, String>>,
) -> Json<Value> {
    *mock.form.lock().unwrap() = form;
    Json(json!({
        "access_token": "gl-token",
        "refresh_token": "gl-refresh",
        "expires_in": 3600,
        "scope": "api",
    }))
}

async fn gitlab_user(
    State(mock): State<Arc<GitlabMock>>,
    headers: HeaderMap,
) -> Json<Value> {
    *mock.bearer.lock().unwrap() = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    Json(json!({
        "username": "gluser",
        "email": "gl@example.com",
        "name": "GitLab User",
    }))
}

async fn spawn_gitlab_mock(mock: Arc<GitlabMock>) -> String {
    let app = Router::new()
        .route("/oauth/token", post(gitlab_token))
        .route("/api/v4/user", get(gitlab_user))
        .with_state(mock);
    serve(app).await
}

#[tokio::test]
async fn gitlab_authorize_builds_url_with_pkce() {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let client = reqwest::Client::new();

    let res = client
        .get(format!("{base}/api/oauth/gitlab/authorize"))
        .query(&[
            ("baseUrl", "https://gitlab.example.com"),
            ("clientId", "cid-1"),
            ("clientSecret", "secret-1"),
            ("redirectUri", "http://localhost:3000/callback"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();

    let state = body["state"].as_str().unwrap().to_owned();
    let url = body["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("https://gitlab.example.com/oauth/authorize?"));
    assert_eq!(query_value(&url, "client_id").as_deref(), Some("cid-1"));
    assert_eq!(
        query_value(&url, "redirect_uri").as_deref(),
        Some("http%3A%2F%2Flocalhost%3A3000%2Fcallback")
    );
    assert_eq!(query_value(&url, "response_type").as_deref(), Some("code"));
    assert_eq!(query_value(&url, "scope").as_deref(), Some("api"));
    assert_eq!(query_value(&url, "state").as_deref(), Some(state.as_str()));
    assert_eq!(
        query_value(&url, "code_challenge_method").as_deref(),
        Some("S256")
    );
    let challenge = query_value(&url, "code_challenge").unwrap();
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(&challenge)
        .unwrap();
    assert_eq!(raw.len(), 32);
}

#[tokio::test]
async fn gitlab_exchange_saves_oauth_connection() {
    let _guard = env_lock();
    let mock = Arc::new(GitlabMock::default());
    let upstream = spawn_gitlab_mock(mock.clone()).await;
    std::env::set_var("OAUTH_GITLAB_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let auth: Value = client
        .get(format!("{base}/api/oauth/gitlab/authorize"))
        .query(&[
            ("baseUrl", upstream.as_str()),
            ("clientId", "cid-2"),
            ("clientSecret", "secret-2"),
            ("redirectUri", "http://localhost:3000/cb"),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let state = auth["state"].as_str().unwrap().to_owned();
    let challenge = query_value(auth["url"].as_str().unwrap(), "code_challenge").unwrap();

    let res = client
        .post(format!("{base}/api/oauth/gitlab/exchange"))
        .json(&json!({
            "baseUrl": upstream,
            "clientId": "cid-2",
            "clientSecret": "secret-2",
            "code": "gl-code",
            "state": state,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["connection"]["provider"], "gitlab");
    assert_eq!(body["connection"]["auth_type"], "oauth");
    // secret tidak boleh bocor lewat response.
    assert!(body["connection"]["data"].get("accessToken").is_none());
    assert!(body["connection"]["data"]["providerSpecificData"]
        .get("clientSecret")
        .is_none());

    let form = mock.form.lock().unwrap();
    assert_eq!(form.get("code").map(String::as_str), Some("gl-code"));
    assert_eq!(form.get("client_id").map(String::as_str), Some("cid-2"));
    assert_eq!(
        form.get("redirect_uri").map(String::as_str),
        Some("http://localhost:3000/cb")
    );
    let verifier = form.get("code_verifier").unwrap().clone();
    drop(form);
    assert_eq!(challenge_of(&verifier), challenge);
    assert_eq!(
        mock.bearer.lock().unwrap().as_deref(),
        Some("Bearer gl-token")
    );

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    let conn = &snap.connections[0];
    assert_eq!(conn.provider, "gitlab");
    assert_eq!(conn.auth_type, "oauth");
    assert_eq!(conn.email.as_deref(), Some("gl@example.com"));
    assert_eq!(conn.name.as_deref(), Some("GitLab User"));
    assert_eq!(conn.string("accessToken").as_deref(), Some("gl-token"));
    let psd = conn.object("providerSpecificData").unwrap();
    assert_eq!(psd["username"], "gluser");
    assert_eq!(psd["email"], "gl@example.com");
    assert_eq!(psd["name"], "GitLab User");
    assert_eq!(psd["clientId"], "cid-2");
    assert_eq!(psd["clientSecret"], "secret-2");
    assert_eq!(psd["authKind"], "oauth");
    assert_eq!(psd["baseUrl"], upstream.trim_end_matches('/'));

    std::env::remove_var("OAUTH_GITLAB_BASE_URL");
}

#[tokio::test]
async fn gitlab_exchange_rejects_unknown_state() {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;

    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/gitlab/exchange"))
        .json(&json!({
            "baseUrl": "https://gitlab.example.com",
            "clientId": "cid-3",
            "clientSecret": "secret-3",
            "code": "gl-code",
            "state": "state-yang-tidak-pernah-dibuat",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "invalid or expired state");
    assert!(store.load().unwrap().connections.is_empty());
}

#[derive(Default)]
struct IFlowMock {
    form: Mutex<HashMap<String, String>>,
    basic: Mutex<Option<String>>,
    info_token: Mutex<Option<String>>,
}

async fn iflow_token(
    State(mock): State<Arc<IFlowMock>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Json<Value> {
    *mock.form.lock().unwrap() = form;
    *mock.basic.lock().unwrap() = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    Json(json!({
        "access_token": "if-token",
        "refresh_token": "if-refresh",
        "expires_in": 7200,
    }))
}

async fn iflow_user_info(State(mock): State<Arc<IFlowMock>>, uri: axum::http::Uri) -> Json<Value> {
    *mock.info_token.lock().unwrap() = query_value(&uri.to_string(), "accessToken");
    Json(json!({
        "success": true,
        "data": {
            "apiKey": "if-api-key",
            "email": "if@example.com",
            "nickname": "iFlow User",
        }
    }))
}

async fn spawn_iflow_mock(mock: Arc<IFlowMock>) -> String {
    let app = Router::new()
        .route("/oauth/token", post(iflow_token))
        .route("/api/oauth/getUserInfo", get(iflow_user_info))
        .with_state(mock);
    serve(app).await
}

#[tokio::test]
async fn iflow_exchange_saves_connection_with_api_key() {
    let _guard = env_lock();
    let mock = Arc::new(IFlowMock::default());
    let upstream = spawn_iflow_mock(mock.clone()).await;
    std::env::set_var("OAUTH_IFLOW_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let auth: Value = client
        .get(format!("{base}/api/oauth/iflow/authorize"))
        .query(&[
            ("clientId", "if-cid"),
            ("redirectUri", "http://localhost:4000/cb"),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let state = auth["state"].as_str().unwrap().to_owned();
    let url = auth["url"].as_str().unwrap();
    assert!(url.contains("loginMethod=phone"));
    assert!(url.contains("type=phone"));
    assert_eq!(query_value(url, "state").as_deref(), Some(state.as_str()));
    assert_eq!(query_value(url, "client_id").as_deref(), Some("if-cid"));

    let res = client
        .post(format!("{base}/api/oauth/iflow/exchange"))
        .json(&json!({
            "code": "if-code",
            "state": state,
            "clientId": "if-cid",
            "clientSecret": "if-secret",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["connection"]["provider"], "iflow");
    assert!(body["connection"]["data"]["providerSpecificData"]
        .get("apiKey")
        .is_none());

    let form = mock.form.lock().unwrap();
    assert_eq!(form.get("code").map(String::as_str), Some("if-code"));
    assert_eq!(form.get("client_id").map(String::as_str), Some("if-cid"));
    assert_eq!(form.get("client_secret").map(String::as_str), Some("if-secret"));
    drop(form);
    assert!(mock.basic.lock().unwrap().as_deref().is_some_and(|h| h.starts_with("Basic ")));
    assert_eq!(mock.info_token.lock().unwrap().as_deref(), Some("if-token"));

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    let conn = &snap.connections[0];
    assert_eq!(conn.auth_type, "oauth");
    assert_eq!(conn.email.as_deref(), Some("if@example.com"));
    assert_eq!(conn.name.as_deref(), Some("iFlow User"));
    assert_eq!(conn.string("accessToken").as_deref(), Some("if-token"));
    let psd = conn.object("providerSpecificData").unwrap();
    assert_eq!(psd["apiKey"], "if-api-key");
    assert_eq!(psd["authKind"], "oauth");

    std::env::remove_var("OAUTH_IFLOW_BASE_URL");
}
