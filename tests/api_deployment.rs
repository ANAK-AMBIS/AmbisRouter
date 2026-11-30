use ambis_router::{
    admin_api::{deployment, system},
    BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

const PLATFORMS: &[&str] = &["vercel", "netlify", "deno", "cloudflare"];
const BIN_ENVS: &[&str] = &[
    "DEPLOY_VERCEL_BIN",
    "DEPLOY_NETLIFY_BIN",
    "DEPLOY_DENO_BIN",
    "DEPLOY_CLOUDFLARE_BIN",
    "UPDATE_BIN",
];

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

fn clear_bins() {
    for key in BIN_ENVS {
        std::env::remove_var(key);
    }
}

fn temp_usage_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-deployment-{tag}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn_with(snap: Snapshot) -> String {
    let store = Arc::new(MemStore(Mutex::new(snap)));
    let components = Components::with_config(store, temp_usage_path("api"));
    let app = Router::new()
        .route("/version", get(system::version))
        .merge(deployment::router())
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn spawn() -> String {
    spawn_with(Snapshot::default()).await
}

fn seed(proxy_url: &str) -> Snapshot {
    serde_json::from_value(json!({
        "proxyPools": [{
            "id": "pool-a",
            "name": "a",
            "proxyUrl": proxy_url,
            "noProxy": "",
            "type": "vercel",
            "isActive": true,
            "strictProxy": false,
            "testStatus": "unknown",
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
        }],
        "connections": [],
    }))
    .unwrap()
}

#[tokio::test]
async fn deploy_missing_pool_returns_404_for_every_platform() {
    clear_bins();
    let base = spawn().await;
    let client = reqwest::Client::new();
    for platform in PLATFORMS {
        let response = client
            .post(format!("{base}/proxy-pools/pool-nope/deploy/{platform}"))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{platform}");
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"],
            "Proxy pool not found"
        );
    }
}

#[tokio::test]
async fn deploy_stub_has_expected_shape_without_body_or_secret() {
    clear_bins();
    let base = spawn_with(seed("http://127.0.0.1:8080")).await;
    let client = reqwest::Client::new();
    for platform in PLATFORMS {
        // sengaja tanpa body: extractor `Bytes` harus menerima POST kosong.
        let response = client
            .post(format!("{base}/proxy-pools/pool-a/deploy/{platform}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{platform}");
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({
                "success": false,
                "error": "deploy requires native CLI",
                "code": "UNSUPPORTED",
            })
        );
    }
}

#[tokio::test]
async fn deploy_payload_with_password_is_not_echoed() {
    clear_bins();
    let base = spawn_with(seed("http://user:hunter2@proxy.example:8080")).await;
    let client = reqwest::Client::new();
    let response = client
        .post(format!("{base}/proxy-pools/pool-a/deploy/vercel"))
        .json(&json!({
            "proxyUrl": "http://user:hunter2@proxy.example:8080",
            "vercelToken": "super-secret-token",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.unwrap();
    assert!(!body.contains("hunter2"), "{body}");
    assert!(!body.contains("super-secret-token"), "{body}");
    assert!(!body.contains("proxyUrl"), "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["code"],
        "UNSUPPORTED"
    );
}

#[tokio::test]
async fn version_update_without_bin_returns_unsupported_stub() {
    clear_bins();
    let base = spawn().await;
    let response = reqwest::Client::new()
        .post(format!("{base}/version/update"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({
            "success": false,
            "error": "update requires native CLI",
            "code": "UNSUPPORTED",
        })
    );
}

#[tokio::test]
async fn version_get_still_returns_200() {
    clear_bins();
    let base = spawn().await;
    let response = reqwest::Client::new()
        .get(format!("{base}/version"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["currentVersion"], "0.1.0");
    assert_eq!(body["hasUpdate"], false);
}

#[tokio::test]
async fn deploy_bins_are_unset_during_tests() {
    clear_bins();
    for key in BIN_ENVS {
        assert!(
            std::env::var(key).map(|value| value.is_empty()).unwrap_or(true),
            "{key} must stay unset during tests"
        );
    }
}
