//! Login GitHub Copilot dan Gemini CLI, kunci Google Cloud untuk Vertex, chat Kiro, dan kuota.
//! Satu alamat tiruan menggantikan semua server login; ia membedakan langkah dari isi request.

use ambis_engine::stream::kiro::encode_frame;
use ambis_router::oauth::refresh::{fresh, Need, Tokens};
use ambis_router::{chat, database::Database, oauth, quota, Components, ConfigStore, Connection, Snapshot, WritableConfigStore};
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// (otorisasi, isi) tiap request dicatat.
async fn provider(State(seen): State<Seen>, request: Request) -> Response {
    let auth = request.headers().get("authorization").map_or("", |v| v.to_str().unwrap()).to_string();
    let body = axum::body::to_bytes(request.into_body(), 1 << 20).await.unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    let mut seen = seen.lock().unwrap();
    let polls = seen.iter().filter(|(_, b)| b.contains("device_code=")).count();
    seen.push((auth.clone(), body.clone()));
    if body.contains("conversationState") {
        let event = |kind, payload| encode_frame(&[(":message-type", "event"), (":event-type", kind)], &payload);
        let frames = [
            event("assistantResponseEvent", json!({ "content": "Halo dari Kiro" })),
            event("metricsEvent", json!({ "inputTokens": 12, "outputTokens": 3 })),
            event("messageStopEvent", json!({ "stopReason": "end_turn" })),
        ];
        return frames.concat().into_response();
    }
    let answer = match (body.as_str(), auth.as_str()) {
        (b, _) if b.contains("scope=read%3Auser") => json!({
            "device_code": "dev", "user_code": "AB-12", "verification_uri": "https://github.com/login/device", "interval": 5,
        }),
        (b, _) if b.contains("device_code=") && polls == 0 => json!({ "error": "authorization_pending" }),
        (b, _) if b.contains("device_code=") => json!({ "access_token": "gho" }),
        ("", "token gho") => json!({ "token": "copilot", "expires_at": 4_000_000_000_i64 }),
        ("", "Bearer gho") => json!({ "login": "budi", "id": 7 }),
        ("", "Bearer ya29") => json!({ "email": "budi@example.com" }),
        ("", "Bearer kuota") => json!({
            "five_hour": { "utilization": 40.0, "resets_at": "2030-01-01T00:00:00Z" },
            "seven_day": null,
        }),
        ("", "Bearer saldo") => json!({ "is_available": true, "balance_infos": [{ "currency": "usd", "total_balance": "4.5" }] }),
        ("", "Bearer jendela") => json!({
            "usage": { "limit": "200", "remaining": "50", "rolling": { "percent": 30, "resetsAt": "2030-01-01T00:00:00Z" } },
            "user": { "membership": { "level": "LEVEL_PRO" } },
        }),
        ("", "Bearer sisa") => json!({ "model_remains": [{
            "model_name": "MiniMax-M*", "current_interval_total_count": 100, "current_interval_usage_count": 25,
            "remains_time": 60_000, "current_weekly_remaining_percent": 80,
        }] }),
        ("", "Bearer kredit") => json!({
            "org": { "id": "o" }, "data": { "planId": "individual-pro" }, "credits": { "monthlyCredits": 7, "freeCredits": 1 },
            "windowLimits": { "fiveHour": { "used": 3, "cap": 12 } },
        }),
        (b, _) if b.contains("grant_type=") => json!({ "access_token": "ya29", "refresh_token": "1//r", "expires_in": 3600 }),
        (b, _) if b.contains("tierId") => json!({ "done": true, "response": { "cloudaicompanionProject": { "id": "proyek" } } }),
        _ => json!({ "allowedTiers": [{ "id": "free-tier", "isDefault": true }] }),
    };
    Json(answer).into_response()
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

struct Gateway {
    base: String,
    state: Arc<Components>,
    db: Arc<Database>,
    seen: Seen,
}

async fn gateway(connections: impl FnOnce(&str) -> Vec<Connection>) -> Gateway {
    let seen = Seen::default();
    let upstream = serve(Router::new().fallback(provider).with_state(seen.clone())).await;
    let db = Arc::new(Database::in_memory());
    db.save(&Snapshot { connections: connections(&upstream), ..Default::default() }).unwrap();
    let mut state = Components::with_config(db.clone());
    state.tokens = Tokens::with_endpoint(upstream);
    let state = Arc::new(state);
    let app = Router::new()
        .nest("/v1", chat::router())
        .nest("/api/oauth", oauth::router())
        .route("/api/usage/{id}", get(quota::show));
    Gateway { base: serve(app.with_state(state.clone())).await, state, db, seen }
}

fn conn(provider: &str, data: Value) -> Connection {
    Connection {
        id: format!("akun-{provider}"),
        provider: provider.into(),
        auth_type: "oauth".into(),
        name: None,
        email: None,
        priority: 1,
        is_active: true,
        data,
    }
}

impl Gateway {
    async fn get(&self, path: &str) -> Value {
        reqwest::get(format!("{}{path}", self.base)).await.unwrap().json().await.unwrap()
    }

    async fn poll(&self, provider: &str, code: &str) -> Value {
        let url = format!("{}/api/oauth/{provider}/poll", self.base);
        let body = json!({ "deviceCode": code });
        reqwest::Client::new().post(url).json(&body).send().await.unwrap().json().await.unwrap()
    }
}

#[tokio::test]
async fn github_login_waits_then_saves_a_copilot_account() {
    let gw = gateway(|_| vec![]).await;
    let start = gw.get("/api/oauth/github/device-code").await;
    assert_eq!((&start["state"], &start["user_code"]), (&json!("dev"), &json!("AB-12")));
    assert_eq!(gw.poll("github", "dev").await["pending"], true);
    let done = gw.poll("github", "dev").await;
    assert_eq!(done["success"], true, "{done}");
    assert!(!done.to_string().contains("gho") && !done.to_string().contains("\"copilot\""), "token bocor: {done}");
    let saved = &gw.db.load().unwrap().connections[0];
    assert_eq!((saved.name.as_deref(), &saved.data["accessToken"]), (Some("budi"), &json!("gho")));
    assert_eq!(saved.data["providerSpecificData"]["copilotToken"], "copilot");
}

#[tokio::test]
async fn gemini_login_returns_through_the_browser_and_finds_a_project() {
    let gw = gateway(|_| vec![]).await;
    let start = gw.get("/api/oauth/gemini-cli/device-code").await;
    let state = start["state"].as_str().unwrap();
    let page = start["authUrl"].as_str().unwrap();
    assert!(page.starts_with("https://accounts.google.com/") && page.contains("access_type=offline"), "{page}");
    assert_eq!(gw.poll("gemini-cli", state).await["pending"], true);

    let back = |state: &str| format!("{}/api/oauth/gemini-cli/callback?state={state}&code=4%2Fabc", gw.base);
    let html = reqwest::get(back("tebakan")).await.unwrap().text().await.unwrap();
    assert!(html.contains("Login tidak dikenal"));
    assert!(gw.seen.lock().unwrap().is_empty(), "kode dari state asing tidak boleh ditukar");
    let html = reqwest::get(back(state)).await.unwrap().text().await.unwrap();
    assert!(html.contains("Login berhasil"), "{html}");
    let html = reqwest::get(back(state)).await.unwrap().text().await.unwrap();
    assert!(html.contains("Login tidak dikenal"), "satu login hanya ditukar sekali");

    let done = gw.poll("gemini-cli", state).await;
    assert_eq!(done["success"], true, "{done}");
    assert!(!done.to_string().contains("ya29"), "token bocor");
    let saved = &gw.db.load().unwrap().connections[0];
    assert_eq!(saved.email.as_deref(), Some("budi@example.com"));
    assert_eq!(saved.data["providerSpecificData"]["projectId"], "proyek");
    assert_eq!(saved.data["refreshToken"], "1//r");
}

#[tokio::test]
async fn a_gcloud_key_becomes_a_vertex_token_that_stays_in_memory() {
    let key = json!({ "type": "authorized_user", "client_id": "c", "client_secret": "s", "refresh_token": "adc" });
    let gw = gateway(|_| vec![conn("vertex", json!({ "apiKey": key.to_string() }))]).await;
    let snap = Arc::new(gw.db.load().unwrap());
    let ready = fresh(&gw.state, &snap, snap.connections[0].clone(), Need::IfExpiring).await;
    assert_eq!(ready.data["accessToken"], "ya29");
    assert!(ready.data.get("refreshToken").is_none());
    assert!(gw.seen.lock().unwrap()[0].1.contains("refresh_token=adc"));
    // Salinan config berikutnya memakai token yang sama, tanpa menukar atau menyimpan apa pun.
    let again = fresh(&gw.state, &snap, snap.connections[0].clone(), Need::IfExpiring).await;
    assert_eq!(again.data["accessToken"], "ya29");
    assert_eq!(gw.seen.lock().unwrap().len(), 1);
    assert!(gw.db.load().unwrap().connections[0].data.get("accessToken").is_none());
}

#[tokio::test]
async fn kiro_answers_in_the_clients_own_format() {
    let gw = gateway(|base| {
        vec![conn("kiro", json!({ "baseUrl": base, "accessToken": "k", "expiresAt": "2099-01-01T00:00:00Z" }))]
    })
    .await;
    for (path, stream, marker) in [
        ("chat/completions", false, "\"content\":\"Halo dari Kiro\""),
        ("messages", false, "\"text\":\"Halo dari Kiro\""),
        ("messages", true, "content_block_delta"),
    ] {
        let body = json!({
            "model": "kiro/claude-sonnet-4.5", "stream": stream, "max_tokens": 50,
            "messages": [{ "role": "user", "content": "halo" }],
        });
        let url = format!("{}/v1/{path}", gw.base);
        let response = reqwest::Client::new().post(url).json(&body).send().await.unwrap();
        let (status, text) = (response.status(), response.text().await.unwrap());
        assert!(status.is_success() && text.contains(marker) && text.contains("Halo dari Kiro"), "{status} {text}");
    }
    let usage = &gw.state.db.recent_usage(1).unwrap()[0];
    assert_eq!((&usage["promptTokens"], &usage["completionTokens"]), (&json!(12), &json!(3)));
    assert!(usage["cost"].as_f64().unwrap() > 0.0, "{usage}");
}

#[tokio::test]
async fn balances_and_windows_are_read_per_provider() {
    let accounts = [("deepseek", "saldo"), ("kimi", "jendela"), ("opencode-go", "jendela"), ("minimax", "sisa"), ("commandcode", "kredit")];
    let gw = gateway(|_| {
        accounts.iter().map(|(id, key)| conn(id, json!(if *id == "kimi" { json!({ "accessToken": key }) } else { json!({ "apiKey": key }) }))).collect()
    })
    .await;
    let ask = async |id: &str| {
        let answer = gw.get(&format!("/api/usage/akun-{id}")).await;
        assert!(quota::supported(id) && answer["quotas"].is_object(), "{id}: {answer}");
        answer
    };
    let left = |answer: &Value, name: &str| answer["quotas"][name]["remaining"].as_f64().unwrap_or_else(|| panic!("{name}: {answer}"));
    let answer = ask("deepseek").await;
    assert_eq!((left(&answer, "saldo USD"), &answer["quotas"]["saldo USD"]["currency"]), (4.5, &json!("USD")));
    let answer = ask("kimi").await;
    assert_eq!((left(&answer, "mingguan"), &answer["plan"]), (50.0, &json!("pro")));
    assert_eq!(left(&ask("opencode-go").await, "berjalan"), 70.0);
    let answer = ask("minimax").await;
    assert_eq!((left(&answer, "seri M 5 jam"), left(&answer, "seri M 7 hari")), (75.0, 80.0));
    let answer = ask("commandcode").await;
    assert_eq!((left(&answer, "saldo"), left(&answer, "5 jam")), (8.0, 9.0));
}

#[tokio::test]
async fn quota_is_asked_once_and_reported_per_window() {
    let gw = gateway(|_| {
        vec![
            conn("claude", json!({ "accessToken": "kuota", "refreshToken": "r", "expiresAt": "2099-01-01T00:00:00Z" })),
            conn("openai", json!({ "apiKey": "sk" })),
        ]
    })
    .await;
    let answer = gw.get("/api/usage/akun-claude").await;
    assert_eq!(answer["quotas"]["5 jam"]["remaining"], 60.0, "{answer}");
    assert_eq!(answer["quotas"].as_object().unwrap().len(), 1);
    gw.get("/api/usage/akun-claude").await;
    assert_eq!(gw.seen.lock().unwrap().len(), 1);
    assert!(gw.get("/api/usage/akun-openai").await["message"].is_string());
}
