use ambis_router::{
    admin_api::combos, BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::routing::get;
use axum::Router;
use reqwest::StatusCode;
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
        "ambis-combos-extra-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn app(state: Arc<Components>) -> Router {
    Router::new()
        .route(
            "/combos/{id}",
            get(combos::get).put(combos::update).delete(combos::delete),
        )
        .route("/combos/presets", get(combos::presets))
        .with_state(state)
}

async fn spawn_with(snap: Snapshot) -> (String, Arc<MemStore>) {
    let store = Arc::new(MemStore(Mutex::new(snap)));
    let components = Components::with_config(store.clone(), temp_usage_path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app(Arc::new(components))).await.unwrap() });
    (base, store)
}

fn seed(combos: Vec<Value>) -> Snapshot {
    serde_json::from_value(json!({ "combos": combos })).unwrap()
}

fn combo(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "kind": "fallback",
        "models": ["m1", "m2"],
    })
}

#[tokio::test]
async fn get_returns_combo_or_404() {
    let (base, _) = spawn_with(seed(vec![combo("combo-a", "alpha")])).await;
    let client = reqwest::Client::new();

    let found = client
        .get(format!("{base}/combos/combo-a"))
        .send()
        .await
        .unwrap();
    assert_eq!(found.status(), StatusCode::OK);
    assert_eq!(
        found.json::<Value>().await.unwrap(),
        json!({ "combo": combo("combo-a", "alpha") })
    );

    let missing = client
        .get(format!("{base}/combos/combo-nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        missing.json::<Value>().await.unwrap(),
        json!({ "error": "Combo not found" })
    );
}

#[tokio::test]
async fn put_patches_only_supplied_fields() {
    let (base, store) = spawn_with(seed(vec![combo("combo-a", "alpha")])).await;
    let client = reqwest::Client::new();

    let renamed: Value = client
        .put(format!("{base}/combos/combo-a"))
        .json(&json!({ "name": "alpha-2" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = &renamed["combo"];
    assert_eq!(entry["name"], "alpha-2");
    assert_eq!(entry["kind"], "fallback");
    assert_eq!(entry["models"], json!(["m1", "m2"]));

    let remodels: Value = client
        .put(format!("{base}/combos/combo-a"))
        .json(&json!({ "modelIds": ["m3"], "kind": null }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = &remodels["combo"];
    assert_eq!(entry["name"], "alpha-2");
    assert_eq!(entry["models"], json!(["m3"]));
    assert_eq!(entry["kind"], Value::Null);

    let saved = store.load().unwrap();
    assert_eq!(saved.combos[0].name, "alpha-2");
    assert_eq!(saved.combos[0].models, vec!["m3"]);
    assert_eq!(saved.combos[0].kind, None);
}

#[tokio::test]
async fn put_missing_combo_returns_404() {
    let (base, _) = spawn_with(seed(vec![])).await;
    let client = reqwest::Client::new();
    let response = client
        .put(format!("{base}/combos/combo-nope"))
        .json(&json!({ "name": "alpha" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"],
        "Combo not found"
    );
}

#[tokio::test]
async fn presets_list_from_9router() {
    let (base, _) = spawn_with(seed(vec![combo("combo-a", "sonnet")])).await;
    let client = reqwest::Client::new();
    let body: Value = client
        .get(format!("{base}/combos/presets"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let presets = body["presets"].as_array().unwrap();
    assert!(presets.len() >= 3 && presets.len() <= 8);
    assert!(presets.iter().any(|p| p["name"] == "claude-sonnet-5"));
    let sonnet = presets.iter().find(|p| p["name"] == "sonnet").unwrap();
    assert_eq!(sonnet["models"], json!(["cc/claude-sonnet-5"]));
    assert_eq!(sonnet["exists"], true);
    assert_eq!(presets[0]["exists"], false);
}

#[tokio::test]
async fn put_invalid_payload_returns_400_without_echoing_secret() {
    let (base, store) = spawn_with(seed(vec![combo("combo-a", "alpha")])).await;
    let client = reqwest::Client::new();

    let bad = client
        .put(format!("{base}/combos/combo-a"))
        .json(&json!({ "name": "bad name!", "accessToken": "SUPERSECRET" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let text = bad.text().await.unwrap();
    assert!(!text.contains("SUPERSECRET"));
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["error"],
        "Name can only contain letters, numbers, -, _ and ."
    );

    let wrong_shape = client
        .put(format!("{base}/combos/combo-a"))
        .json(&json!([]))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_shape.status(), StatusCode::BAD_REQUEST);
    assert_eq!(store.load().unwrap().combos[0].name, "alpha");
}

#[tokio::test]
async fn delete_still_works() {
    let (base, store) = spawn_with(seed(vec![combo("combo-a", "alpha")])).await;
    let client = reqwest::Client::new();
    let deleted = client
        .delete(format!("{base}/combos/combo-a"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(
        deleted.json::<Value>().await.unwrap(),
        combo("combo-a", "alpha")
    );
    assert!(store.load().unwrap().combos.is_empty());

    let missing = client
        .delete(format!("{base}/combos/combo-a"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}
