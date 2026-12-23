use ambis_router::{
    router, ApiKey, Components, Connection, Settings, Snapshot, StaticStore,
};
use axum::{
    body::{Body, Bytes},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        StatusCode,
    },
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use futures_util::stream;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tokio::net::TcpListener;

async fn upstream_chat() -> impl IntoResponse {
    let chunks = vec![
        Ok::<_, std::convert::Infallible>(Bytes::from("data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hai\"}}]}\n\n")),
        Ok::<_, std::convert::Infallible>(Bytes::from("data: [DONE]\n\n")),
    ];
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream::iter(chunks)),
    )
}

fn components(base_url: &str) -> Components {
    let mut data = Map::new();
    data.insert("baseUrl".into(), json!(base_url));
    data.insert("apiKey".into(), json!("upstream-secret"));
    data.insert("model".into(), json!("gpt-4o-mini"));

    let snapshot = Snapshot {
        settings: Settings {
            require_api_key: true,
            ..Default::default()
        },
        connections: vec![Connection {
            id: "conn-1".into(),
            provider: "openai".into(),
            auth_type: "apiKey".into(),
            name: None,
            email: None,
            priority: 0,
            is_active: true,
            data: Value::Object(data),
        }],
        api_keys: vec![ApiKey {
            id: "key-1".into(),
            key: "local-secret".into(),
            name: None,
            machine_id: None,
            is_active: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    let path = std::env::temp_dir().join(format!(
        "ambis-proxy-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    Components::from_store(Arc::new(StaticStore(snapshot)), path)
}

#[tokio::test]
async fn forwards_sse_and_requires_local_key() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream = Router::new().route("/v1/chat/completions", post(upstream_chat));
    tokio::spawn(async move {
        axum::serve(upstream_listener, upstream).await.unwrap();
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router(components(&format!("http://{upstream_addr}/v1"))),
        )
        .await
        .unwrap();
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    let res = client
        .post(format!("{base}/v1/chat/completions"))
        .header(AUTHORIZATION, "Bearer local-secret")
        .json(&json!({ "model": "openai/gpt-4o-mini", "messages": [], "stream": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res
        .headers()
        .get(CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/event-stream"));
    assert!(res.text().await.unwrap().contains("[DONE]"));

    let denied = client
        .post(format!("{base}/v1/chat/completions"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

    let models: Value = client
        .get(format!("{base}/v1/models"))
        .header(AUTHORIZATION, "Bearer local-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // Katalog bawaan provider ikut tampil, jadi model koneksi tidak selalu di urutan pertama.
    let ids = models["data"].as_array().unwrap();
    assert!(ids.iter().any(|m| m["id"] == "openai/gpt-4o-mini"));
}

async fn upstream_models() -> impl IntoResponse {
    Json(json!({ "data": [
        { "id": "anthropic/claude-3.5-sonnet" },
        { "id": "openai/gpt-4o-mini" }
    ] }))
}

fn openrouter_components() -> Components {
    let mut data = Map::new();
    data.insert("apiKey".into(), json!("router-secret"));
    let snapshot = Snapshot {
        connections: vec![Connection {
            id: "conn-or".into(),
            provider: "openrouter".into(),
            auth_type: "apiKey".into(),
            name: None,
            email: None,
            priority: 0,
            is_active: true,
            data: Value::Object(data),
        }],
        settings: Settings { require_api_key: false, ..Default::default() },
        ..Default::default()
    };
    let path = std::env::temp_dir().join(format!(
        "ambis-models-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    Components::from_store(Arc::new(StaticStore(snapshot)), path)
}

#[tokio::test]
async fn models_lists_openrouter_catalog_from_allowlisted_url() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(upstream_listener, axum::routing::get(upstream_models))
            .await
            .unwrap();
    });
    std::env::set_var(
        "OPENROUTER_MODELS_URL",
        format!("http://{upstream_addr}/models"),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router(openrouter_components()))
            .await
            .unwrap();
    });

    let models: Value = reqwest::Client::new()
        .get(format!("http://{addr}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert!(ids.contains(&"openrouter/anthropic/claude-3.5-sonnet"));
    assert!(ids.contains(&"openrouter/openai/gpt-4o-mini"));
    std::env::remove_var("OPENROUTER_MODELS_URL");
}
