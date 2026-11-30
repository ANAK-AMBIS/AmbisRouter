//! Integrasi ringan untuk endpoint util/media. Mock axum lokal, tanpa jaringan nyata.

use ambis_router::media_extra;
use ambis_router::{Components, Connection, Snapshot, StaticStore};
use axum::{
    body::Bytes,
    extract::State,
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        HeaderMap, StatusCode, Uri,
    },
    response::IntoResponse,
    Router,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

fn temp_usage(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-media-{tag}-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

#[derive(Default)]
struct Capture {
    path: Mutex<Option<String>>,
    auth: Mutex<Option<String>>,
    x_api_key: Mutex<Option<String>>,
    x_google_key: Mutex<Option<String>>,
    api_version: Mutex<Option<String>>,
    body: Mutex<Option<Value>>,
}

async fn capture_upstream(
    State(c): State<Arc<Capture>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    *c.path.lock().unwrap() = Some(uri.path().to_owned());
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    *c.auth.lock().unwrap() = header(AUTHORIZATION.as_str());
    *c.x_api_key.lock().unwrap() = header("x-api-key");
    *c.x_google_key.lock().unwrap() = header("x-goog-api-key");
    *c.api_version.lock().unwrap() = header("anthropic-version");
    *c.body.lock().unwrap() = serde_json::from_slice(&body).ok();
    (
        StatusCode::ACCEPTED,
        [(CONTENT_TYPE, "application/x-media-test")],
        Bytes::from_static(br#"{"ok":true}"#),
    )
}

async fn spawn_upstream(c: Arc<Capture>) -> String {
    let app = Router::new()
        .fallback(capture_upstream)
        .with_state(c);
    serve(app).await
}

fn snapshot(base_url: &str, provider: &str, format: &str, key: &str, model: &str) -> Snapshot {
    let mut data = Map::new();
    data.insert("baseUrl".into(), json!(base_url));
    data.insert("apiKey".into(), json!(key));
    data.insert("format".into(), json!(format));
    data.insert("model".into(), json!(model));
    Snapshot {
        connections: vec![Connection {
            id: format!("conn-{provider}"),
            provider: provider.to_owned(),
            auth_type: "apiKey".into(),
            name: None,
            email: None,
            priority: 0,
            is_active: true,
            data: Value::Object(data),
        }],
        ..Default::default()
    }
}

async fn spawn_media(snap: Snapshot) -> String {
    let components = Components::from_store(Arc::new(StaticStore(snap)), temp_usage("media"));
    let app = Router::new()
        .nest("/v1", media_extra::router())
        .with_state(Arc::new(components));
    serve(app).await
}

#[tokio::test]
async fn search_proxies_to_mock_with_bearer_auth() {
    let capture = Arc::new(Capture::default());
    let upstream = spawn_upstream(capture.clone()).await;
    let snap = snapshot(
        &format!("{upstream}/v1"),
        "openai",
        "openai",
        "sk-search",
        "gpt-4o-mini",
    );
    let base = spawn_media(snap).await;

    let res = reqwest::Client::new()
        .post(format!("{base}/v1/search"))
        .json(&json!({ "model": "openai/gpt-4o-mini", "query": "cats" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    assert_eq!(
        res.headers().get(CONTENT_TYPE).unwrap().to_str().unwrap(),
        "application/x-media-test"
    );
    assert_eq!(res.text().await.unwrap(), r#"{"ok":true}"#);
    assert_eq!(capture.path.lock().unwrap().as_deref(), Some("/v1/search"));
    assert_eq!(
        capture.auth.lock().unwrap().as_deref(),
        Some("Bearer sk-search")
    );
    assert_eq!(capture.body.lock().unwrap().as_ref().unwrap()["query"], "cats");
}

#[tokio::test]
async fn systemone_proxies_with_gemini_key() {
    let capture = Arc::new(Capture::default());
    let upstream = spawn_upstream(capture.clone()).await;
    let snap = snapshot(
        &format!("{upstream}/v1"),
        "gemini",
        "gemini",
        "goog-secret",
        "gemini-2.5-pro",
    );
    let base = spawn_media(snap).await;

    let res = reqwest::Client::new()
        .post(format!("{base}/v1/systemone"))
        .json(&json!({
            "model": "gemini/gemini-2.5-pro",
            "state": {},
            "questions": {}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    assert_eq!(
        capture.path.lock().unwrap().as_deref(),
        Some("/v1/systemone")
    );
    assert_eq!(
        capture.x_google_key.lock().unwrap().as_deref(),
        Some("goog-secret")
    );
    assert_eq!(
        capture.auth.lock().unwrap().as_deref(),
        Some("Bearer goog-secret")
    );
}

#[tokio::test]
async fn web_fetch_rejects_bad_url_and_proxies_https() {
    let capture = Arc::new(Capture::default());
    let upstream = spawn_upstream(capture.clone()).await;
    let snap = snapshot(
        &format!("{upstream}/v1"),
        "openai",
        "openai",
        "sk-fetch",
        "gpt-4o-mini",
    );
    let base = spawn_media(snap).await;
    let client = reqwest::Client::new();

    for bad in ["file:///etc/passwd", "not-a-url", "ftp://example.com/x"] {
        let res = client
            .get(format!("{base}/v1/web/fetch"))
            .query(&[("url", bad)])
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad} should be rejected");
    }
    assert!(capture.body.lock().unwrap().is_none());

    let res = client
        .get(format!("{base}/v1/web/fetch"))
        .query(&[("url", "https://example.com/page")])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    assert_eq!(
        capture.path.lock().unwrap().as_deref(),
        Some("/v1/web/fetch")
    );
    assert_eq!(
        capture.body.lock().unwrap().as_ref().unwrap()["url"],
        "https://example.com/page"
    );
    assert_eq!(
        capture.auth.lock().unwrap().as_deref(),
        Some("Bearer sk-fetch")
    );

    let res = client
        .post(format!("{base}/v1/web/fetch"))
        .json(&json!({ "url": "https://example.com/post", "format": "markdown" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    assert_eq!(
        capture.body.lock().unwrap().as_ref().unwrap()["format"],
        "markdown"
    );
}

#[tokio::test]
async fn count_tokens_proxies_with_claude_key() {
    let capture = Arc::new(Capture::default());
    let upstream = spawn_upstream(capture.clone()).await;
    let snap = snapshot(
        &format!("{upstream}/v1"),
        "anthropic",
        "claude",
        "sk-ant-secret",
        "claude-sonnet-4-20250514",
    );
    let base = spawn_media(snap).await;

    let res = reqwest::Client::new()
        .post(format!("{base}/v1/messages/count_tokens"))
        .json(&json!({
            "model": "anthropic/claude-sonnet-4-20250514",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    assert_eq!(
        capture.path.lock().unwrap().as_deref(),
        Some("/v1/messages/count_tokens")
    );
    assert_eq!(
        capture.x_api_key.lock().unwrap().as_deref(),
        Some("sk-ant-secret")
    );
    assert_eq!(
        capture.api_version.lock().unwrap().as_deref(),
        Some("2023-06-01")
    );
    assert_eq!(
        capture.auth.lock().unwrap().as_deref(),
        Some("Bearer sk-ant-secret")
    );
}

#[tokio::test]
async fn models_info_uses_catalog_and_alias_without_network() {
    let mut snap = snapshot(
        "http://127.0.0.1:1/v1",
        "openai",
        "openai",
        "unused",
        "gpt-4o-mini",
    );
    snap.aliases = HashMap::from([(
        "mygpt".to_owned(),
        "openai/gpt-4o-mini".to_owned(),
    )]);
    let base = spawn_media(snap).await;
    let client = reqwest::Client::new();

    let found: Value = client
        .get(format!("{base}/v1/models/info"))
        .query(&[("model", "openai/gpt-4o-mini")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(found["exists"], true);
    assert_eq!(found["provider"], "openai");
    assert_eq!(found["alias"], "mygpt");
    assert_eq!(found["name"], "GPT-4o Mini");

    let missing: Value = client
        .get(format!("{base}/v1/models/info"))
        .query(&[("model", "nope/does-not-exist")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(missing["exists"], false);
    assert_eq!(missing["model"], "nope/does-not-exist");

    let bad = client
        .get(format!("{base}/v1/models/info"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
}
