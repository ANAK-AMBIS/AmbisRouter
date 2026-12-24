use ambis_router::{ConfigStore, WritableConfigStore};
use ambis_router::admin_api;
use ambis_router::database::Database;
use ambis_router::{Components, Snapshot};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;

async fn spawn() -> (String, Arc<Database>) {
    let mut snap = Snapshot::default();
    snap.settings.require_api_key = true;
    snap.settings.combo_strategy = "sticky".into();
    snap.settings.combo_sticky_round_robin_limit = 3;

    let store = Arc::new(Database::in_memory());
    store.save(&snap).unwrap();
    let components = Components::with_config(store.clone());
    let app = admin_api::router().with_state(Arc::new(components));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), store)
}

#[tokio::test]
async fn get_then_put_round_trip() {
    let (base, store) = spawn().await;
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

    let persisted = store.load().unwrap();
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
