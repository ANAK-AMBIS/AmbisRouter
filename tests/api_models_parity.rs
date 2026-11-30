use ambis_router::{admin_api, config_store::JsonConfigStore, Components, Snapshot};
use axum::{http::StatusCode, Router};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-models-{tag}-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn(tag: &str, snap: Snapshot) -> (String, PathBuf) {
    let config_path = temp_path(tag);
    std::fs::write(&config_path, serde_json::to_string(&snap).unwrap()).unwrap();
    let store = Arc::new(JsonConfigStore::new(config_path.clone(), PathBuf::new()));
    let components = Components::with_config(store, temp_path("usage"));
    // Lead wiring: mod.rs nanti `merge(models::router())`; test ini pasang route sendiri.
    let app: Router = admin_api::models::router().with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), config_path)
}

fn persisted(path: &PathBuf) -> Snapshot {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[tokio::test]
async fn get_models_contains_antigravity_catalog() {
    let (base, _) = spawn("list", Snapshot::default()).await;
    let client = reqwest::Client::new();
    let res = client
        .get(format!("{base}/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    let models = body["models"].as_array().expect("models array");
    assert!(models.len() > 1000, "static catalog missing: {}", models.len());

    let ag = models
        .iter()
        .find(|m| m["fullModel"] == "ag/gemini-4-argon-high")
        .expect("antigravity model missing");
    assert_eq!(ag["provider"], "antigravity");
    assert_eq!(ag["model"], "gemini-4-argon-high");
    assert_eq!(ag["routedModel"], ag["fullModel"]);
    assert_eq!(ag["alias"], "");
    assert_eq!(
        ag["caps"],
        json!({
            "vision": false,
            "search": false,
            "reasoning": false,
            "contextWindow": 0,
            "maxOutput": 0,
        })
    );
}

#[tokio::test]
async fn put_models_and_put_alias_store_opposite_directions() {
    let (base, path) = spawn("alias-dir", Snapshot::default()).await;
    let client = reqwest::Client::new();

    let put = client
        .put(format!("{base}/models"))
        .json(&json!({ "model": "ag/gemini-4-argon-high", "alias": "fast" }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::OK);
    assert_eq!(
        put.json::<Value>().await.unwrap(),
        json!({ "success": true, "model": "ag/gemini-4-argon-high", "alias": "fast" })
    );

    let put_alias = client
        .put(format!("{base}/models/alias"))
        .json(&json!({ "model": "ag/gemini-3.8-flash", "alias": "slow" }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_alias.status(), StatusCode::OK);

    let snap = persisted(&path);
    assert_eq!(
        snap.aliases.get("ag/gemini-4-argon-high").map(String::as_str),
        Some("fast")
    );
    assert_eq!(
        snap.aliases.get("slow").map(String::as_str),
        Some("ag/gemini-3.8-flash")
    );

    let listed: Value = client
        .get(format!("{base}/models/alias"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["aliases"]["slow"], json!("ag/gemini-3.8-flash"));

    let deleted = client
        .delete(format!("{base}/models/alias?alias=fast"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(deleted.json::<Value>().await.unwrap(), json!({ "success": true }));
    let snap = persisted(&path);
    // Ponytail quirk 9router: PUT /models simpan model->alias; DELETE /models/alias hapus alias->model.
    assert_eq!(
        snap.aliases.get("ag/gemini-4-argon-high").map(String::as_str),
        Some("fast")
    );
    assert_eq!(snap.aliases.get("slow").map(String::as_str), Some("ag/gemini-3.8-flash"));
}

#[tokio::test]
async fn custom_model_add_then_delete() {
    let (base, path) = spawn("custom", Snapshot::default()).await;
    let client = reqwest::Client::new();

    let empty: Value = client
        .get(format!("{base}/models/custom"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty, json!({ "models": [] }));

    let added = client
        .post(format!("{base}/models/custom"))
        .json(&json!({
            "providerAlias": "ag",
            "id": "my-model",
            "type": "chat",
            "name": "My Model",
            "caps": { "vision": true },
            "transport": "openai",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), StatusCode::OK);
    let added: Value = added.json().await.unwrap();
    assert_eq!(added["success"], true);
    assert_eq!(added["added"]["providerAlias"], "ag");
    assert_eq!(added["added"]["id"], "my-model");
    assert_eq!(added["added"]["caps"], json!({ "vision": true }));

    let listed: Value = client
        .get(format!("{base}/models/custom"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["models"][0], added["added"]);

    let deleted = client
        .delete(format!("{base}/models/custom?providerAlias=ag&id=my-model&type=chat"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(deleted.json::<Value>().await.unwrap(), json!({ "success": true }));
    assert!(persisted(&path).custom_models.is_empty());
}

#[tokio::test]
async fn disabled_set_get_filter_and_clear() {
    let (base, path) = spawn("disabled", Snapshot::default()).await;
    let client = reqwest::Client::new();

    let all: Value = client
        .get(format!("{base}/models/disabled"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all, json!({ "disabled": {} }));

    let set = client
        .post(format!("{base}/models/disabled"))
        .json(&json!({ "providerAlias": "ag", "ids": ["gemini-4-argon-low"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(set.status(), StatusCode::OK);
    assert_eq!(set.json::<Value>().await.unwrap(), json!({ "success": true }));

    let ids: Value = client
        .get(format!("{base}/models/disabled?providerAlias=ag"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ids, json!({ "ids": ["gemini-4-argon-low"] }));

    let models: Value = client
        .get(format!("{base}/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(models["models"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["fullModel"] != "ag/gemini-4-argon-low"));

    let del = client
        .delete(format!(
            "{base}/models/disabled?providerAlias=ag&id=gemini-4-argon-low"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);
    assert!(persisted(&path).disabled_models["ag"].is_empty());

    // id kosong = enable semua
    client
        .post(format!("{base}/models/disabled"))
        .json(&json!({ "providerAlias": "ag", "ids": ["gemini-4-argon-low", "gemini-3.8-flash"] }))
        .send()
        .await
        .unwrap();
    client
        .delete(format!("{base}/models/disabled?providerAlias=ag&id="))
        .send()
        .await
        .unwrap();
    let all: Value = client
        .get(format!("{base}/models/disabled"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all, json!({ "disabled": {} }));
}

#[tokio::test]
async fn availability_lists_and_clears_model_lock() {
    let future = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 60_000;
    let mut snap = Snapshot::default();
    snap.connections.push(serde_json::from_value(json!({
        "id": "c1",
        "provider": "ag",
        "name": "AG Primary",
        "isActive": true,
        "data": {
            "testStatus": "failed",
            "modelLock_ag/gemini-4-argon-high": {
                "status": "cooldown",
                "until": future,
                "lastError": "rate limited"
            },
            "modelLock_ag/gemini-3.8-flash": { "status": "unavailable" }
        }
    })).unwrap());
    let (base, path) = spawn("availability", snap).await;
    let client = reqwest::Client::new();

    let before: Value = client
        .get(format!("{base}/models/availability"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["unavailableCount"], 1);
    let models = before["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    let cooling = models
        .iter()
        .find(|m| m["model"] == "gemini-4-argon-high")
        .unwrap();
    assert_eq!(cooling["provider"], "ag");
    assert_eq!(cooling["status"], "cooldown");
    assert_eq!(cooling["until"], future);
    assert_eq!(cooling["connectionId"], "c1");
    assert_eq!(cooling["connectionName"], "AG Primary");
    assert_eq!(cooling["lastError"], "rate limited");

    let cleared = client
        .post(format!("{base}/models/availability"))
        .json(&json!({
            "action": "clearCooldown",
            "provider": "ag",
            "model": "gemini-4-argon-high"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(cleared.status(), StatusCode::OK);
    assert_eq!(cleared.json::<Value>().await.unwrap(), json!({ "ok": true }));

    let after: Value = client
        .get(format!("{base}/models/availability"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["models"].as_array().unwrap().len(), 1);
    assert_eq!(after["models"][0]["model"], "gemini-3.8-flash");

    let data = &persisted(&path).connections[0].data;
    assert!(data.get("modelLock_ag/gemini-4-argon-high").is_none());
    assert_eq!(data["testStatus"], "untested");
    assert!(data.get("modelLock_ag/gemini-3.8-flash").is_some());
}

#[tokio::test]
async fn catalog_sync_is_stub() {
    let (base, _) = spawn("catalog", Snapshot::default()).await;
    let body: Value = reqwest::Client::new()
        .get(format!("{base}/models/catalog-sync"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["syncedAt"], Value::Null);
    assert_eq!(body["catalog"], Value::Null);
}
