use ambis_router::{
    admin_api::local_ops, BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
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

fn temp_usage_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-local-ops-{tag}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn() -> (String, Arc<MemStore>) {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let components = Components::with_config(store.clone(), temp_usage_path("api"));
    let app = Router::new()
        .nest("/api", local_ops::router())
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, store)
}

#[tokio::test]
async fn all_statuses_lists_at_least_25_tools() {
    let (base, _) = spawn().await;
    let body: Value = reqwest::Client::new()
        .get(format!("{base}/api/cli-tools/all-statuses"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    let statuses = body["statuses"].as_object().expect("statuses object");
    assert!(statuses.len() >= 25, "got {} tools", statuses.len());
    for tool in [
        "claude", "codex", "cursor", "kiro", "grok-build", "opencode", "openclaw", "droid",
        "kilo", "copilot", "cline", "crush", "forge", "hermes", "pi", "smelt", "devin", "omp",
        "jcode", "deepseek-tui", "cowork", "codewhale", "antigravity", "trae", "windsurf", "zed",
    ] {
        assert!(statuses.contains_key(tool), "missing {tool}");
    }
    for entry in statuses.values() {
        let status = entry["status"].as_str().unwrap();
        assert!(status == "available" || status == "not_configured", "{status}");
        assert_eq!(entry["configured"], status == "available");
    }
}

#[tokio::test]
async fn settings_put_get_persists_and_merges() {
    let (base, store) = spawn().await;
    let client = reqwest::Client::new();
    let url = format!("{base}/api/cli-tools/claude/settings");

    let first: Value = client
        .put(&url)
        .json(&json!({ "env": { "AMBIS_TEST": "1" } }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["settings"]["env"]["AMBIS_TEST"], "1");

    let second: Value = client
        .put(&url)
        .json(&json!({ "theme": "dark" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second["settings"]["theme"], "dark");

    let got: Value = client
        .get(&url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["settings"]["theme"], "dark");
    assert_eq!(got["settings"]["env"]["AMBIS_TEST"], "1", "PUT must merge");

    let snap = store.load().unwrap();
    assert_eq!(
        snap.settings.extra["cliToolSettings"]["claude"]["env"]["AMBIS_TEST"],
        "1"
    );
    assert!(snap.settings.extra["cliToolSettings"]["codex"].is_null());
}

#[tokio::test]
async fn apply_is_unsupported_stub() {
    let (base, _) = spawn().await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/cli-tools/codex/apply"))
        .json(&json!({ "baseUrl": "http://localhost" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["success"], false);
    assert_eq!(body["error"], "apply requires native CLI");
    assert_eq!(body["code"], "UNSUPPORTED");
}

#[tokio::test]
async fn headroom_start_status_stop() {
    let (base, _) = spawn().await;
    let client = reqwest::Client::new();
    let status_url = format!("{base}/api/headroom/status");

    let _ = client
        .post(format!("{base}/api/headroom/stop"))
        .send()
        .await
        .unwrap();
    let before: Value = client
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["running"], false);

    let started: Value = client
        .post(format!("{base}/api/headroom/start"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(started["success"], true);
    assert_eq!(started["state"]["running"], true);

    let during: Value = client
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(during["running"], true);

    let stopped: Value = client
        .post(format!("{base}/api/headroom/stop"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stopped["state"]["running"], false);
    let after: Value = client
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["running"], false);
}

#[tokio::test]
async fn tunnel_enable_disable_status() {
    let (base, _) = spawn().await;
    let client = reqwest::Client::new();
    let status_url = format!("{base}/api/tunnel/status");

    let _ = client
        .post(format!("{base}/api/tunnel/disable"))
        .send()
        .await
        .unwrap();
    let before: Value = client
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before, json!({ "enabled": false, "status": "disabled" }));

    let enabled: Value = client
        .post(format!("{base}/api/tunnel/enable"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(enabled, json!({ "success": true, "status": "enabled" }));
    let during: Value = client
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(during["enabled"], true);

    let disabled: Value = client
        .post(format!("{base}/api/tunnel/disable"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(disabled, json!({ "success": true, "status": "disabled" }));
    let after: Value = client
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["status"], "disabled");
}

#[tokio::test]
async fn tailscale_check_does_not_crash() {
    let (base, _) = spawn().await;
    let res = reqwest::Client::new()
        .get(format!("{base}/api/tunnel/tailscale-check"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert!(body["installed"].is_boolean());
    assert!(body["running"].is_boolean());
}
