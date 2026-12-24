//! Login OAuth diperpanjang sendiri. Server tiruan hanya menerima tiap refresh token satu kali,
//! seperti Codex, Grok, dan MiniMax.

use ambis_router::oauth::refresh::{fresh, Need, Tokens};
use ambis_router::{chat, database::Database, Components, ConfigStore, Connection, Snapshot, WritableConfigStore};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Default)]
struct Provider {
    /// Refresh token nomor sekian yang berlaku; akses token yang diterima bernomor sama.
    current: usize,
    exchanges: Vec<String>,
    chats: Vec<String>,
}

type Shared = Arc<Mutex<Provider>>;

async fn token(State(provider): State<Shared>, request: Request) -> Response {
    let body = axum::body::to_bytes(request.into_body(), 1 << 20).await.unwrap();
    let sent = String::from_utf8(body.to_vec()).unwrap();
    // Beri waktu request lain untuk ikut mencoba menukar token yang sama.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let mut provider = provider.lock().unwrap();
    let valid = sent.contains(&format!("refresh-{}", provider.current));
    provider.exchanges.push(sent);
    if !valid {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" }))).into_response();
    }
    provider.current += 1;
    let n = provider.current;
    Json(json!({
        "access_token": format!("access-{n}"),
        "refresh_token": format!("refresh-{n}"),
        "expires_in": 3600,
    }))
    .into_response()
}

async fn answer(State(provider): State<Shared>, request: Request) -> Response {
    let key = request.headers()["authorization"].to_str().unwrap().trim_start_matches("Bearer ").to_string();
    let mut provider = provider.lock().unwrap();
    let valid = key == format!("access-{}", provider.current) || key == "cadangan";
    provider.chats.push(key);
    if !valid {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "token expired" } }))).into_response();
    }
    Json(json!({
        "id": "c", "model": "m", "object": "chat.completion",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "halo" }, "finish_reason": "stop" }],
    }))
    .into_response()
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
    provider: Shared,
}

/// Satu akun Kimi: jalur penukaran umum, dengan alamat chat yang bisa diganti.
fn account(base: &str, expires_at: Value) -> Connection {
    Connection {
        id: "akun".into(),
        provider: "kimi".into(),
        auth_type: "oauth".into(),
        name: None,
        email: None,
        priority: 1,
        is_active: true,
        data: json!({
            "baseUrl": format!("{base}/v1"),
            "accessToken": "access-0", "refreshToken": "refresh-0", "expiresAt": expires_at,
        }),
    }
}

async fn gateway(expires_at: Value, edit: impl FnOnce(&mut Snapshot, &str)) -> Gateway {
    let provider = Shared::default();
    let upstream =
        serve(Router::new().route("/token", post(token)).fallback(answer).with_state(provider.clone())).await;
    let mut snap = Snapshot { connections: vec![account(&upstream, expires_at)], ..Default::default() };
    edit(&mut snap, &upstream);
    let db = Arc::new(Database::in_memory());
    db.save(&snap).unwrap();
    let mut state = Components::with_config(db.clone());
    state.tokens = Tokens::with_endpoint(format!("{upstream}/token"));
    let state = Arc::new(state);
    let base = serve(Router::new().nest("/v1", chat::router()).with_state(state.clone())).await;
    Gateway { base, state, db, provider }
}

impl Gateway {
    async fn ask(&self) -> StatusCode {
        let body = json!({ "model": "kimi/m", "messages": [{ "role": "user", "content": "halo" }] });
        let url = format!("{}/v1/chat/completions", self.base);
        reqwest::Client::new().post(url).json(&body).send().await.unwrap().status()
    }

    fn saved(&self) -> Value {
        self.db.load().unwrap().connections[0].data["refreshToken"].clone()
    }

    fn seen(&self) -> (usize, Vec<String>) {
        let mut provider = self.provider.lock().unwrap();
        (std::mem::take(&mut provider.exchanges).len(), std::mem::take(&mut provider.chats))
    }
}

#[tokio::test]
async fn an_expired_login_is_renewed_before_the_request_and_saved() {
    let gw = gateway(json!("2020-01-01T00:00:00Z"), |_, _| {}).await;
    assert_eq!(gw.ask().await, StatusCode::OK);
    assert_eq!(gw.seen(), (1, vec!["access-1".to_string()]));
    assert_eq!(gw.saved(), "refresh-1");
    assert_eq!(gw.ask().await, StatusCode::OK);
    assert_eq!(gw.seen().0, 0, "token yang masih berlaku tidak ditukar lagi");
}

#[tokio::test]
async fn a_rejected_token_is_renewed_and_the_request_repeated() {
    // Umur token tidak diketahui, dan provider sudah tidak menerimanya.
    let gw = gateway(Value::Null, |snap, _| snap.connections[0].data["accessToken"] = json!("dicabut")).await;
    assert_eq!(gw.ask().await, StatusCode::OK);
    assert_eq!(gw.seen(), (1, vec!["dicabut".to_string(), "access-1".to_string()]));
    assert_eq!(gw.saved(), "refresh-1");
}

#[tokio::test]
async fn simultaneous_requests_exchange_the_token_once() {
    let gw = gateway(json!(1), |_, _| {}).await;
    let answers = futures_util::future::join_all((0..8).map(|_| gw.ask())).await;
    assert!(answers.iter().all(|status| *status == StatusCode::OK), "{answers:?}");
    assert_eq!(gw.seen().0, 1);
}

#[tokio::test]
async fn a_stale_config_does_not_bring_back_the_used_token() {
    let gw = gateway(json!(1), |_, _| {}).await;
    let old = gw.db.load().unwrap();
    assert_eq!(gw.ask().await, StatusCode::OK);
    // Dashboard menyimpan salinan yang dibacanya sebelum token ditukar.
    gw.db.save(&old).unwrap();
    gw.state.loader.invalidate();
    gw.seen();
    assert_eq!(gw.ask().await, StatusCode::OK);
    assert_eq!(gw.seen(), (0, vec!["access-1".to_string()]));
    assert_eq!(gw.saved(), "refresh-1");
}

#[tokio::test]
async fn a_dead_login_moves_on_to_the_next_account() {
    let gw = gateway(json!(1), |snap, base| {
        snap.connections[0].data["refreshToken"] = json!("mati");
        let mut spare = account(base, Value::Null);
        spare.id = "cadangan".into();
        spare.priority = 2;
        spare.data = json!({ "baseUrl": format!("{base}/v1"), "apiKey": "cadangan" });
        snap.connections.push(spare);
    })
    .await;
    // Provider belum pernah mengeluarkan access-0 yang berlaku.
    gw.provider.lock().unwrap().current = 5;
    assert_eq!(gw.ask().await, StatusCode::OK);
    assert_eq!(gw.seen(), (1, vec!["access-0".to_string(), "cadangan".to_string()]));
    let snap = gw.db.load().unwrap();
    assert!(gw.state.tokens.needs_login(&snap.connections[0]));
    // Refresh token yang sudah dinyatakan mati tidak dikirim lagi.
    fresh(&gw.state, &Arc::new(snap.clone()), snap.connections[0].clone(), Need::Rejected).await;
    assert_eq!(gw.seen().0, 0);
}
