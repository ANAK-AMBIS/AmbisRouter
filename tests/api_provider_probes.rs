//! Probe provider: mock upstream lokal, tanpa jaringan publik.

use ambis_router::{
    admin_api::provider_probes, Components, Connection, Snapshot, StaticStore,
};
use axum::{
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap, StatusCode, Uri},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

const SECRET: &str = "sk-probe-secret-123";

#[derive(Default)]
struct Seen {
    auth: Option<String>,
    path: Option<String>,
}

async fn models_ok(
    State(seen): State<Arc<Mutex<Seen>>>,
    headers: HeaderMap,
    uri: Uri,
) -> Json<Value> {
    let mut seen = seen.lock().unwrap();
    seen.auth = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    seen.path = Some(uri.path().to_owned());
    Json(json!({ "object": "list", "data": [] }))
}

async fn models_fail() -> (StatusCode, Json<Value>) {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "boom" })))
}

fn temp_usage() -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-provider-probes-{}-{nanos}.jsonl",
        std::process::id()
    ))
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn spawn<F>(build: F) -> (String, Arc<Mutex<Seen>>)
where
    F: FnOnce(&str) -> Snapshot,
{
    let seen = Arc::new(Mutex::new(Seen::default()));
    let upstream = serve(
        Router::new()
            .route("/v1/models", get(models_ok))
            .route("/v2/models", get(models_fail))
            .with_state(seen.clone()),
    )
    .await;
    let app = Router::new()
        .nest("/api", provider_probes::router())
        .with_state(Arc::new(Components::from_store(
            Arc::new(StaticStore(build(&upstream))),
            temp_usage(),
        )));
    (serve(app).await, seen)
}

fn connection(id: &str, provider: &str, upstream: &str, suffix: &str, model: &str) -> Connection {
    Connection {
        id: id.into(),
        provider: provider.into(),
        auth_type: "apikey".into(),
        name: None,
        email: None,
        priority: 0,
        is_active: true,
        data: json!({
            "baseUrl": format!("{upstream}{suffix}"),
            "apiKey": SECRET,
            "defaultModel": model,
        }),
    }
}

#[tokio::test]
async fn test_success_uses_snapshot_upstream_and_auth() {
    let (base, seen) = spawn(|up| {
        let mut snap = Snapshot::default();
        snap.connections
            .push(connection("conn-1", "openai", up, "/v1", "gpt-probe"));
        snap
    })
    .await;

    let res = reqwest::Client::new()
        .post(format!("{base}/api/providers/conn-1/test"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["status"], 200);
    assert_eq!(body["model"], "gpt-probe");
    assert!(body["latencyMs"].as_u64().is_some());
    assert!(!body.to_string().contains(SECRET));

    let seen = seen.lock().unwrap();
    assert_eq!(seen.auth.as_deref(), Some("Bearer sk-probe-secret-123"));
    assert_eq!(seen.path.as_deref(), Some("/v1/models"));
}

#[tokio::test]
async fn test_failure_returns_generic_error_without_upstream_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);

    let (base, _) = spawn(|up| {
        let mut snap = Snapshot::default();
        snap.connections
            .push(connection("conn-500", "openai", up, "/v2", "gpt-fail"));
        snap.connections
            .push(connection("conn-dead", "openai", &dead, "/v1", "gpt-dead"));
        snap
    })
    .await;
    let client = reqwest::Client::new();

    let res = client
        .post(format!("{base}/api/providers/conn-500/test"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["success"], false);
    assert_eq!(body["status"], 500);
    assert_eq!(body["error"], "provider test failed");
    assert!(!body.to_string().contains("boom"));
    assert!(!body.to_string().contains(SECRET));

    let res = client
        .post(format!("{base}/api/providers/conn-dead/test"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["success"], false);
    assert_eq!(body["status"], 0);
    assert_eq!(body["error"], "provider test failed");
    assert!(body["latencyMs"].as_u64().is_some_and(|ms| ms < 5_000));
}

#[tokio::test]
async fn test_models_lists_catalog_connection_and_custom_models() {
    let (base, _) = spawn(|up| {
        let mut snap = Snapshot::default();
        let mut conn = connection("conn-1", "openai", up, "/v1", "from-connection");
        conn.data["models"] = json!(["conn-only"]);
        snap.connections.push(conn);
        snap.custom_models.push(json!({
            "providerAlias": "openai",
            "id": "custom-only",
            "name": "Custom Only",
        }));
        snap.custom_models.push(json!({
            "providerAlias": "anthropic",
            "id": "other-provider",
        }));
        snap
    })
    .await;
    let client = reqwest::Client::new();

    for url in [
        format!("{base}/api/providers/conn-1/test-models"),
        format!("{base}/api/providers/conn-1/test-models?limit=100"),
    ] {
        let body: Value = client
            .get(&url)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let ids: Vec<&str> = body["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert!(ids.contains(&"gpt-4o"), "catalog model missing: {ids:?}");
        assert!(ids.contains(&"conn-only"), "connection model missing: {ids:?}");
        assert!(ids.contains(&"from-connection"), "default model missing: {ids:?}");
        assert!(ids.contains(&"custom-only"), "custom model missing: {ids:?}");
        assert!(!ids.contains(&"other-provider"));
    }

    let posted: Value = client
        .post(format!("{base}/api/providers/conn-1/test-models"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!posted["models"].as_array().unwrap().is_empty());

    let limited: Value = client
        .get(format!("{base}/api/providers/conn-1/test-models?limit=1"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(limited["models"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn validate_checks_required_fields_without_secret_leak() {
    let (base, _) = spawn(|_| Snapshot::default()).await;
    let client = reqwest::Client::new();
    let url = format!("{base}/api/providers/validate");

    let ok: Value = client
        .post(&url)
        .json(&json!({
            "provider": "openai",
            "data": { "apiKey": "sk-leak-check-999" },
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok["valid"], true);
    assert_eq!(ok["errors"].as_array().unwrap().len(), 0);
    assert!(!ok.to_string().contains("sk-leak-check-999"));

    let oauth: Value = client
        .post(&url)
        .json(&json!({ "provider": "codex", "authType": "oauth" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(oauth["valid"], true);

    let invalid: Value = client
        .post(&url)
        .json(&json!({ "data": { "apiKey": "sk-leak-check-999" } }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(invalid["valid"], false);
    let errors: Vec<&str> = invalid["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(errors.contains(&"provider is required"));
    assert!(!invalid.to_string().contains("sk-leak-check-999"));

    let no_key: Value = client
        .post(&url)
        .json(&json!({ "provider": "openai", "data": {} }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(no_key["valid"], false);
    let errors: Vec<&str> = no_key["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(errors.contains(&"apiKey is required"));
}

#[tokio::test]
async fn test_batch_keeps_input_order() {
    let (base, _) = spawn(|up| {
        let mut snap = Snapshot::default();
        snap.connections
            .push(connection("conn-bad", "openai", up, "/v2", "gpt-bad"));
        snap.connections
            .push(connection("conn-ok", "openai", up, "/v1", "gpt-ok"));
        snap
    })
    .await;

    let body: Value = reqwest::Client::new()
        .post(format!("{base}/api/providers/test-batch"))
        .json(&json!({ "ids": ["conn-bad", "conn-ok"] }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], "conn-bad");
    assert_eq!(results[0]["success"], false);
    assert_eq!(results[1]["id"], "conn-ok");
    assert_eq!(results[1]["success"], true);
    assert!(!body.to_string().contains(SECRET));
    assert!(!body.to_string().contains("boom"));
}

#[tokio::test]
async fn missing_provider_returns_404() {
    let (base, _) = spawn(|up| {
        let mut snap = Snapshot::default();
        snap.connections
            .push(connection("conn-1", "openai", up, "/v1", "gpt-probe"));
        snap
    })
    .await;
    let client = reqwest::Client::new();

    let res = client
        .get(format!("{base}/api/providers/nope/test-models"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = client
        .post(format!("{base}/api/providers/nope/test"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["success"], false);
    assert_eq!(body["error"], "provider not found");
    assert!(!body.to_string().contains(SECRET));
}
