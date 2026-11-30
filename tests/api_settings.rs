use ambis_router::admin_api;
use ambis_router::config_store::JsonConfigStore;
use ambis_router::{Components, Snapshot};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-settings-{tag}-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn() -> (String, PathBuf) {
    let config_path = temp_path("config");
    let mut snap = Snapshot::default();
    snap.settings.require_api_key = true;
    snap.settings.combo_strategy = "sticky".into();
    snap.settings.combo_sticky_round_robin_limit = 3;
    std::fs::write(&config_path, serde_json::to_string(&snap).unwrap()).unwrap();

    let store = Arc::new(JsonConfigStore::new(config_path.clone(), PathBuf::new()));
    let components = Components::with_config(store, temp_path("usage"));
    let app = admin_api::router().with_state(Arc::new(components));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), config_path)
}

#[tokio::test]
async fn get_then_put_round_trip() {
    let (base, config_path) = spawn().await;
    let client = reqwest::Client::new();

    let before: Value = client
        .get(format!("{base}/settings"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before, json!({
        "requireApiKey": true,
        "comboStrategy": "sticky",
        "comboStickyRoundRobinLimit": 3,
        "enableRequestLogs": true,
        "enableTranslator": false,
        "hasPassword": false,
        "oidcConfigured": false,
    }));

    let res = client
        .put(format!("{base}/settings"))
        .json(&json!({
            "requireApiKey": false,
            "comboStrategy": "fallback",
            "comboStickyRoundRobinLimit": 7,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let after: Value = res.json().await.unwrap();
    assert_eq!(after, json!({
        "requireApiKey": false,
        "comboStrategy": "fallback",
        "comboStickyRoundRobinLimit": 7,
        "enableRequestLogs": true,
        "enableTranslator": false,
        "hasPassword": false,
        "oidcConfigured": false,
    }));

    // invalidate: GET berikutnya baca file, bukan cache lama.
    let reread: Value = client
        .get(format!("{base}/settings"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reread, after);

    let persisted: Snapshot =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert!(!persisted.settings.require_api_key);
    assert_eq!(persisted.settings.combo_strategy, "fallback");
    assert_eq!(persisted.settings.combo_sticky_round_robin_limit, 7);
}

#[tokio::test]
async fn put_accepts_snake_case_and_rejects_bad_body() {
    let (base, _) = spawn().await;
    let client = reqwest::Client::new();

    let snake = json!({
        "require_api_key": true,
        "combo_strategy": "sticky",
        "combo_sticky_round_robin_limit": 1,
    });
    let res = client
        .put(format!("{base}/settings"))
        .json(&snake)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.json::<Value>().await.unwrap(), json!({
        "requireApiKey": true,
        "comboStrategy": "sticky",
        "comboStickyRoundRobinLimit": 1,
        "enableRequestLogs": true,
        "enableTranslator": false,
        "hasPassword": false,
        "oidcConfigured": false,
    }));

    let bad = client
        .put(format!("{base}/settings"))
        .json(&json!({ "combo_sticky_round_robin_limit": "nope" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
}
