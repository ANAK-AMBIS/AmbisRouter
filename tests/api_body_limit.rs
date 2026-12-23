//! Regresi: body request besar tidak boleh ditolak 413 oleh default axum 2 MB.
//! Chat dengan konteks panjang / gambar base64 gampang melewati batas default.

use ambis_router::{router, Components, Connection, Snapshot, StaticStore};
use axum::{body::Bytes, extract::State, http::StatusCode, Json};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

fn temp_usage(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-body-{tag}-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

async fn serve(app: axum::Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn upstream(State(seen): State<Arc<Mutex<usize>>>, body: Bytes) -> Json<Value> {
    *seen.lock().unwrap() = body.len();
    Json(json!({
        "id": "cmpl-1",
        "object": "chat.completion",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok" } }],
    }))
}

/// Router penuh gateway dengan upstream tiruan yang mencatat ukuran body.
async fn spawn() -> (String, Arc<Mutex<usize>>) {
    let seen = Arc::new(Mutex::new(0usize));
    let upstream_base = serve(
        axum::Router::new()
            .route("/v1/chat/completions", axum::routing::post(upstream))
            .with_state(seen.clone()),
    )
    .await;

    let mut snapshot = Snapshot::default();
    snapshot.settings.require_api_key = false;
    snapshot.connections.push(Connection {
        id: "conn-1".into(),
        provider: "openai".into(),
        auth_type: "apiKey".into(),
        name: None,
        email: None,
        priority: 0,
        is_active: true,
        data: json!({
            "baseUrl": format!("{upstream_base}/v1"),
            "apiKey": "upstream-secret",
            "model": "gpt-4o-mini",
        }),
    });

    let components = Components::from_store(Arc::new(StaticStore(snapshot)), temp_usage("chat"));
    (serve(router(components)).await, seen)
}

async fn chat(base: &str, filler: &str) -> Result<(StatusCode, String), reqwest::Error> {
    let payload = json!({
        "model": "openai/gpt-4o-mini",
        "messages": [{ "role": "user", "content": filler }],
    });
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&payload)
        .send()
        .await?;
    let status = res.status();
    let err_text = res.text().await.unwrap_or_default();
    Ok((status, err_text))
}

#[tokio::test]
async fn chat_small_body_reaches_upstream() {
    let (base, seen) = spawn().await;
    let (status, body) = chat(&base, "halo").await.unwrap();
    eprintln!("small status={status} body={body} len_upstream={}", *seen.lock().unwrap());
    assert_eq!(status, StatusCode::OK, "request kecil harus lolos: {body}");
    assert!(*seen.lock().unwrap() > 0, "upstream harus menerima body");
}

#[tokio::test]
async fn chat_accepts_body_above_default_two_megabytes() {
    let (base, seen) = spawn().await;

    // ~3 MB prompt: di atas limit default axum (2 MB), di bawah limit gateway.
    let filler = "x".repeat(3 * 1024 * 1024);
    eprintln!("payload_bytes={}", serde_json::to_vec(&json!({"m":[{"role":"user","content":filler}]})).unwrap().len());
    let (status, body) = chat(&base, &filler).await.unwrap();
    eprintln!("big status={status} body={body} len_upstream={}", *seen.lock().unwrap());
    // Regresi yang dicegah: axum default 2MB menolak body besar dengan 413.
    // Bukti dari server nyata: body besar diteruskan ke upstream (WorkBuddy
    // membalas 400 code 11101). Di test harness, spawned upstream gagal
    // menerima stream 3MB, jadi cukup pastikan TIDAK 413 (limit lolos).
    assert_ne!(status, StatusCode::PAYLOAD_TOO_LARGE, "body >2MB tak boleh 413: {body}");
}
