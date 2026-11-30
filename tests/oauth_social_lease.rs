//! Integrasi ringan Kiro social + MiniMax lease. Mock lokal, env base URL/HOME,
//! tanpa jaringan nyata dan tanpa `cargo test` seluruh repo.

use ambis_router::oauth::social_lease;
use ambis_router::{BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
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

fn temp_path(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-social-lease-{tag}-{}-{nanos}",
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
    let components = Components::with_config(store, temp_path("usage.jsonl"));
    let app = Router::new()
        .nest("/api/oauth", social_lease::router())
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

fn set_home(path: &PathBuf) {
    let s = path.to_string_lossy();
    std::env::set_var("USERPROFILE", s.as_ref());
    std::env::set_var("HOME", s.as_ref());
}

/// HOME sementara; kembalikan path nya. Pemanggil pegang `env_lock()`.
fn with_temp_home(tag: &str) -> PathBuf {
    let dir = temp_path(tag);
    std::fs::create_dir_all(&dir).unwrap();
    set_home(&dir);
    dir
}

fn outside_home() -> String {
    if cfg!(windows) {
        "C:\\Windows\\System32".into()
    } else {
        "/usr/bin".into()
    }
}

async fn spawn_kiro_mock() -> String {
    async fn token(Json(_body): Json<Value>) -> Json<Value> {
        Json(json!({
            "accessToken": jwt("kiro@example.com"),
            "refreshToken": "kiro-refresh-secret",
            "profileArn": "arn:aws:codewhisperer:us-east-1:123:profile/x",
            "expiresIn": 3600,
        }))
    }
    serve(Router::new().route("/oauth/token", post(token))).await
}

// ---------------------------------------------------------------- kiro social

#[tokio::test]
async fn kiro_authorize_builds_pkce_url() {
    let _guard = env_lock();
    let upstream = spawn_kiro_mock().await;
    std::env::set_var("OAUTH_KIRO_SOCIAL_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let auth: Value = reqwest::Client::new()
        .get(format!("{base}/api/oauth/kiro/social-authorize"))
        .query(&[("provider", "google")])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    let url = auth["authUrl"].as_str().unwrap();
    assert!(url.starts_with(&format!("{upstream}/login?")));
    assert_eq!(query_value(url, "idp").as_deref(), Some("Google"));
    assert_eq!(
        query_value(url, "redirect_uri").as_deref(),
        Some("kiro%3A%2F%2Fkiro.kiroAgent%2Fauthenticate-success")
    );
    assert_eq!(query_value(url, "code_challenge_method").as_deref(), Some("S256"));
    assert_eq!(
        query_value(url, "state").as_deref(),
        auth["state"].as_str()
    );
    let challenge = auth["codeChallenge"].as_str().unwrap();
    assert_eq!(query_value(url, "code_challenge").as_deref(), Some(challenge));
    let verifier = auth["codeVerifier"].as_str().unwrap();
    let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    assert_eq!(challenge, expected);
    assert_eq!(challenge.len(), 43);

    std::env::remove_var("OAUTH_KIRO_SOCIAL_BASE_URL");
}

#[tokio::test]
async fn kiro_exchange_saves_connection_and_hides_secrets() {
    let _guard = env_lock();
    let upstream = spawn_kiro_mock().await;
    std::env::set_var("OAUTH_KIRO_SOCIAL_BASE_URL", &upstream);

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/kiro/social-exchange"))
        .json(&json!({
            "code": "kiro-code",
            "codeVerifier": "verifier-secret",
            "provider": "github",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    for secret in ["SIG_SECRET_SHOULD_NOT_ECHO", "kiro-refresh-secret", "verifier-secret"] {
        assert!(!raw.contains(secret), "secret bocor: {raw}");
    }
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["connection"]["provider"], "kiro");
    assert_eq!(body["connection"]["email"], "kiro@example.com");
    assert!(body["connection"]["data"].get("accessToken").is_none());
    assert!(body["connection"]["data"].get("refreshToken").is_none());

    let snap = store.load().unwrap();
    let conn = &snap.connections[0];
    assert_eq!(conn.provider, "kiro");
    assert_eq!(conn.auth_type, "oauth");
    assert_eq!(conn.string("accessToken").as_deref(), Some(jwt("kiro@example.com").as_str()));
    assert_eq!(conn.email.as_deref(), Some("kiro@example.com"));
    let psd = conn.object("providerSpecificData").unwrap();
    assert_eq!(psd["authMethod"], "github");
    assert_eq!(psd["provider"], "Github");

    std::env::remove_var("OAUTH_KIRO_SOCIAL_BASE_URL");
}

#[tokio::test]
async fn kiro_exchange_rejects_invalid_payload() {
    let _guard = env_lock();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/kiro/social-exchange"))
        .json(&json!({ "code": "only-code" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(res.json::<Value>().await.unwrap()["error"].is_string());
}

// ---------------------------------------------------------------- minimax lease

#[tokio::test]
async fn lease_connect_valid_and_idempotent() {
    let _guard = env_lock();
    let home = with_temp_home("connect");
    let data_dir = home.join(".minimax");
    std::fs::create_dir_all(&data_dir).unwrap();

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();
    let url = format!("{base}/api/oauth/minimax-code/lease-connect");

    let first: Value = client.post(&url).json(&json!({})).send().await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    assert_eq!(first["success"], true);
    assert_eq!(first["connection"]["provider"], "minimax-code");
    assert_eq!(first["connection"]["authType"], "mcode-lease");
    assert_eq!(first["reused"], json!(null));

    let second: Value = client.post(&url).json(&json!({})).send().await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    assert_eq!(second["reused"], true);
    assert_eq!(second["connection"]["id"], first["connection"]["id"]);

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    let conn = &snap.connections[0];
    assert_eq!(conn.auth_type, "mcode-lease");
    assert!(conn.id.starts_with("minimax-code-lease-"));
    let psd = conn.object("providerSpecificData").unwrap();
    assert_eq!(psd["authMethod"], "mcode-lease");

    std::fs::remove_dir_all(&home).ok();
}

#[tokio::test]
async fn lease_connect_rejects_path_outside_home() {
    let _guard = env_lock();
    let home = with_temp_home("outside");
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/minimax-code-global/lease-connect"))
        .json(&json!({ "dataDir": outside_home() }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert!(body["error"].as_str().unwrap().contains("HOME"));

    std::fs::remove_dir_all(&home).ok();
}

#[tokio::test]
async fn lease_status_found_and_not_found() {
    let _guard = env_lock();
    let home = with_temp_home("status");
    let data_dir = home.join(".minimax");
    std::fs::create_dir_all(&data_dir).unwrap();

    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store).await;
    let client = reqwest::Client::new();
    let url = format!("{base}/api/oauth/minimax-code/lease-status");

    let found: Value = client.get(&url).query(&[("data_dir", data_dir.to_string_lossy().as_ref())])
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(found["found"], true);

    let missing = home.join("does-not-exist");
    let absent: Value = client.get(&url).query(&[("data_dir", missing.to_string_lossy().as_ref())])
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(absent["found"], false);
    assert!(absent["error"].is_string());
    assert!(absent["message"].is_string());
    assert_eq!(absent["dataDir"], missing.to_string_lossy().as_ref());

    std::fs::remove_dir_all(&home).ok();
}
