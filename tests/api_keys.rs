use ambis_router::{admin_api::keys, config_store::JsonConfigStore, Components};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde_json::json;
use std::sync::Arc;

fn components(label: &str) -> (Arc<Components>, std::path::PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tag = format!("ambis-api-{label}-{}-{nanos}", std::process::id());
    let path = std::env::temp_dir().join(format!("{tag}.json"));
    let config = Arc::new(JsonConfigStore::new(path.clone(), std::path::PathBuf::new()));
    let state = Arc::new(Components::with_config(
        config,
        std::env::temp_dir().join(format!("{tag}.jsonl")),
    ));
    (state, path)
}

#[tokio::test]
async fn key_create_list_delete_round_trip() {
    let (state, path) = components("keys");

    let empty = keys::list(State(state.clone())).await.unwrap();
    assert_eq!(empty.0, json!([]));

    let created = keys::create(
        State(state.clone()),
        Json(json!({ "key": "secret-1", "name": "laptop" })),
    )
    .await
    .unwrap()
    .0;
    let id = created["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("key-"));
    assert_ne!(id, "key-");
    assert_eq!(created["key"], json!("secret-1"));
    assert_eq!(created["name"], json!("laptop"));
    assert_eq!(created["isActive"], json!(true));

    let listed = keys::list(State(state.clone())).await.unwrap();
    assert_eq!(listed.0.as_array().unwrap().len(), 1);
    assert_eq!(listed.0[0]["id"], json!(id));
    // Daftar menyamarkan kunci; nilai utuh hanya lewat reveal.
    assert_eq!(listed.0[0]["key"], json!("••••"));
    let revealed = keys::reveal(State(state.clone()), Path(id.clone())).await.unwrap();
    assert_eq!(revealed.0, json!({ "key": "secret-1" }));

    let deleted = keys::delete(State(state.clone()), Path(id.clone()))
        .await
        .unwrap();
    assert_eq!(deleted.0, json!([]));

    let listed = keys::list(State(state.clone())).await.unwrap();
    assert_eq!(listed.0, json!([]));

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn key_create_requires_key_and_honors_explicit_id() {
    let (state, path) = components("keys-bad");
    for body in [json!({}), json!({ "key": "" }), json!({ "name": "x" })] {
        let err = keys::create(State(state.clone()), Json(body))
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    let created = keys::create(
        State(state.clone()),
        Json(json!({ "id": "custom", "key": "k" })),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(created["id"], json!("custom"));

    let listed = keys::list(State(state.clone())).await.unwrap();
    assert_eq!(listed.0.as_array().unwrap().len(), 1);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn key_delete_missing_is_404() {
    let (state, path) = components("keys-404");
    let err = keys::delete(State(state.clone()), Path("nope".to_owned()))
        .await
        .unwrap_err();
    assert_eq!(err.status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_file(&path);
}
