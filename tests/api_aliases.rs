use ambis_router::{admin_api::aliases, config_store::JsonConfigStore, Components};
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
async fn alias_put_list_delete_round_trip() {
    let (state, path) = components("aliases");

    let empty = aliases::list(State(state.clone())).await.unwrap();
    assert_eq!(empty.0, json!({}));

    let put = aliases::put(
        State(state.clone()),
        Json(json!({ "name": "fast", "target": "gpt-4o-mini" })),
    )
    .await
    .unwrap();
    assert_eq!(put.0["fast"], json!("gpt-4o-mini"));

    let listed = aliases::list(State(state.clone())).await.unwrap();
    assert_eq!(listed.0["fast"], json!("gpt-4o-mini"));

    let deleted = aliases::delete(State(state.clone()), Path("fast".to_owned()))
        .await
        .unwrap();
    assert_eq!(deleted.0, json!({}));

    let listed = aliases::list(State(state.clone())).await.unwrap();
    assert_eq!(listed.0, json!({}));

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn alias_put_rejects_missing_or_empty_fields() {
    let (state, path) = components("aliases-bad");
    for body in [json!({}), json!({ "name": "" }), json!({ "target": "x" })] {
        let err = aliases::put(State(state.clone()), Json(body))
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }
    let listed = aliases::list(State(state.clone())).await.unwrap();
    assert_eq!(listed.0, json!({}));
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn alias_delete_missing_is_404() {
    let (state, path) = components("aliases-404");
    let err = aliases::delete(State(state.clone()), Path("nope".to_owned()))
        .await
        .unwrap_err();
    assert_eq!(err.status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_file(&path);
}
