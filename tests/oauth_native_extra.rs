//! Integrasi ringan native OAuth xai/trae/windsurf/zed. Mock lokal, env base URL,
//! tanpa jaringan nyata dan tanpa `cargo test` seluruh repo.

use ambis_router::oauth::native_extra;
use ambis_router::{BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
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
        "ambis-oauth-native-{tag}-{}-{nanos}.jsonl",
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
        .nest("/api/oauth", native_extra::router())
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

fn jwt(email: &str) -> String {
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = enc.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = enc.encode(format!(r#"{{"email":"{email}","sub":"u-1"}}"#));
    format!("{header}.{payload}.SIG_SECRET_SHOULD_NOT_ECHO")
}

// ---------------------------------------------------------------- xai

async fn spawn_xai_mock(calls: Arc<AtomicUsize>) -> String {
    let discovery = || async {
        Json(json!({
            "authorization_endpoint": "http://auth.local/oauth2/authorize",
            "token_endpoint": "http://auth.local/oauth2/token",
        }))
    };
    let token = move || {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Json(json!({
                "access_token": "xai-access-secret",
                "refresh_token": "xai-refresh-secret",
                "id_token": jwt("xai@example.com"),
                "expires_in": 3600,
                "scope": "openid",
            }))
        }
    };
    let app = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/oauth2/token", post(token));
    serve(app).await
}

#[tokio::test]
async fn xai_authorize_and_exchange_hides_tokens() {
    let _guard = env_lock();
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = spawn_xai_mock(calls.clone()).await;
    std::env::set_var("OAUTH_XAI_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let auth: Value = client
        .get(format!("{base}/api/oauth/xai/authorize"))
        .query(&[("redirect_uri", "http://localhost:3000/cb")])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let state = auth["state"].as_str().unwrap().to_owned();
    let url = auth["url"].as_str().unwrap();
    assert!(url.starts_with("http://auth.local/oauth2/authorize?"));
    assert_eq!(
        query_value(url, "client_id").as_deref(),
        Some("b1a00492-073a-47ea-816f-4c329264a828")
    );
    assert_eq!(query_value(url, "state").as_deref(), Some(state.as_str()));
    assert_eq!(query_value(url, "code_challenge_method").as_deref(), Some("S256"));
    let challenge = query_value(url, "code_challenge").unwrap();
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(&challenge)
        .unwrap();
    assert_eq!(raw.len(), 32);

    let res = client
        .post(format!("{base}/api/oauth/xai/exchange"))
        .json(&json!({ "code": "xai-code", "state": state }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    for secret in ["xai-access-secret", "xai-refresh-secret", "SIG_SECRET_SHOULD_NOT_ECHO"] {
        assert!(!raw.contains(secret), "secret bocor: {raw}");
    }
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["connection"]["provider"], "xai");
    assert_eq!(body["connection"]["authType"], "oauth");
    assert!(body["connection"]["data"].get("accessToken").is_none());
    assert!(body["connection"]["data"].get("refreshToken").is_none());
    assert!(body["connection"]["data"]["providerSpecificData"]
        .get("idToken")
        .is_none());

    let snap = store.load().unwrap();
    let conn = &snap.connections[0];
    assert_eq!(conn.provider, "xai");
    assert_eq!(conn.string("accessToken").as_deref(), Some("xai-access-secret"));
    assert_eq!(conn.email.as_deref(), Some("xai@example.com"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    std::env::remove_var("OAUTH_XAI_BASE_URL");
}

#[tokio::test]
async fn xai_exchange_rejects_empty_payload() {
    let _guard = env_lock();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/xai/exchange"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(res.json::<Value>().await.unwrap()["error"].is_string());
}

// ---------------------------------------------------------------- trae

#[derive(Default)]
struct TraeMock {
    exchange: Mutex<Value>,
}

async fn trae_guidance() -> Json<Value> {
    Json(json!({ "Result": { "LoginHost": "api.trae.test" } }))
}

async fn trae_exchange(State(mock): State<Arc<TraeMock>>, Json(body): Json<Value>) -> Json<Value> {
    *mock.exchange.lock().unwrap() = body;
    Json(json!({
        "Result": {
            "AccessToken": "trae-access-secret",
            "RefreshToken": "trae-refresh-secret",
            "ExpiresAt": "4102444800",
        }
    }))
}

async fn trae_user_info() -> Json<Value> {
    Json(json!({
        "Result": {
            "NonPlainTextEmail": "trae@example.com",
            "ScreenName": "Trae User",
            "AIRegion": "SG",
            "Region": "SG",
            "TenantID": "tenant-1",
            "UserID": "u-trae",
        }
    }))
}

async fn spawn_trae_mock() -> (String, Arc<TraeMock>) {
    let mock = Arc::new(TraeMock::default());
    let app = Router::new()
        .route(
            "/cloudide/api/v3/trae/GetLoginGuidance",
            post(trae_guidance),
        )
        .route(
            "/cloudide/api/v3/trae/oauth/ExchangeToken",
            post(trae_exchange),
        )
        .route("/cloudide/api/v3/trae/GetUserInfo", post(trae_user_info))
        .with_state(mock.clone());
    (serve(app).await, mock)
}

#[tokio::test]
async fn trae_authorize_and_exchange_hides_tokens() {
    let _guard = env_lock();
    let (upstream, mock) = spawn_trae_mock().await;
    std::env::set_var("OAUTH_TRAE_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let auth: Value = client
        .get(format!("{base}/api/oauth/trae/authorize"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let state = auth["state"].as_str().unwrap().to_owned();
    let url = auth["url"].as_str().unwrap();
    assert!(url.starts_with("https://api.trae.test/authorization?"));
    assert_eq!(
        query_value(url, "login_trace_id").as_deref(),
        Some(state.as_str())
    );

    let callback = format!(
        "http://127.0.0.1/callback?isRedirect=true&refreshToken=refresh-from-cb&loginHost=evil.example.com&x-cloudide-token=cloud-secret&state={state}"
    );
    let res = client
        .post(format!("{base}/api/oauth/trae/exchange"))
        .json(&json!({ "code": callback, "state": state }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    for secret in ["trae-access-secret", "refresh-from-cb", "cloud-secret"] {
        assert!(!raw.contains(secret), "secret bocor: {raw}");
    }
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["connection"]["provider"], "trae");
    assert_eq!(body["connection"]["authType"], "oauth");
    assert_eq!(body["connection"]["email"], "trae@example.com");
    assert!(body["connection"]["data"].get("accessToken").is_none());
    assert!(body["connection"]["data"].get("refreshToken").is_none());

    assert_eq!(
        mock.exchange.lock().unwrap()["RefreshToken"],
        json!("refresh-from-cb")
    );
    let snap = store.load().unwrap();
    let conn = &snap.connections[0];
    assert_eq!(conn.string("accessToken").as_deref(), Some("trae-access-secret"));
    let psd = conn.object("providerSpecificData").unwrap();
    assert_eq!(psd["authMethod"], "oauth");
    assert_eq!(psd["scope"], "marscode-sg");
    std::env::remove_var("OAUTH_TRAE_BASE_URL");
}

#[tokio::test]
async fn trae_exchange_rejects_empty_payload() {
    let _guard = env_lock();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/trae/exchange"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------- windsurf

#[derive(Default)]
struct WindsurfMock {
    register: Mutex<Value>,
}

async fn windsurf_register(
    State(mock): State<Arc<WindsurfMock>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    *mock.register.lock().unwrap() = body;
    Json(json!({
        "apiKey": "ws-api-secret",
        "apiServerUrl": "https://server.codeium.com",
        "name": "Windsurf User",
    }))
}

async fn spawn_windsurf_mock() -> (String, Arc<WindsurfMock>) {
    let mock = Arc::new(WindsurfMock::default());
    let app = Router::new()
        .route(
            "/exa.seat_management_pb.SeatManagementService/RegisterUser",
            post(windsurf_register),
        )
        .with_state(mock.clone());
    (serve(app).await, mock)
}

#[tokio::test]
async fn windsurf_authorize_and_exchange_hides_tokens() {
    let _guard = env_lock();
    let (upstream, mock) = spawn_windsurf_mock().await;
    std::env::set_var("OAUTH_WINDSURF_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let auth: Value = client
        .get(format!("{base}/api/oauth/windsurf/authorize"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let state = auth["state"].as_str().unwrap().to_owned();
    assert!(auth["url"]
        .as_str()
        .unwrap()
        .starts_with(&format!("{upstream}/windsurf/signin?")));
    assert_eq!(
        query_value(auth["url"].as_str().unwrap(), "state").as_deref(),
        Some(state.as_str())
    );

    let res = client
        .post(format!("{base}/api/oauth/windsurf/exchange"))
        .json(&json!({ "code": "firebase-jwt-secret", "state": state }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    for secret in ["firebase-jwt-secret", "ws-api-secret"] {
        assert!(!raw.contains(secret), "secret bocor: {raw}");
    }
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["connection"]["provider"], "windsurf");
    assert_eq!(body["connection"]["authType"], "api_key");
    assert!(body["connection"]["data"].get("accessToken").is_none());
    assert!(body["connection"]["data"]["providerSpecificData"]
        .get("firebaseIdToken")
        .is_none());

    assert_eq!(
        mock.register.lock().unwrap()["firebase_id_token"],
        json!("firebase-jwt-secret")
    );
    let snap = store.load().unwrap();
    let conn = &snap.connections[0];
    assert_eq!(conn.string("accessToken").as_deref(), Some("ws-api-secret"));
    assert_eq!(conn.name.as_deref(), Some("Windsurf User"));
    std::env::remove_var("OAUTH_WINDSURF_BASE_URL");
}

#[tokio::test]
async fn windsurf_exchange_rejects_empty_payload() {
    let _guard = env_lock();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/windsurf/exchange"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------- zed

async fn zed_user() -> Json<Value> {
    Json(json!({
        "email": "zed@example.com",
        "name": "Zed User",
        "default_organization_id": "org-1",
    }))
}

async fn spawn_zed_mock() -> String {
    serve(Router::new().route("/client/users/me", get(zed_user))).await
}

#[tokio::test]
async fn zed_authorize_and_exchange_hides_tokens() {
    let _guard = env_lock();
    let upstream = spawn_zed_mock().await;
    std::env::set_var("OAUTH_ZED_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let auth: Value = client
        .get(format!("{base}/api/oauth/zed/authorize"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let state = auth["state"].as_str().unwrap().to_owned();
    let system_id = auth["systemId"].as_str().unwrap().to_owned();
    let url = auth["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("{upstream}/native_app_signin?")));
    assert_eq!(
        query_value(url, "system_id").as_deref(),
        Some(system_id.as_str())
    );

    let callback = "http://127.0.0.1:58443/?user_id=u-zed&access_token=zed-access-secret";
    let res = client
        .post(format!("{base}/api/oauth/zed/exchange"))
        .json(&json!({ "code": callback, "state": state, "systemId": system_id }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains("zed-access-secret"), "token bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["connection"]["provider"], "zed");
    assert_eq!(body["connection"]["authType"], "oauth");
    assert_eq!(body["connection"]["email"], "zed@example.com");
    assert!(body["connection"]["data"].get("accessToken").is_none());

    let snap = store.load().unwrap();
    let conn = &snap.connections[0];
    assert_eq!(conn.string("accessToken").as_deref(), Some("zed-access-secret"));
    let psd = conn.object("providerSpecificData").unwrap();
    assert_eq!(psd["userId"], "u-zed");
    assert_eq!(psd["organizationId"], "org-1");
    std::env::remove_var("OAUTH_ZED_BASE_URL");
}

#[tokio::test]
async fn zed_exchange_rejects_empty_payload() {
    let _guard = env_lock();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/zed/exchange"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}
