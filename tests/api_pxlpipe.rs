use ambis_router::{
    admin_api::pxlpipe, BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::{http::StatusCode, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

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

fn temp_usage_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-pxlpipe-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn() -> String {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let components = Components::with_config(store, temp_usage_path());
    let app = Router::new()
        .nest("/api", pxlpipe::router())
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

// State pxlpipe global untuk seluruh proses test; serialisasi supaya test tidak
// saling mengubah running/uptime di tengah assertion.
static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn reset(client: &reqwest::Client, base: &str) {
    let _ = client
        .post(format!("{base}/api/pxpipe/stop"))
        .send()
        .await;
}

async fn get(client: &reqwest::Client, url: String) -> Value {
    client
        .get(url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn post(client: &reqwest::Client, url: String) -> Value {
    client
        .post(url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn initial_status_is_default() {
    let _guard = TEST_LOCK.lock().await;
    let base = spawn().await;
    let client = reqwest::Client::new();
    reset(&client, &base).await;

    let body = get(&client, format!("{base}/api/pxpipe/status")).await;
    assert_eq!(body["installed"], false);
    assert_eq!(body["running"], false);
    assert!(body["managedPid"].is_null());
    assert_eq!(body["uptimeMs"], 0);
}

#[tokio::test]
async fn start_then_status_and_stats() {
    let _guard = TEST_LOCK.lock().await;
    let base = spawn().await;
    let client = reqwest::Client::new();
    reset(&client, &base).await;

    let started = post(&client, format!("{base}/api/pxpipe/start")).await;
    assert_eq!(started["success"], true);
    assert_eq!(started["state"]["running"], true);

    let status = get(&client, format!("{base}/api/pxpipe/status")).await;
    assert_eq!(status["running"], true);

    let stats = get(&client, format!("{base}/api/pxpipe/stats")).await;
    assert_eq!(stats["stats"]["requests"], 0);
    assert_eq!(stats["stats"]["errors"], 0);
    assert!(stats["stats"]["uptimeMs"].is_u64());
}

#[tokio::test]
async fn stop_clears_running_state() {
    let _guard = TEST_LOCK.lock().await;
    let base = spawn().await;
    let client = reqwest::Client::new();
    let _ = post(&client, format!("{base}/api/pxpipe/start")).await;

    let stopped = post(&client, format!("{base}/api/pxpipe/stop")).await;
    assert_eq!(stopped["success"], true);
    assert_eq!(stopped["state"]["running"], false);

    let status = get(&client, format!("{base}/api/pxpipe/status")).await;
    assert_eq!(status["running"], false);
    assert_eq!(status["uptimeMs"], 0);
}

#[tokio::test]
async fn restart_keeps_running_state() {
    let _guard = TEST_LOCK.lock().await;
    let base = spawn().await;
    let client = reqwest::Client::new();
    let _ = post(&client, format!("{base}/api/pxpipe/start")).await;

    let restarted = post(&client, format!("{base}/api/pxpipe/restart")).await;
    assert_eq!(restarted["success"], true);
    assert_eq!(restarted["state"]["running"], true);

    let status = get(&client, format!("{base}/api/pxpipe/status")).await;
    assert_eq!(status["running"], true);
}

#[tokio::test]
async fn logs_contain_timestamped_action_entries() {
    let _guard = TEST_LOCK.lock().await;
    let base = spawn().await;
    let client = reqwest::Client::new();
    let _ = post(&client, format!("{base}/api/pxpipe/restart")).await;

    let body = get(&client, format!("{base}/api/pxpipe/logs")).await;
    let logs = body["logs"].as_array().expect("logs array");
    assert!(logs
        .iter()
        .any(|e| e.as_str().is_some_and(|s| s.contains("restart"))));
    assert!(logs.iter().all(|e| e
        .as_str()
        .is_some_and(|s| s.chars().next().is_some_and(|c| c.is_ascii_digit()))));
    assert!(logs
        .iter()
        .all(|e| !e.as_str().is_some_and(|s| s.contains("PXL_PIPE_"))));
}

#[tokio::test]
async fn install_is_unsupported_and_health_is_safe() {
    let _guard = TEST_LOCK.lock().await;
    let base = spawn().await;
    let client = reqwest::Client::new();

    let res = client
        .post(format!("{base}/api/pxpipe/install"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(
        body,
        json!({
            "success": false,
            "error": "install requires native installer",
            "code": "UNSUPPORTED",
        })
    );

    reset(&client, &base).await;
    let health = get(&client, format!("{base}/api/pxpipe/health")).await;
    assert_eq!(health, json!({ "healthy": false, "reachable": false }));
}
