//! Endpoint native /v1/messages, /v1/responses, /v1/responses/compact.
//! Mock upstream lokal: path, auth dan body terkirim direkam, tanpa jaringan nyata.

use ambis_router::{media_native, Components, Connection, Snapshot, StaticStore};
use axum::{
    body::Bytes,
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap, StatusCode, Uri},
    response::IntoResponse,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

#[derive(Default)]
struct Seen {
    path: String,
    auth: Option<String>,
    api_key: Option<String>,
    version: Option<String>,
    body: Vec<u8>,
}

async fn recorder(
    State(seen): State<Arc<Mutex<Seen>>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let mut s = seen.lock().unwrap();
    s.path = uri.path().to_owned();
    s.auth = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.api_key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.version = headers
        .get("anthropic-version")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.body = body.to_vec();
    Json(json!({ "ok": true }))
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn temp_usage(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-native-{tag}-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

fn conn(provider: &str) -> Connection {
    Connection {
        id: "conn-1".into(),
        provider: provider.into(),
        auth_type: "apiKey".into(),
        name: None,
        email: None,
        priority: 0,
        is_active: true,
        data: json!({
            "baseUrl": "",
            "apiKey": "upstream-secret",
            "model": "unused",
        }),
    }
}

async fn spawn(connections: Vec<Connection>) -> (String, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let upstream = serve(Router::new().fallback(recorder).with_state(seen.clone())).await;
    let connections = connections
        .into_iter()
        .map(|mut c| {
            c.data["baseUrl"] = json!(format!("{upstream}/v1"));
            c
        })
        .collect();
    let app = Router::new()
        .nest("/v1", media_native::router())
        .with_state(Arc::new(Components::from_store(
            Arc::new(StaticStore(Snapshot {
                connections,
                ..Default::default()
            })),
            temp_usage("native"),
        )));
    (serve(app).await, seen)
}

#[tokio::test]
async fn messages_posts_to_messages_with_x_api_key_and_translated_body() {
    let (base, seen) = spawn(vec![conn("anthropic")]).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/messages"))
        .json(&json!({
            "model": "anthropic/claude-3-sonnet",
            "messages": [{ "role": "user", "content": "halo" }],
            "max_tokens": 16,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.json::<Value>().await.unwrap()["ok"].as_bool().unwrap());

    let s = seen.lock().unwrap();
    assert_eq!(s.path, "/v1/messages");
    assert_eq!(s.api_key.as_deref(), Some("upstream-secret"));
    assert_eq!(s.version.as_deref(), Some("2023-06-01"));
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "claude-3-sonnet");
    assert_eq!(
        sent["messages"][0]["content"][0],
        json!({ "type": "text", "text": "halo" })
    );
}

#[tokio::test]
async fn responses_posts_to_responses_with_bearer() {
    let (base, seen) = spawn(vec![conn("openai-responses")]).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/responses"))
        .json(&json!({
            "model": "openai-responses/gpt-4o",
            "input": [{ "role": "user", "content": "ringkas" }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let s = seen.lock().unwrap();
    assert_eq!(s.path, "/v1/responses");
    assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
    assert_eq!(s.api_key, None);
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "gpt-4o");
    assert_eq!(sent["input"][0]["content"], "ringkas");
}

#[tokio::test]
async fn compact_forwards_body_as_is_with_and_without_model() {
    let (base, seen) = spawn(vec![conn("openai-responses")]).await;
    let client = reqwest::Client::new();
    let body = json!({
        "model": "openai-responses/gpt-4o",
        "input": "ringkas percakapan",
        "custom_flag": 7,
    });
    let res = client
        .post(format!("{base}/v1/responses/compact"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.path, "/v1/responses/compact");
        assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
        assert_eq!(serde_json::from_slice::<Value>(&s.body).unwrap(), body);
    }

    let no_model = json!({ "input": "tanpa model", "custom_flag": 9 });
    let res = client
        .post(format!("{base}/v1/responses/compact"))
        .json(&no_model)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let s = seen.lock().unwrap();
    assert_eq!(s.path, "/v1/responses/compact");
    assert_eq!(serde_json::from_slice::<Value>(&s.body).unwrap(), no_model);
}

#[tokio::test]
async fn missing_model_is_bad_request() {
    let (base, _) = spawn(vec![conn("anthropic")]).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/messages"))
        .json(&json!({ "messages": [{ "role": "user", "content": "halo" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "missing model");
}

#[tokio::test]
async fn no_credentials_is_service_unavailable() {
    let mut c = conn("anthropic");
    c.data = json!({ "baseUrl": "", "model": "unused" });
    let (base, seen) = spawn(vec![c]).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/messages"))
        .json(&json!({
            "model": "anthropic/claude-3-sonnet",
            "messages": [{ "role": "user", "content": "halo" }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "no active credentials for anthropic");
    assert!(seen.lock().unwrap().body.is_empty());
}
