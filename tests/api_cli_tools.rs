//! Halaman CLI Tools dan Console Log lewat HTTP, dengan folder pengguna sementara.

use ambis_router::admin_api::{cli_tools, logs};
use ambis_router::cli_tools::Machine;
use ambis_router::{console_log, database::Database, Components, Snapshot, WritableConfigStore};
use axum::Router;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn spawn(snap: Value) -> (String, Home) {
    let home = std::env::temp_dir().join(format!("ambis-api-cli-{}", ambis_router::secrets::random_text(8)));
    std::fs::create_dir_all(&home).unwrap();
    let db = Arc::new(Database::in_memory());
    db.save(&serde_json::from_value::<Snapshot>(snap).unwrap()).unwrap();
    let mut state = Components::with_config(db);
    state.machine = Some(Machine::at(&home, "http://127.0.0.1:20128"));
    let app = Router::new().merge(cli_tools::router()).merge(logs::router()).with_state(Arc::new(state));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, Home(home))
}

async fn post(url: String, body: Value) -> (u16, Value) {
    let answer = reqwest::Client::new().post(url).json(&body).send().await.unwrap();
    (answer.status().as_u16(), answer.json().await.unwrap())
}

fn snapshot(keys: Value) -> Value {
    json!({
        "connections": [{ "id": "c", "provider": "openai", "authType": "apikey", "isActive": true, "priority": 1, "data": { "apiKey": "sk" } }],
        "combos": [{ "id": "t", "name": "tim", "models": ["openai/gpt-5"] }],
        "api_keys": keys,
        "settings": { "requireApiKey": true },
    })
}

#[tokio::test]
async fn a_tool_is_connected_and_released() {
    let key = json!([{ "id": "a", "key": "sk-mati", "isActive": false }, { "id": "b", "key": "sk-router", "isActive": true }]);
    let (base, home) = spawn(snapshot(key)).await;
    let list: Value = reqwest::get(format!("{base}/cli-tools")).await.unwrap().json().await.unwrap();
    let ids: Vec<_> = list["tools"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude", "codex", "opencode", "cline", "copilot"]);
    assert!(!list.to_string().contains("sk-router"));

    let (status, answer) = post(format!("{base}/cli-tools/claude/apply"), json!({ "model": " tim ", "haiku": "" })).await;
    assert_eq!((status, &answer["tool"]["state"], &answer["tool"]["model"]), (200, &json!("connected"), &json!("tim")), "{answer}");
    let path = home.0.join(".claude/settings.json");
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(settings["env"]["ANTHROPIC_AUTH_TOKEN"], "sk-router");

    let (status, answer) = post(format!("{base}/cli-tools/claude/restore"), json!({})).await;
    assert_eq!((status, &answer["tool"]["state"]), (200, &json!("off")), "{answer}");
    assert!(!path.exists());
    assert_eq!(post(format!("{base}/cli-tools/claude/restore"), json!({})).await.0, 400);
    assert_eq!(post(format!("{base}/cli-tools/lain/apply"), json!({ "model": "tim" })).await.0, 404);
    assert_eq!(post(format!("{base}/cli-tools/claude/apply"), json!({ "model": "  " })).await.0, 400);
}

#[tokio::test]
async fn without_an_api_key_nothing_is_written() {
    let (base, home) = spawn(snapshot(json!([]))).await;
    let (status, answer) = post(format!("{base}/cli-tools/codex/apply"), json!({ "model": "tim" })).await;
    assert_eq!(status, 400);
    assert!(answer["error"].as_str().unwrap().contains("API key"), "{answer}");
    assert_eq!(std::fs::read_dir(&home.0).unwrap().count(), 0);
}

#[tokio::test]
async fn log_lines_arrive_while_the_page_is_open() {
    let (base, _home) = spawn(json!({})).await;
    console_log::push("INFO", "baris lama".into());
    let mut stream = reqwest::get(format!("{base}/logs/stream")).await.unwrap().bytes_stream();
    let mut seen = String::new();
    let mut wait_for = async |text: &str| {
        while !seen.contains(text) {
            let chunk = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.expect(text);
            seen.push_str(std::str::from_utf8(&chunk.unwrap().unwrap()).unwrap());
        }
    };
    wait_for("baris lama").await;
    console_log::push("WARN", "baris baru".into());
    wait_for("baris baru").await;
}
