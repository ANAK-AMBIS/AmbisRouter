//! Endpoint chat gateway: /v1/chat/completions, /v1/messages, /v1/responses, /v1/responses/compact.
//! Provider tiruan di 127.0.0.1 merekam path, auth, dan body yang ia terima.

use ambis_router::{chat, database::Database, Combo, Components, Connection, Snapshot, StaticStore};
use axum::{
    body::Bytes,
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap, StatusCode, Uri},
    response::IntoResponse,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Default)]
struct Seen {
    path: String,
    auth: Option<String>,
    api_key: Option<String>,
    version: Option<String>,
    body: Vec<u8>,
}

async fn recorder(
    State(seen): State<Arc<Mutex<Seen>>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let mut s = seen.lock().unwrap();
    s.path = uri.path().to_owned();
    s.auth = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.api_key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.version = headers
        .get("anthropic-version")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    s.body = body.to_vec();
    Json(json!({ "ok": true }))
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn conn(provider: &str) -> Connection {
    Connection {
        id: "conn-1".into(),
        provider: provider.into(),
        auth_type: "apiKey".into(),
        name: None,
        email: None,
        priority: 0,
        is_active: true,
        data: json!({
            "baseUrl": "",
            "apiKey": "upstream-secret",
            "model": "unused",
        }),
    }
}

async fn spawn(connections: Vec<Connection>) -> (String, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let upstream = serve(Router::new().fallback(recorder).with_state(seen.clone())).await;
    let connections = connections
        .into_iter()
        .map(|mut c| {
            c.data["baseUrl"] = json!(format!("{upstream}/v1"));
            c
        })
        .collect();
    let app = Router::new()
        .nest("/v1", chat::router())
        .with_state(Arc::new(Components::from_store(
            Arc::new(StaticStore(Snapshot {
                connections,
                ..Default::default()
            })))));
    (serve(app).await, seen)
}

#[tokio::test]
async fn messages_posts_to_messages_with_x_api_key_and_translated_body() {
    let (base, seen) = spawn(vec![conn("anthropic")]).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/messages"))
        .json(&json!({
            "model": "anthropic/claude-3-sonnet",
            "messages": [{ "role": "user", "content": "halo" }],
            "max_tokens": 16,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.json::<Value>().await.unwrap()["ok"].as_bool().unwrap());

    let s = seen.lock().unwrap();
    assert_eq!(s.path, "/v1/messages");
    assert_eq!(s.api_key.as_deref(), Some("upstream-secret"));
    assert_eq!(s.version.as_deref(), Some("2023-06-01"));
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "claude-3-sonnet");
    assert_eq!(sent["messages"][0]["content"], "halo");
}

#[tokio::test]
async fn responses_posts_to_responses_with_bearer() {
    let (base, seen) = spawn(vec![conn("openai-responses")]).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/responses"))
        .json(&json!({
            "model": "openai-responses/gpt-4o",
            "input": [{ "role": "user", "content": "ringkas" }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let s = seen.lock().unwrap();
    assert_eq!(s.path, "/v1/responses");
    assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
    assert_eq!(s.api_key, None);
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["model"], "gpt-4o");
    assert_eq!(sent["input"][0]["content"], "ringkas");
}

#[tokio::test]
async fn compact_forwards_body_as_is_with_and_without_model() {
    let (base, seen) = spawn(vec![conn("openai-responses")]).await;
    let client = reqwest::Client::new();
    let body = json!({
        "model": "openai-responses/gpt-4o",
        "input": "ringkas percakapan",
        "custom_flag": 7,
    });
    let res = client
        .post(format!("{base}/v1/responses/compact"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.path, "/v1/responses/compact");
        assert_eq!(s.auth.as_deref(), Some("Bearer upstream-secret"));
        assert_eq!(serde_json::from_slice::<Value>(&s.body).unwrap(), body);
    }

    let no_model = json!({ "input": "tanpa model", "custom_flag": 9 });
    let res = client
        .post(format!("{base}/v1/responses/compact"))
        .json(&no_model)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let s = seen.lock().unwrap();
    assert_eq!(s.path, "/v1/responses/compact");
    assert_eq!(serde_json::from_slice::<Value>(&s.body).unwrap(), no_model);
}

#[tokio::test]
async fn missing_model_is_bad_request() {
    let (base, _) = spawn(vec![conn("anthropic")]).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/messages"))
        .json(&json!({ "messages": [{ "role": "user", "content": "halo" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["message"], "missing model");
}

/// Provider tiruan: kunci `bad-*` ditolak dengan 429, sisanya dijawab stream OpenAI.
async fn picky(State(calls): State<Arc<Mutex<Vec<String>>>>, headers: HeaderMap) -> impl IntoResponse {
    let key = headers[AUTHORIZATION].to_str().unwrap().trim_start_matches("Bearer ").to_string();
    calls.lock().unwrap().push(key.clone());
    if key.starts_with("bad-") {
        let body = json!({ "error": { "message": "kuota habis" } }).to_string();
        return (StatusCode::TOO_MANY_REQUESTS, [("content-type", "application/json")], body);
    }
    let sse = concat!(
        "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"halo\"}}]}\n\n",
        "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],",
        "\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":30}}}\n\n",
        "data: [DONE]\n\n"
    );
    (StatusCode::OK, [("content-type", "text/event-stream")], sse.to_string())
}

struct Gateway {
    base: String,
    calls: Arc<Mutex<Vec<String>>>,
    db: Arc<Database>,
}

/// Gateway dengan akun `(id, provider, kunci, prioritas)` di depan provider `picky`.
async fn gateway(accounts: &[(&str, &str, &str, i32)], edit: impl FnOnce(&mut Snapshot)) -> Gateway {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let upstream = serve(Router::new().fallback(picky).with_state(calls.clone())).await;
    let mut snap = Snapshot {
        connections: accounts
            .iter()
            .map(|(id, provider, key, priority)| Connection {
                id: id.to_string(),
                priority: *priority,
                data: json!({ "baseUrl": format!("{upstream}/v1"), "apiKey": key }),
                ..conn(provider)
            })
            .collect(),
        ..Default::default()
    };
    edit(&mut snap);
    let state = Components::from_store(Arc::new(StaticStore(snap)));
    let db = state.db.clone();
    let app = Router::new().nest("/v1", chat::router()).with_state(Arc::new(state));
    Gateway { base: serve(app).await, calls, db }
}

impl Gateway {
    async fn ask(&self, path: &str, model: &str) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("{}/v1/{path}", self.base))
            .json(&json!({
                "model": model, "stream": true, "max_tokens": 9,
                "messages": [{ "role": "user", "content": "halo" }],
            }))
            .send()
            .await
            .unwrap()
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

#[tokio::test]
async fn a_limited_account_hands_over_to_the_next_and_rests() {
    let gw = gateway(&[("a", "openai", "bad-1", 1), ("b", "openai", "ok-2", 2)], |_| {}).await;
    let res = gw.ask("chat/completions", "openai/m").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.text().await.unwrap().contains("halo"));
    assert_eq!(gw.calls(), ["bad-1", "ok-2"]);
    gw.ask("chat/completions", "openai/m").await.text().await.unwrap();
    assert_eq!(gw.calls(), ["ok-2"]);
}

#[tokio::test]
async fn real_tokens_are_recorded_when_the_stream_ends() {
    let gw = gateway(&[("a", "openai", "ok", 0)], |_| {}).await;
    let text = gw.ask("messages", "openai/m").await.text().await.unwrap();
    assert!(text.contains("message_stop"), "{text}");
    let rows = gw.db.recent_usage(10).unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        json!([row["promptTokens"], row["completionTokens"], row["cachedTokens"]]),
        json!([40, 2, 30])
    );
    assert_eq!(json!([row["status"], row["connectionId"], row["model"]]), json!([200, "a", "m"]));
}

#[tokio::test]
async fn when_every_account_fails_the_client_sees_the_provider_error() {
    let gw = gateway(&[("a", "openai", "bad-1", 1), ("b", "openai", "bad-2", 0)], |_| {}).await;
    let res = gw.ask("messages", "openai/m").await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"], json!({ "type": "rate_limit_error", "message": "kuota habis" }));
    assert_eq!(gw.calls(), ["bad-1", "bad-2"]);
    assert_eq!(gw.db.recent_usage(1).unwrap()[0]["status"], 429);
    // Semua akun sedang istirahat: satu yang paling cepat pulih tetap dicoba.
    let res = gw.ask("messages", "openai/m").await;
    assert_eq!(gw.calls().len(), 1);
    let wait: u64 = res.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
}

#[tokio::test]
async fn combo_moves_to_the_next_model() {
    let gw = gateway(&[("a", "openai", "bad-1", 0), ("b", "deepseek", "ok", 0)], |snap| {
        snap.combos.push(Combo {
            id: "combo-1".into(),
            name: "hemat".into(),
            kind: None,
            models: vec!["tidak-ada/x".into(), "openai/m".into(), "deepseek/m".into()],
        });
    })
    .await;
    assert_eq!(gw.ask("chat/completions", "hemat").await.status(), StatusCode::OK);
    assert_eq!(gw.calls(), ["bad-1", "ok"]);
}

#[tokio::test]
async fn a_combo_may_contain_aliases_and_other_combos() {
    let combo = |name: &str, models: &[&str]| Combo {
        id: name.into(),
        name: name.into(),
        kind: None,
        models: models.iter().map(|m| m.to_string()).collect(),
    };
    let gw = gateway(&[("a", "openai", "bad-1", 0), ("b", "deepseek", "ok", 0)], |snap| {
        snap.aliases.insert("murah".into(), "openai/m".into());
        snap.combos.push(combo("luar", &["murah", "dalam"]));
        snap.combos.push(combo("dalam", &["luar", "deepseek/m"]));
    })
    .await;
    assert_eq!(gw.ask("chat/completions", "luar").await.status(), StatusCode::OK);
    assert_eq!(gw.calls(), ["bad-1", "ok"]);
}

#[tokio::test]
async fn provider_alias_and_bare_model_names_find_the_account() {
    let gw = gateway(&[("a", "deepseek", "ds", 0), ("b", "codex", "cx", 0)], |_| {}).await;
    assert_eq!(gw.ask("chat/completions", "ds/m").await.status(), StatusCode::OK);
    assert_eq!(gw.calls(), ["ds"]);
    gw.ask("chat/completions", "gpt-5.5").await;
    assert_eq!(gw.calls().len(), 1);
}

#[tokio::test]
async fn a_dead_required_proxy_pool_blocks_the_request() {
    let pool = |strict| json!({ "id": "p", "proxyUrl": "http://127.0.0.1:9", "isActive": true, "strictProxy": strict });
    for (strict, status, calls) in [(true, StatusCode::BAD_GATEWAY, 0), (false, StatusCode::OK, 1)] {
        let gw = gateway(&[("a", "openai", "ok", 0)], |snap| {
            snap.connections[0].data["providerSpecificData"] = json!({ "proxyPoolId": "p" });
            snap.proxy_pools.push(pool(strict));
        })
        .await;
        assert_eq!(gw.ask("chat/completions", "openai/m").await.status(), status);
        assert_eq!(gw.calls().len(), calls);
    }
}

#[tokio::test]
async fn count_tokens_is_local() {
    let gw = gateway(&[], |_| {}).await;
    let res = gw.ask("messages/count_tokens", "apa/saja").await;
    assert_eq!(res.json::<Value>().await.unwrap(), json!({ "input_tokens": 1 }));
    let bad = reqwest::Client::new().post(format!("{}/v1/messages/count_tokens", gw.base)).body("{").send();
    assert_eq!(bad.await.unwrap().status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_provider_without_accounts_is_service_unavailable() {
    let gw = gateway(&[], |_| {}).await;
    let res = gw.ask("messages", "anthropic/claude-3-sonnet").await;
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["message"], "no active credentials for anthropic");
}
