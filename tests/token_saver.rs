//! Token Saver di jalur `/v1/chat/completions`: body yang sampai ke upstream sudah
//! dipadatkan (RTK) dan diberi sisipan system prompt, dan header bypass mematikannya.

use ambis_router::{router, Components, Connection, Snapshot, StaticStore};
use axum::{extract::State, response::IntoResponse, Json};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

type Seen = Arc<Mutex<Vec<Value>>>;

async fn serve(app: axum::Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn upstream(State(seen): State<Seen>, Json(body): Json<Value>) -> impl IntoResponse {
    seen.lock().unwrap().push(body);
    Json(json!({
        "id": "cmpl-1",
        "object": "chat.completion",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok" } }],
        "usage": { "prompt_tokens": 50, "completion_tokens": 1, "total_tokens": 51 }
    }))
}

async fn spawn(settings: Value) -> (String, Seen) {
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let upstream_base = serve(
        axum::Router::new()
            .route("/v1/chat/completions", axum::routing::post(upstream))
            .with_state(seen.clone()),
    )
    .await;
    let mut snapshot = Snapshot::default();
    snapshot.settings.require_api_key = false;
    snapshot.settings.apply(&settings);
    snapshot.connections.push(Connection {
        id: "acc-1".into(),
        provider: "openai".into(),
        auth_type: "apiKey".into(),
        name: None,
        email: None,
        priority: 1,
        is_active: true,
        data: json!({ "baseUrl": format!("{upstream_base}/v1"), "apiKey": "k" }),
    });
    let components = Components::from_store(Arc::new(StaticStore(snapshot)));
    (serve(router(components)).await, seen)
}

fn request_body() -> Value {
    let log: String = (0..600).map(|i| format!("test case_{i} ... ok\n")).collect();
    json!({
        "model": "openai/gpt-4o-mini",
        "messages": [
            { "role": "user", "content": "jalankan test" },
            { "role": "assistant", "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "sh", "arguments": "{}" } }] },
            { "role": "tool", "tool_call_id": "c1", "content": log }
        ]
    })
}

async fn send(base: &str, bypass: bool) {
    let mut req = reqwest::Client::new().post(format!("{base}/v1/chat/completions")).json(&request_body());
    if bypass {
        req = req.header("X-Ambis-Token-Saver", "off");
    }
    let res = req.send().await.unwrap();
    assert!(res.status().is_success(), "status {}", res.status());
    let _ = res.text().await;
}

#[tokio::test]
async fn compresses_tool_output_and_injects_prompts() {
    let (base, seen) = spawn(json!({
        "rtkEnabled": true,
        "cavemanEnabled": true, "cavemanLevel": "lite",
        "customPromptEnabled": true, "customPrompt": "Jawab dalam bahasa Indonesia."
    }))
    .await;
    send(&base, false).await;

    let bodies = seen.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    let messages = bodies[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], json!("system"));
    let system = messages[0]["content"].as_str().unwrap();
    assert!(system.contains("be concise"), "system: {system}");
    assert!(system.ends_with("Jawab dalam bahasa Indonesia."), "system: {system}");
    let tool = messages.iter().find(|m| m["role"] == json!("tool")).unwrap();
    let text = tool["content"].as_str().unwrap();
    assert!(text.contains("lines omitted"), "tool output harus dipadatkan");
    assert!(text.contains("test case_0 ... ok") && text.contains("test case_599 ... ok"));
}

#[tokio::test]
async fn bypass_header_and_default_settings_leave_body_alone() {
    let (base, seen) = spawn(json!({ "rtkEnabled": true, "cavemanEnabled": true })).await;
    send(&base, true).await;
    let (plain_base, plain_seen) = spawn(json!({})).await;
    send(&plain_base, false).await;

    for bodies in [seen.lock().unwrap().clone(), plain_seen.lock().unwrap().clone()] {
        let messages = bodies[0]["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], json!("user"));
        assert_eq!(messages[2]["content"], request_body()["messages"][2]["content"]);
    }
}
