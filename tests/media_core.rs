//! Proxy media: mock upstream lokal, tanpa jaringan nyata.

use ambis_router::{media, Components, Connection, Snapshot, StaticStore};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header::CONTENT_TYPE, HeaderMap, StatusCode, Uri},
    response::IntoResponse,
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
    s.body = body.to_vec();
}

async fn embeddings_up(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Json<Value> {
    remember(&seen, &headers, &uri, &body);
    Json(json!({
        "object": "list",
        "data": [{ "object": "embedding", "index": 0, "embedding": [0.1, 0.2] }],
        "usage": { "prompt_tokens": 1, "total_tokens": 1 },
    }))
}

async fn images_up(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Json<Value> {
    remember(&seen, &headers, &uri, &body);
    Json(json!({
        "created": 1,
        "data": [{ "b64_json": "QUJD", "revised_prompt": "ok" }],
    }))
}

async fn speech_up(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    remember(&seen, &headers, &uri, &body);
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "audio/mpeg")],
        Body::from(vec![0u8, 1, 2, 3, 4]),
    )
}

async fn stt_up(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Json<Value> {
    remember(&seen, &headers, &uri, &body);
    Json(json!({ "text": "halo dunia" }))
}

async fn voices_up(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Json<Value> {
    remember(&seen, &headers, &uri, &body);
    Json(json!({
        "object": "list",
        "data": [{ "id": "voice-1", "name": "Voice One" }],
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
        "ambis-media-{tag}-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

async fn spawn(with_conn: bool) -> (String, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let upstream = serve(
        Router::new()
            .route("/v1/embeddings", post(embeddings_up))
            .route("/v1/images/generations", post(images_up))
            .route("/v1/audio/speech", post(speech_up))
            .route("/v1/audio/transcriptions", post(stt_up))
            .route("/v1/audio/voices", get(voices_up))
            .with_state(seen.clone()),
    )
    .await;

    let mut snapshot = Snapshot::default();
    if with_conn {
        let data = serde_json::json!({
            "baseUrl": format!("{upstream}/v1"),
            "apiKey": "upstream-secret",
            "model": "unused",
        });
        snapshot.connections.push(Connection {
            id: "conn-1".into(),
            provider: "openai".into(),
            auth_type: "apiKey".into(),
            name: None,
            email: None,
            priority: 0,
            is_active: true,
            data,
        });
    }
    let app = Router::new()
        .nest("/v1", media::router())
        .with_state(Arc::new(Components::from_store(
            Arc::new(StaticStore(snapshot)),
            temp_usage("core"),
        )));
    (serve(app).await, seen)
}

#[tokio::test]
async fn embeddings_proxies_replaces_model_and_uses_bearer() {
    let (base, seen) = spawn(true).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/embeddings"))
        .json(&json!({ "model": "openai/text-embedding-3-small", "input": "hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["data"][0]["embedding"][0], 0.1);

    let s = seen.lock().unwrap();
    assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    // request memakai id `provider/model`; upstream menerima `route.model`.
    assert_eq!(sent["model"], "text-embedding-3-small");
    assert_eq!(sent["input"], "hi");
}

#[tokio::test]
async fn embeddings_missing_model_is_bad_request() {
    let (base, _) = spawn(true).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/embeddings"))
        .json(&json!({ "input": "hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "missing model");
}

#[tokio::test]
async fn images_generations_returns_json_body() {
    let (base, seen) = spawn(true).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/images/generations"))
        .json(&json!({
            "model": "openai/dall-e-3",
            "prompt": "a cat",
            "n": 1,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["data"][0]["b64_json"], "QUJD");

    let s = seen.lock().unwrap();
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "dall-e-3");
    assert_eq!(sent["prompt"], "a cat");
    assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
}

#[tokio::test]
async fn audio_speech_forwards_audio_content_type() {
    let (base, seen) = spawn(true).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/audio/speech"))
        .json(&json!({
            "model": "openai/tts-1",
            "input": "halo",
            "voice": "alloy",
        }))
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
        .starts_with("audio/"));
    assert_eq!(res.bytes().await.unwrap().as_ref(), &[0, 1, 2, 3, 4]);

    let s = seen.lock().unwrap();
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "tts-1");
    assert_eq!(sent["voice"], "alloy");
}

#[tokio::test]
async fn audio_transcriptions_forwards_multipart_and_model_query() {
    let (base, seen) = spawn(true).await;
    let client = reqwest::Client::new();
    let boundary = "----ambis-test-boundary";
    let multipart = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\
         Content-Type: audio/wav\r\n\r\nRIFFfake\r\n--{b}\r\n\
         Content-Disposition: form-data; name=\"model\"\r\n\r\ngpt-4o-mini-transcribe\r\n--{b}--\r\n",
        b = boundary
    );

    let res = client
        .post(format!(
            "{base}/v1/audio/transcriptions?model=openai/gpt-4o-mini-transcribe"
        ))
        .header(
            CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(multipart.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["text"], "halo dunia");
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.body, multipart.as_bytes());
        assert!(s
            .content_type
            .as_deref()
            .unwrap()
            .starts_with("multipart/form-data"));
        assert_eq!(s.query.as_deref().unwrap(), "model=gpt-4o-mini-transcribe");
    }

    // Tanpa query: model diambil dari field multipart sederhana.
    let res = client
        .post(format!("{base}/v1/audio/transcriptions"))
        .header(
            CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(multipart.replace("gpt-4o-mini-transcribe", "whisper-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let s = seen.lock().unwrap();
    assert_eq!(s.query.as_deref().unwrap(), "model=whisper-1");
}

#[tokio::test]
async fn audio_voices_get_and_no_credentials() {
    let (base, seen) = spawn(true).await;
    let res = reqwest::Client::new()
        .get(format!("{base}/v1/audio/voices"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["object"], "list");
    assert_eq!(body["data"][0]["id"], "voice-1");
    assert_eq!(
        seen.lock().unwrap().auth.as_deref(),
        Some("Bearer upstream-secret")
    );

    let (base, _) = spawn(false).await;
    let res = reqwest::Client::new()
        .get(format!("{base}/v1/audio/voices"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], "No credentials for provider: any");
}
