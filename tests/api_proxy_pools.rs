use ambis_router::{
    admin_api::proxy_pools, BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::http::StatusCode;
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
        "ambis-proxy-pools-{tag}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn_with(snap: Snapshot) -> (String, Arc<MemStore>) {
    let store = Arc::new(MemStore(Mutex::new(snap)));
    let components = Components::with_config(store.clone(), temp_usage_path("api"));
    let app = proxy_pools::router().with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, store)
}

async fn spawn() -> (String, Arc<MemStore>) {
    spawn_with(Snapshot::default()).await
}

fn seed(pools: Vec<Value>, connections: Vec<Value>) -> Snapshot {
    serde_json::from_value(json!({
        "proxyPools": pools,
        "connections": connections,
    }))
    .unwrap()
}

fn pool(id: &str, name: &str, active: bool) -> Value {
    json!({
        "id": id,
        "name": name,
        "proxyUrl": "http://127.0.0.1:8080",
        "noProxy": "",
        "type": "http",
        "isActive": active,
        "strictProxy": false,
        "testStatus": "unknown",
        "createdAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-01T00:00:00Z",
    })
}

fn bound_connection(id: &str) -> Value {
    json!({
        "id": "conn-1",
        "provider": "openai",
        "isActive": true,
        "data": { "providerSpecificData": { "proxyPoolId": id } },
    })
}

#[tokio::test]
async fn list_filters_by_is_active() {
    let (base, _) = spawn_with(seed(
        vec![pool("pool-a", "a", true), pool("pool-b", "b", false)],
        vec![],
    ))
    .await;
    let client = reqwest::Client::new();

    let all: Value = client
        .get(format!("{base}/proxy-pools"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pools = all["proxyPools"].as_array().unwrap();
    assert_eq!(pools.len(), 2);
    assert!(pools[0].get("boundConnectionCount").is_none());

    let active: Value = client
        .get(format!("{base}/proxy-pools?isActive=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pools = active["proxyPools"].as_array().unwrap();
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0]["id"], "pool-a");

    let inactive: Value = client
        .get(format!("{base}/proxy-pools?isActive=false"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pools = inactive["proxyPools"].as_array().unwrap();
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0]["id"], "pool-b");
}

#[tokio::test]
async fn create_applies_defaults_and_rejects_invalid_without_leaking_secret() {
    let (base, store) = spawn().await;
    let client = reqwest::Client::new();

    let created = client
        .post(format!("{base}/proxy-pools"))
        .json(&json!({
            "name": "  primary  ",
            "proxyUrl": " http://user:pass@proxy.example:8080 ",
            "type": "bogus",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.unwrap();
    let entry = &created["proxyPool"];
    assert_eq!(entry["name"], "primary");
    // Respons tersamar, yang tersimpan utuh, dan nilai tersamar yang dikirim balik diabaikan.
    assert_eq!(entry["proxyUrl"], "http://••••@proxy.example:8080");
    client
        .put(format!("{base}/proxy-pools/{}", entry["id"].as_str().unwrap()))
        .json(&json!({ "proxyUrl": entry["proxyUrl"] }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        store.load().unwrap().proxy_pools[0]["proxyUrl"],
        "http://user:pass@proxy.example:8080"
    );
    assert_eq!(entry["type"], "http");
    assert_eq!(entry["noProxy"], "");
    assert_eq!(entry["isActive"], true);
    assert_eq!(entry["strictProxy"], false);
    assert_eq!(entry["testStatus"], "unknown");
    assert!(entry["id"].as_str().unwrap().starts_with("pool-"));
    assert!(entry["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(entry["createdAt"], entry["updatedAt"]);
    assert_eq!(store.load().unwrap().proxy_pools.len(), 1);

    let missing_name = client
        .post(format!("{base}/proxy-pools"))
        .json(&json!({ "proxyUrl": "http://user:pass@proxy.example:8080" }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_name.status(), StatusCode::BAD_REQUEST);
    let body = missing_name.text().await.unwrap();
    assert_eq!(body, r#"{"error":"Name is required"}"#);
    assert!(!body.contains("pass"));

    let missing_url = client
        .post(format!("{base}/proxy-pools"))
        .json(&json!({ "name": "x", "proxyUrl": "  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_url.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_url.json::<Value>().await.unwrap()["error"],
        "Proxy URL is required"
    );
    assert_eq!(store.load().unwrap().proxy_pools.len(), 1);

    let id = entry["id"].as_str().unwrap();
    let offline: Value = client
        .post(format!("{base}/proxy-pools/{id}/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        offline,
        json!({ "success": false, "error": "offline mode" })
    );
}

#[tokio::test]
async fn get_missing_pool_returns_404() {
    let (base, _) = spawn().await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{base}/proxy-pools/pool-nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"],
        "Proxy pool not found"
    );
}

#[tokio::test]
async fn update_patches_only_supplied_fields() {
    let (base, store) = spawn_with(seed(vec![pool("pool-a", "a", true)], vec![])).await;
    let client = reqwest::Client::new();

    let updated: Value = client
        .put(format!("{base}/proxy-pools/pool-a"))
        .json(&json!({ "isActive": false, "type": "invalid", "strictProxy": true }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = &updated["proxyPool"];
    assert_eq!(entry["isActive"], false);
    assert_eq!(entry["strictProxy"], true);
    assert_eq!(entry["type"], "http");
    assert_eq!(entry["name"], "a");
    assert_eq!(entry["proxyUrl"], "http://127.0.0.1:8080");
    assert_eq!(
        entry["updatedAt"],
        store.load().unwrap().proxy_pools[0]["updatedAt"]
    );

    let bad = client
        .put(format!("{base}/proxy-pools/pool-a"))
        .json(&json!({ "name": "   " }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad.json::<Value>().await.unwrap()["error"],
        "Name is required"
    );
    assert_eq!(store.load().unwrap().proxy_pools[0]["name"], "a");

    let missing = client
        .put(format!("{base}/proxy-pools/pool-nope"))
        .json(&json!({ "name": "z" }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_conflicts_when_pool_is_in_use() {
    let (base, store) = spawn_with(seed(
        vec![pool("pool-a", "a", true)],
        vec![bound_connection("pool-a")],
    ))
    .await;
    let client = reqwest::Client::new();
    let response = client
        .delete(format!("{base}/proxy-pools/pool-a"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({
            "error": "Proxy pool is currently in use",
            "boundConnectionCount": 1,
        })
    );
    assert_eq!(store.load().unwrap().proxy_pools.len(), 1);
}

#[tokio::test]
async fn delete_succeeds_and_include_usage_reports_counts() {
    let (base, store) = spawn_with(seed(
        vec![pool("pool-a", "a", true), pool("pool-b", "b", true)],
        vec![bound_connection("pool-a")],
    ))
    .await;
    let client = reqwest::Client::new();

    let usage: Value = client
        .get(format!("{base}/proxy-pools?includeUsage=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pools = usage["proxyPools"].as_array().unwrap();
    assert_eq!(pools.len(), 2);
    assert_eq!(pools[0]["boundConnectionCount"], 1);
    assert_eq!(pools[1]["boundConnectionCount"], 0);

    let deleted = client
        .delete(format!("{base}/proxy-pools/pool-b"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(
        deleted.json::<Value>().await.unwrap(),
        json!({ "success": true })
    );
    let snap = store.load().unwrap();
    assert_eq!(snap.proxy_pools.len(), 1);
    assert_eq!(snap.proxy_pools[0]["id"], "pool-a");

    let missing = client
        .delete(format!("{base}/proxy-pools/pool-nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}
