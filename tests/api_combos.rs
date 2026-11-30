use ambis_router::admin_api::combos;
use ambis_router::{
    BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::routing::{delete, get};
use axum::Router;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

struct MemoryStore(Mutex<Snapshot>);

impl ConfigStore for MemoryStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

impl WritableConfigStore for MemoryStore {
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

async fn spawn(state: Arc<Components>) -> String {
    let app = Router::new()
        .route("/combos", get(combos::list).post(combos::create))
        .route("/combos/{id}", delete(combos::delete))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn combos_round_trip_and_models_validation() {
    let store = Arc::new(MemoryStore(Mutex::new(Snapshot::default())));
    let state = Arc::new(Components::with_config(store, std::env::temp_dir()));
    let base = spawn(state).await;
    let client = reqwest::Client::new();

    let empty = client.get(format!("{base}/combos")).send().await.unwrap();
    assert_eq!(empty.status(), StatusCode::OK);
    assert_eq!(empty.json::<Value>().await.unwrap(), json!([]));

    let bad = client
        .post(format!("{base}/combos"))
        .json(&json!({ "name": "empty", "models": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let created = client
        .post(format!("{base}/combos"))
        .json(&json!({ "name": "fallback", "models": ["m1", "m2"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let combo = created.json::<Value>().await.unwrap();
    let id = combo["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("combo-"));
    assert_eq!(combo["name"], json!("fallback"));
    assert_eq!(combo["models"], json!(["m1", "m2"]));

    let listed = client
        .get(format!("{base}/combos"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(listed, json!([combo.clone()]));

    let deleted = client
        .delete(format!("{base}/combos/{id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(deleted.json::<Value>().await.unwrap(), json!(combo));

    let missing = client
        .delete(format!("{base}/combos/{id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    let after = client
        .get(format!("{base}/combos"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(after, json!([]));
}
