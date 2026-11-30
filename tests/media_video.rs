//! Proxy video: mock upstream lokal, tanpa jaringan nyata.

use ambis_router::{media_video, Components, Connection, Snapshot, StaticStore};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header::CONTENT_TYPE, HeaderMap, StatusCode, Uri},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

#[derive(Default)]
struct Seen {
    auth: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
    query: Option<String>,
    path: Option<String>,
}

fn remember(seen: &Arc<Mutex<Seen>>, headers: &HeaderMap, uri: &Uri, body: &Bytes) {
    let mut s = seen.lock().unwrap();
    s.auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.query = uri.query().map(str::to_owned);
    s.path = Some(uri.path().to_owned());
    s.body = body.to_vec();
}

async fn create_up(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Json<Value> {
    remember(&seen, &headers, &uri, &body);
    Json(json!({ "request_id": "req_abc", "status": "queued" }))
}

async fn status_up(
    State(seen): State<Arc<Mutex<Seen>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Json<Value> {
    remember(&seen, &headers, &uri, &Bytes::new());
    Json(json!({
        "request_id": id,
        "status": "completed",
        "video": { "url": "https://upstream.invalid/video.mp4" },
    }))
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
        "ambis-video-{tag}-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

async fn spawn(with_conn: bool) -> (String, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let upstream = serve(
        Router::new()
            .route("/v1/videos/generations", post(create_up))
            .route("/v1/videos/edits", post(create_up))
            .route("/v1/videos/extensions", post(create_up))
            .route("/v1/videos/{id}", get(status_up))
            .with_state(seen.clone()),
    )
    .await;

    let mut snapshot = Snapshot::default();
    if with_conn {
        let data = json!({
            "baseUrl": format!("{upstream}/v1"),
            "apiKey": "upstream-secret",
        });
        snapshot.connections.push(Connection {
            id: "conn-1".into(),
            provider: "xai".into(),
            auth_type: "apiKey".into(),
            name: None,
            email: None,
            priority: 0,
            is_active: true,
            data,
        });
    }
    let app = Router::new()
        .nest("/v1", media_video::router())
        .with_state(Arc::new(Components::from_store(
            Arc::new(StaticStore(snapshot)),
            temp_usage("core"),
        )));
    (serve(app).await, seen)
}

#[tokio::test]
async fn generations_proxies_and_replaces_model() {
    let (base, seen) = spawn(true).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/videos/generations"))
        .json(&json!({ "model": "xai/grok-imagine-video", "prompt": "a cat" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["request_id"], "req_abc");
    assert_eq!(body["status"], "queued");

    let s = seen.lock().unwrap();
    assert_eq!(s.path.as_deref(), Some("/v1/videos/generations"));
    assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "grok-imagine-video");
    assert_eq!(sent["prompt"], "a cat");
}

#[tokio::test]
async fn edits_forwards_multipart_unchanged() {
    let (base, seen) = spawn(true).await;
    let boundary = "----ambis-video-boundary";
    let multipart = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.mp4\"\r\n\
         Content-Type: video/mp4\r\n\r\nFAKEVIDEO\r\n--{b}\r\n\
         Content-Disposition: form-data; name=\"model\"\r\n\r\nxai/grok-imagine-video\r\n--{b}--\r\n",
        b = boundary
    );
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/videos/edits"))
        .header(CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
        .body(multipart.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let s = seen.lock().unwrap();
    assert_eq!(s.body, multipart.as_bytes());
    assert!(s
        .content_type
        .as_deref()
        .unwrap()
        .starts_with("multipart/form-data"));
    assert_eq!(s.query.as_deref(), Some("model=grok-imagine-video"));
    assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
}

#[tokio::test]
async fn extensions_proxies_to_upstream() {
    let (base, seen) = spawn(true).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/videos/extensions"))
        .json(&json!({ "model": "xai/grok-imagine-video", "prompt": "extend" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.json::<Value>().await.unwrap()["request_id"], "req_abc");

    let s = seen.lock().unwrap();
    assert_eq!(s.path.as_deref(), Some("/v1/videos/extensions"));
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "grok-imagine-video");
    assert_eq!(sent["prompt"], "extend");
}

#[tokio::test]
async fn status_get_forwards_to_upstream() {
    let (base, seen) = spawn(true).await;
    let res = reqwest::Client::new()
        .get(format!("{base}/v1/videos/req_abc?provider=xai"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["status"], "completed");
    assert_eq!(body["request_id"], "req_abc");

    let s = seen.lock().unwrap();
    assert_eq!(s.path.as_deref(), Some("/v1/videos/req_abc"));
    assert_eq!(s.query, None);
    assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
}

#[tokio::test]
async fn missing_model_is_bad_request() {
    let (base, _) = spawn(true).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/videos/generations"))
        .json(&json!({ "prompt": "a cat" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "missing model");
}
