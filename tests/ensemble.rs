//! Combo fusion dan smart di depan provider tiruan yang menjawab dengan nama modelnya.

use ambis_router::{chat, Combo, Components, Connection, Settings, Snapshot, StaticStore};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

type Bodies = Arc<Mutex<Vec<Value>>>;

async fn model(State(seen): State<Bodies>, Json(body): Json<Value>) -> Response {
    seen.lock().unwrap().push(body.clone());
    let name = body["model"].as_str().unwrap();
    let text = match name {
        "mati" => return (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "mati" } }))).into_response(),
        "lambat" => {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "terlambat".to_string()
        }
        // Memilih model yang disebut di pesan pengguna.
        "pemilih" => {
            let task = body["messages"][1]["content"].as_str().unwrap();
            let (choice, sure) = task.split_once(' ').unwrap();
            format!("{{\"choice\":\"openai/{choice}\",\"confidence\":{sure}}}")
        }
        name => format!("jawaban {name}"),
    };
    Json(json!({
        "id": "c", "model": name, "object": "chat.completion",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }],
    }))
    .into_response()
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn gateway(models: &[&str], config: Value) -> (String, Bodies) {
    let seen = Bodies::default();
    let upstream = serve(Router::new().fallback(model).with_state(seen.clone())).await;
    let snap = Snapshot {
        settings: Settings { extra: json!({ "comboStrategies": { "tim": config } }), ..Default::default() },
        connections: vec![Connection {
            id: "a".into(),
            provider: "openai".into(),
            auth_type: "apiKey".into(),
            name: None,
            email: None,
            priority: 1,
            is_active: true,
            data: json!({ "baseUrl": format!("{upstream}/v1"), "apiKey": "k" }),
        }],
        combos: vec![Combo {
            id: "tim".into(),
            name: "tim".into(),
            kind: None,
            models: models.iter().map(|m| format!("openai/{m}")).collect(),
        }],
        ..Default::default()
    };
    let state = Arc::new(Components::from_store(Arc::new(StaticStore(snap))));
    (serve(Router::new().nest("/v1", chat::router()).with_state(state)).await, seen)
}

/// Teks jawaban; `session` dikirim seperti klien yang mengenali percakapannya.
async fn ask(base: &str, text: &str, session: Option<&str>) -> String {
    let mut body = json!({
        "model": "tim",
        "messages": [{ "role": "user", "content": text }],
        "tools": [{ "type": "function", "function": { "name": "f", "parameters": {} } }],
    });
    if let Some(session) = session {
        body["prompt_cache_key"] = json!(session);
    }
    let url = format!("{base}/v1/chat/completions");
    let answer: Value = reqwest::Client::new().post(url).json(&body).send().await.unwrap().json().await.unwrap();
    answer["choices"][0]["message"]["content"].as_str().map_or(answer.to_string(), str::to_string)
}

#[tokio::test]
async fn fusion_gathers_answers_and_a_judge_writes_the_last_one() {
    let (base, seen) = gateway(
        &["satu", "mati", "dua", "lambat"],
        json!({ "fallbackStrategy": "fusion", "judgeModel": "openai/hakim", "fusionTuning": { "stragglerGraceMs": 100 } }),
    )
    .await;
    let started = Instant::now();
    assert_eq!(ask(&base, "halo", None).await, "jawaban hakim");
    assert!(started.elapsed() < Duration::from_secs(10), "model yang lambat tidak ditunggu");

    let seen = seen.lock().unwrap();
    let (judge, panel): (Vec<_>, Vec<_>) = seen.iter().partition(|body| body["model"] == "hakim");
    assert!(panel.iter().all(|body| body.get("tools").is_none()));
    assert!(judge[0]["tools"].is_array(), "jawaban akhir tetap boleh memakai alat");
    let prompt = judge[0]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("[Source 1]\njawaban satu") && prompt.contains("[Source 2]\njawaban dua"), "{prompt}");
}

#[tokio::test]
async fn fusion_with_one_answer_asks_that_model_directly() {
    let (base, seen) = gateway(&["mati", "satu"], json!({ "fallbackStrategy": "fusion" })).await;
    assert_eq!(ask(&base, "halo", None).await, "jawaban satu");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.last().unwrap()["messages"].as_array().unwrap().len(), 1, "tanpa pesan untuk hakim");
}

#[tokio::test]
async fn smart_follows_the_chooser_and_keeps_a_session_on_its_model() {
    let config = json!({ "fallbackStrategy": "smart", "routerModel": "openai/pemilih" });
    let (base, _) = gateway(&["satu", "dua", "tiga"], config).await;
    assert_eq!(ask(&base, "dua 0.9", Some("s")).await, "jawaban dua");
    // Pemilihnya ragu: percakapan tetap di model yang sama, percakapan lain memakai urutan biasa.
    assert_eq!(ask(&base, "tiga 0.5", Some("s")).await, "jawaban dua");
    assert_eq!(ask(&base, "tiga 0.5", Some("lain")).await, "jawaban satu");
    assert_eq!(ask(&base, "tiga 0.95", Some("s")).await, "jawaban tiga");
    // Pilihan di luar daftar diabaikan.
    assert_eq!(ask(&base, "asing 1", None).await, "jawaban satu");
}

#[tokio::test]
async fn smart_without_a_chooser_uses_the_listed_order() {
    let (base, seen) = gateway(&["mati", "satu"], json!({ "fallbackStrategy": "smart" })).await;
    assert_eq!(ask(&base, "halo", None).await, "jawaban satu");
    assert_eq!(seen.lock().unwrap().len(), 2);
}
