//! Integrasi ringan untuk port ECDH/token Xiaomi MiMo. Tanpa jaringan nyata:
//! env `OAUTH_XIAOMI_MIMO_BASE_URL` dihapus selama test, jadi mode stub.

use ambis_router::oauth::{self, mimo_ecdh};
use ambis_router::{config_store::JsonConfigStore, Components, Snapshot};
use axum::{http::StatusCode, Router};
use base64::Engine;
use serde_json::{json, Value};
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

fn take_env() -> Option<String> {
    let previous = std::env::var("OAUTH_XIAOMI_MIMO_BASE_URL").ok();
    std::env::remove_var("OAUTH_XIAOMI_MIMO_BASE_URL");
    previous
}

fn restore_env(previous: Option<String>) {
    match previous {
        Some(value) => std::env::set_var("OAUTH_XIAOMI_MIMO_BASE_URL", value),
        None => std::env::remove_var("OAUTH_XIAOMI_MIMO_BASE_URL"),
    }
}

fn temp_path(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-mimo-{tag}-{}-{nanos}.json",
        std::process::id()
    ))
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn spawn(tag: &str) -> (String, PathBuf) {
    let config_path = temp_path(tag);
    std::fs::write(&config_path, serde_json::to_string(&Snapshot::default()).unwrap()).unwrap();
    let store = Arc::new(JsonConfigStore::new(config_path.clone(), PathBuf::new()));
    let components = Components::with_config(store, temp_path("usage"));
    let app = mimo_ecdh::router().with_state(Arc::new(components));
    (serve(app).await, config_path)
}

fn persisted(path: &PathBuf) -> Snapshot {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn mimo_conn<'a>(snap: &'a Snapshot) -> &'a ambis_router::Connection {
    snap.connections
        .iter()
        .find(|c| c.provider == "xiaomi-mimo")
        .expect("xiaomi-mimo connection tersimpan")
}

#[tokio::test]
async fn ecdh_authorize_callback_and_token_valid_payload() {
    let previous = take_env();
    let _guard = env_lock();
    let (base, path) = spawn("valid").await;
    let client = reqwest::Client::new();

    let auth: Value = client
        .get(format!("{base}/xiaomi-mimo/authorize"))
        .query(&[("state", "state-1")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(auth["state"], json!("state-1"));
    assert_eq!(auth["mode"], json!("stub"));
    assert_eq!(auth["crypto"], json!("x25519-aes256gcm"));
    let public_key = auth["publicKey"].as_str().unwrap();
    let spki = base64::engine::general_purpose::STANDARD
        .decode(public_key)
        .unwrap();
    assert_eq!(spki.len(), 44);
    assert_eq!(&spki[..12], &[
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00
    ]);
    let url = auth["authorizeUrl"].as_str().unwrap();
    assert!(url.contains("pk="));
    assert!(url.contains("kn=mimocode"));
    assert!(url.contains("redirect_uri="));

    let secret = "sk-ecdh-valid-secret";
    let payload = json!({
        "uid": "u1",
        "sk": secret,
        "url": "http://127.0.0.1:9/jangan-di-fetch",
    });
    let u = mimo_ecdh::encrypt_for_state("state-1", payload.to_string().as_bytes());
    assert!(!u.is_empty());
    let callback: Value = client
        .post(format!("{base}/xiaomi-mimo/callback"))
        .json(&json!({ "state": "state-1", "u": u }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(callback["status"], json!("done"));
    assert_eq!(callback["uid"], json!("u1"));

    let token_raw = client
        .post(format!("{base}/xiaomi-mimo/token"))
        .json(&json!({ "state": "state-1" }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!token_raw.contains(secret), "sk bocor: {token_raw}");
    let token: Value = serde_json::from_str(&token_raw).unwrap();
    assert_eq!(token["success"], json!(true));
    assert_eq!(token["connection"]["provider"], json!("xiaomi-mimo"));
    assert_eq!(token["connection"]["authType"], json!("oauth"));
    assert_eq!(token["connection"]["email"], json!("u1@xiaomi"));

    let snap = persisted(&path);
    let conn = mimo_conn(&snap);
    assert_eq!(conn.data["accessToken"], json!(secret));
    assert_eq!(conn.data["providerSpecificData"]["uid"], json!("u1"));
    assert_eq!(conn.data["providerSpecificData"]["authMethod"], json!("oauth"));
    // URL dari payload klien tidak dipakai, juga tidak disimpan sebagai baseUrl.
    assert_eq!(
        conn.data["providerSpecificData"]["baseUrl"],
        json!("https://api.xiaomimimo.com/v1")
    );
    restore_env(previous);
}

#[tokio::test]
async fn invalid_payload_returns_400() {
    let previous = take_env();
    let _guard = env_lock();
    let (base, _) = spawn("invalid").await;
    let client = reqwest::Client::new();

    let bad_u = client
        .post(format!("{base}/xiaomi-mimo/callback"))
        .json(&json!({ "state": "s-invalid", "u": "%%%bukan-base64%%%" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_u.status(), StatusCode::BAD_REQUEST);

    let unknown_state = client
        .post(format!("{base}/xiaomi-mimo/callback"))
        .json(&json!({ "state": "s-tidak-ada", "u": "aGVsbG8=" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_state.status(), StatusCode::BAD_REQUEST);

    let missing_sk = client
        .post(format!("{base}/xiaomi-mimo/token"))
        .json(&json!({ "uid": "u1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_sk.status(), StatusCode::BAD_REQUEST);
    restore_env(previous);
}

#[tokio::test]
async fn token_response_contains_no_secret() {
    let previous = take_env();
    let _guard = env_lock();
    let (base, path) = spawn("secret").await;
    let secret = "sk-jangan-pernah-muncul";

    let res = reqwest::Client::new()
        .post(format!("{base}/xiaomi-mimo/token"))
        .json(&json!({
            "state": "direct-1",
            "uid": "u2",
            "sk": secret,
            "url": "http://malicious.example/v1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "sk bocor: {raw}");
    assert!(!raw.contains("malicious"), "URL klien ikut respons: {raw}");

    let body: Value = serde_json::from_str(&raw).unwrap();
    let data = &body["connection"]["data"];
    for key in ["accessToken", "apiKey", "sk"] {
        assert!(data.get(key).is_none(), "{key} bocor: {raw}");
    }
    assert!(data["providerSpecificData"].get("sk").is_none());
    assert!(data["providerSpecificData"].get("accessToken").is_none());

    let snap = persisted(&path);
    let conn = mimo_conn(&snap);
    assert_eq!(conn.data["accessToken"], json!(secret));
    assert_eq!(
        conn.data["providerSpecificData"]["baseUrl"],
        json!("https://api.xiaomimimo.com/v1")
    );
    restore_env(previous);
}

#[tokio::test]
async fn mimo_router_does_not_collide_with_imports_router() {
    let config_path = temp_path("merge");
    std::fs::write(&config_path, serde_json::to_string(&Snapshot::default()).unwrap()).unwrap();
    let store = Arc::new(JsonConfigStore::new(config_path, PathBuf::new()));
    let components = Components::with_config(store, temp_path("usage"));
    // merge() panic bila ada path+method yang sama.
    let app = Router::new()
        .merge(oauth::imports::router())
        .merge(mimo_ecdh::router())
        .with_state(Arc::new(components));
    let base = serve(app).await;
    let client = reqwest::Client::new();

    let imports_auto = client
        .get(format!("{base}/xiaomi-mimo/auto-import"))
        .send()
        .await
        .unwrap();
    assert_eq!(imports_auto.status(), StatusCode::OK);
    let imports_body: Value = imports_auto.json().await.unwrap();
    assert!(imports_body["found"].is_boolean());

    let imports_key = client
        .post(format!("{base}/xiaomi-mimo/api-key"))
        .json(&json!({ "apiKey": "bukan-sk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(imports_key.status(), StatusCode::BAD_REQUEST);

    let ecdh = client
        .post(format!("{base}/xiaomi-mimo/ecdh"))
        .json(&json!({ "state": "merge-state" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ecdh.status(), StatusCode::OK);
    let ecdh_body: Value = ecdh.json().await.unwrap();
    assert_eq!(ecdh_body["state"], json!("merge-state"));

    let authorize = client
        .get(format!("{base}/xiaomi-mimo/authorize"))
        .send()
        .await
        .unwrap();
    assert_eq!(authorize.status(), StatusCode::OK);
}
