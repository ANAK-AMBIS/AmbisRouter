use ambis_router::{admin_api::usage_stream, Components, Snapshot, StaticStore};
use axum::{http::StatusCode, routing::get, Router};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;

async fn spawn(rows: Vec<Value>) -> String {
    let components = Components::from_store(Arc::new(StaticStore(Snapshot::default())));
    components.db.import_usage(&rows, false).unwrap();
    let app = Router::new()
        .route("/api/usage/stream", get(usage_stream::stream))
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn sample(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            json!({
                "timestamp": 1_700_000_000_000i64 + i as i64,
                "provider": "openai",
                "model": format!("u{i}"),
                "connectionId": "c1",
                "apiKey": "sk-SUPER-SECRET",
                "accessToken": "tok-SUPER-SECRET",
                "endpoint": "/v1/chat/completions",
                "promptTokens": 10,
                "completionTokens": 5,
                "cost": 0.01,
                "status": 200,
                "request": { "messages": [{"role": "user", "content": "BODY-SECRET"}] },
            })
        })
        .collect()
}

fn parse_sse(body: &str) -> (String, String) {
    let mut event = String::new();
    let mut data = String::new();
    for line in body.lines() {
        if let Some(value) = line.strip_prefix("event:") {
            event = value.trim().to_owned();
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push_str(value.trim_start());
        }
    }
    (event, data)
}

#[tokio::test]
async fn sse_returns_200_with_event_stream_headers() {
    let base = spawn(sample(1)).await;
    let res = reqwest::Client::new()
        .get(format!("{base}/api/usage/stream"))
        .send()
        .await
        .unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get("content-type").unwrap().to_str().unwrap(),
        "text/event-stream"
    );
    assert_eq!(
        res.headers().get("cache-control").unwrap().to_str().unwrap(),
        "no-cache"
    );
    assert_eq!(
        res.headers().get("x-accel-buffering").unwrap().to_str().unwrap(),
        "no"
    );
}

#[tokio::test]
async fn usage_event_carries_valid_json() {
    let base = spawn(sample(2)).await;
    let body = reqwest::Client::new()
        .get(format!("{base}/api/usage/stream"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let (event, data) = parse_sse(&body);
    assert_eq!(event, "usage");
    let payload: Value = serde_json::from_str(&data).expect("data must be valid JSON");
    assert_eq!(payload["stats"]["totalRequests"], json!(2));
    assert_eq!(payload["stats"]["totalPromptTokens"], json!(20));
    assert!(payload["history"].is_array());
    assert!(payload["recent"].is_array());
}

#[tokio::test]
async fn history_is_capped_at_20_latest_entries() {
    let base = spawn(sample(25)).await;
    let body = reqwest::Client::new()
        .get(format!("{base}/api/usage/stream"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let (_, data) = parse_sse(&body);
    let payload: Value = serde_json::from_str(&data).unwrap();
    let history = payload["history"].as_array().unwrap();
    assert_eq!(history.len(), 20);
    assert_eq!(history[0]["model"], "u24");
    assert_eq!(history[19]["model"], "u5");
    assert_eq!(payload["recent"].as_array().unwrap().len(), 20);
}

#[tokio::test]
async fn usage_event_never_leaks_secrets() {
    let base = spawn(sample(3)).await;
    let body = reqwest::Client::new()
        .get(format!("{base}/api/usage/stream"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    for forbidden in ["apiKey", "accessToken", "SUPER-SECRET", "BODY-SECRET", "messages"] {
        assert!(!body.contains(forbidden), "leaked {forbidden}: {body}");
    }
    let (_, data) = parse_sse(&body);
    let payload: Value = serde_json::from_str(&data).unwrap();
    for row in payload["recent"].as_array().unwrap() {
        let obj = row.as_object().unwrap();
        assert!(!obj.contains_key("apiKey"));
        assert!(!obj.contains_key("accessToken"));
        assert!(!obj.contains_key("request"));
    }
}
