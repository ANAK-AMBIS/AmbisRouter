use ambis_router::{
    admin_api::translator_api, BridgeError, Components, ConfigStore, Connection, Snapshot,
    WritableConfigStore,
};
use axum::{
    extract::State,
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        HeaderMap, StatusCode, Uri,
    },
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;

struct MemStore(Mutex<Snapshot>);

impl ConfigStore for MemStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

impl WritableConfigStore for MemStore {
    fn save(&self, snap: &Snapshot) -> Result<(), BridgeError> {
        *self.0.lock().unwrap() = snap.clone();
        Ok(())
    }

    fn import_from(&self, other: &dyn ConfigStore) -> Result<Snapshot, BridgeError> {
        let snap = other.load()?;
        self.save(&snap)?;
        Ok(snap)
    }
}

fn temp_usage_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-translator-{tag}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn(snapshot: Snapshot, tag: &str) -> (String, Arc<MemStore>) {
    let store = Arc::new(MemStore(Mutex::new(snapshot)));
    let components = Components::with_config(store.clone(), temp_usage_path(tag));
    let app = Router::new()
        .nest("/api", translator_api::router())
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, store)
}

#[derive(Clone, Default)]
struct Capture {
    auth: Arc<Mutex<Option<String>>>,
    path: Arc<Mutex<Option<String>>>,
    body: Arc<Mutex<Option<Value>>>,
}

async fn mock_upstream(
    State(capture): State<Capture>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    *capture.auth.lock().unwrap() = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    *capture.path.lock().unwrap() = Some(uri.path().to_owned());
    *capture.body.lock().unwrap() = Some(body);
    (
        StatusCode::CREATED,
        [(CONTENT_TYPE, "application/json")],
        r#"{"ok":true}"#,
    )
}

async fn mock_server(capture: Capture) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/chat/completions", post(mock_upstream))
        .with_state(capture);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

#[tokio::test]
async fn load_returns_empty_config_by_default() {
    let (base, _) = spawn(Snapshot::default(), "load").await;
    let body: Value = client()
        .get(format!("{base}/api/translator/load"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(body["success"], true);
    assert_eq!(body["config"], json!({}));
}

#[tokio::test]
async fn save_merges_and_load_persists() {
    let (base, store) = spawn(Snapshot::default(), "save").await;
    let url = format!("{base}/api/translator/save");

    let first: Value = client()
        .post(&url)
        .json(&json!({ "config": { "enabled": true, "nested": { "a": 1 } } }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["success"], true);
    assert_eq!(first["config"]["enabled"], true);

    let second: Value = client()
        .put(&url)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second["config"]["enabled"], false);
    assert_eq!(second["config"]["nested"]["a"], 1, "save must merge");

    let loaded: Value = client()
        .get(format!("{base}/api/translator/load"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(loaded["config"], second["config"]);
    assert_eq!(
        store.load().unwrap().settings.extra["translator"],
        second["config"]
    );
}

#[tokio::test]
async fn translate_openai_to_claude() {
    let (base, _) = spawn(Snapshot::default(), "translate").await;
    let body: Value = client()
        .post(format!("{base}/api/translator/translate"))
        .json(&json!({
            "messages": [{ "role": "user", "content": "hello" }],
            "model": "gpt-4o-mini",
            "to": "claude"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(body["from"], "openai");
    assert_eq!(body["to"], "claude");
    assert_eq!(body["translated"]["messages"][0]["role"], "user");
    assert_eq!(
        body["translated"]["messages"][0]["content"][0]["type"],
        "text"
    );
    assert_eq!(
        body["translated"]["messages"][0]["content"][0]["text"],
        "hello"
    );
}

#[tokio::test]
async fn send_proxies_via_active_connection_not_client_url() {
    let capture = Capture::default();
    let upstream = mock_server(capture.clone()).await;
    let snapshot = Snapshot {
        connections: vec![Connection {
            id: "conn-1".into(),
            provider: "mock".into(),
            auth_type: "apiKey".into(),
            name: None,
            email: None,
            priority: 0,
            is_active: true,
            data: json!({ "baseUrl": upstream, "apiKey": "upstream-secret" }),
        }],
        ..Default::default()
    };
    let (base, _) = spawn(snapshot, "send").await;

    let response = client()
        .post(format!("{base}/api/translator/send"))
        .json(&json!({
            "provider": "mock",
            "model": "m",
            "body": { "messages": [{ "role": "user", "content": "hi" }] },
            "url": "http://127.0.0.1:1/attacker"
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(response
        .headers()
        .get(CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("application/json"));
    assert_eq!(response.text().await.unwrap(), r#"{"ok":true}"#);
    assert_eq!(
        capture.auth.lock().unwrap().as_deref(),
        Some("Bearer upstream-secret")
    );
    assert_eq!(capture.path.lock().unwrap().as_deref(), Some("/chat/completions"));
    assert_eq!(
        capture.body.lock().unwrap().as_ref().unwrap()["messages"][0]["content"],
        "hi"
    );
}

#[tokio::test]
async fn console_log_records_metadata_without_secret() {
    let (base, _) = spawn(Snapshot::default(), "logs").await;
    client()
        .post(format!("{base}/api/translator/translate"))
        .json(&json!({
            "messages": [{ "role": "user", "content": "hello" }],
            "to": "claude",
            "apiKey": "TOPSECRET-TOKEN"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let body: Value = client()
        .get(format!("{base}/api/translator/console-logs"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(body["success"], true);
    let logs = body["logs"].as_array().expect("logs array");
    let entry = logs
        .iter()
        .find(|entry| entry["action"] == "translate")
        .expect("translate log present");
    assert_eq!(entry["status"], 200);
    assert!(entry["ts"].is_number());
    assert_eq!(entry.as_object().unwrap().len(), 3);
    assert!(!body.to_string().contains("TOPSECRET-TOKEN"));
}

#[tokio::test]
async fn sse_stream_emits_one_log_event_then_closes() {
    let (base, _) = spawn(Snapshot::default(), "sse").await;
    client()
        .post(format!("{base}/api/translator/translate"))
        .json(&json!({
            "messages": [{ "role": "user", "content": "ping" }],
            "to": "claude"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let response = client()
        .get(format!("{base}/api/translator/console-logs/stream"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(response
        .headers()
        .get(CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/event-stream"));

    let text = tokio::time::timeout(Duration::from_secs(5), response.text())
        .await
        .expect("stream must close")
        .unwrap();
    assert!(text.starts_with("event: log\n"), "{text}");
    let data = text
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .expect("data line");
    let log: Value = serde_json::from_str(data).unwrap();
    // Buffer global dipakai bersama test lain, jadi entry mana pun valid.
    assert!(log["action"] == "translate" || log["action"] == "send");
    assert!(log["ts"].is_number());
    assert!(log["status"].is_number());
}
