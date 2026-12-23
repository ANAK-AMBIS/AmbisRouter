use ambis_router::{
    admin_api, BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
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

fn temp_usage_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-api-{name}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[tokio::test]
async fn create_patch_delete_round_trip_and_404() {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let components = Components::with_config(store.clone(), temp_usage_path("connections"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .nest("/api", admin_api::router())
        .with_state(Arc::new(components));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/connections"))
        .json(&json!({
            "id": "",
            "provider": "openai",
            "authType": "apiKey",
            "name": "primary",
            "isActive": true,
            "data": { "apiKey": "sk-test", "model": "gpt-4o-mini" }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("conn-"));
    assert_eq!(created["provider"], "openai");
    assert_eq!(created["data"]["apiKey"], "••••");

    // Nilai tersamar yang dikirim balik tidak menimpa kredensial asli.
    client
        .patch(format!("{base}/api/connections/{id}"))
        .json(&json!({ "data": created["data"] }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        store.load().unwrap().connections[0].string("apiKey").as_deref(),
        Some("sk-test")
    );

    let listed: Value = client
        .get(format!("{base}/api/connections"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let patched: Value = client
        .patch(format!("{base}/api/connections/{id}"))
        .json(&json!({ "isActive": false, "data": { "model": "gpt-4.1" } }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["is_active"], false);
    assert_eq!(patched["data"]["model"], "gpt-4.1");
    assert_eq!(patched["id"], id);
    assert_eq!(patched["provider"], "openai");

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    assert_eq!(snap.connections[0].string("model").as_deref(), Some("gpt-4.1"));

    let missing = client
        .patch(format!("{base}/api/connections/nope"))
        .json(&json!({ "isActive": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    let deleted = client
        .delete(format!("{base}/api/connections/{id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(store.load().unwrap().connections.len(), 0);

    let gone = client
        .delete(format!("{base}/api/connections/{id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn create_rejects_missing_provider() {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let components = Components::with_config(store.clone(), temp_usage_path("bad-create"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .nest("/api", admin_api::router())
        .with_state(Arc::new(components));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let res = reqwest::Client::new()
        .post(format!("{base}/api/connections"))
        .json(&json!({ "id": "" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(store.load().unwrap().connections.len(), 0);
}
