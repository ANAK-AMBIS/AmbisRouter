use ambis_router::{
    admin_api::mcp_api, BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::{http::StatusCode, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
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

fn temp_usage_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-mcp-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn() -> String {
    let mut snap = Snapshot::default();
    snap.settings.extra = json!({
        "mcpPlugins": [{
            "name": "demo",
            "tools": ["alpha", "beta"],
            "command": "secret-command",
            "apiKey": "SHOULD-NOT-LEAK"
        }]
    });
    let store = Arc::new(MemStore(Mutex::new(snap)));
    let components = Components::with_config(store, temp_usage_path());
    let app = Router::new()
        .nest("/api", mcp_api::router())
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn rpc(base: &str, plugin: &str, body: Value) -> (StatusCode, Value) {
    let res = reqwest::Client::new()
        .post(format!("{base}/api/mcp/{plugin}/message"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = res.status();
    (status, res.json().await.unwrap())
}

#[tokio::test]
async fn initialize_returns_contract() {
    let base = spawn().await;
    let (status, body) = rpc(
        &base,
        "demo",
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "demo", "version": "0.1.0" }
            }
        })
    );
}

#[tokio::test]
async fn tools_list_returns_only_names() {
    let base = spawn().await;
    let (status, body) = rpc(
        &base,
        "demo",
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tools = body["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(names, vec!["alpha", "beta"]);
    let raw = body.to_string();
    assert!(!raw.contains("SHOULD-NOT-LEAK"), "secret leaked");
    assert!(!raw.contains("secret-command"), "command leaked");
}

#[tokio::test]
async fn tools_call_returns_stub() {
    let base = spawn().await;
    let (status, body) = rpc(
        &base,
        "demo",
        json!({
            "jsonrpc": "2.0",
            "id": "call-1",
            "method": "tools/call",
            "params": { "name": "alpha", "arguments": { "q": "x" } }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "jsonrpc": "2.0",
            "id": "call-1",
            "result": {
                "content": [{ "type": "text", "text": "stub" }],
                "isError": false
            }
        })
    );
}

#[tokio::test]
async fn unknown_method_returns_rpc_error() {
    let base = spawn().await;
    let (status, body) = rpc(
        &base,
        "demo",
        json!({ "jsonrpc": "2.0", "id": 9, "method": "resources/list" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["id"], 9);
    assert_eq!(body["error"]["code"], -32601);
    assert_eq!(body["error"]["message"], "Method not found");
    assert!(body.get("result").is_none());
}

#[tokio::test]
async fn invalid_plugin_returns_400() {
    let base = spawn().await;
    let (status, _) = rpc(
        &base,
        "bad.plugin",
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn sse_emits_endpoint_event() {
    let base = spawn().await;
    let res = reqwest::Client::new()
        .get(format!("{base}/api/mcp/demo/sse"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let text = res.text().await.unwrap();
    assert!(text.starts_with("event: endpoint\n"), "{text:?}");
    assert!(
        text.contains(&format!("data: {base}/api/mcp/demo/message\n\n")),
        "{text:?}"
    );
}
