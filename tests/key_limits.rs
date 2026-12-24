//! Batas pemakaian, masa berlaku, dan daftar model per API key, lewat `/v1` dan `/api/keys`.

use ambis_router::{admin_api, database::Database, router, Components, Connection, WritableConfigStore};
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    response::Response,
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

struct Gateway {
    app: Router,
    /// `/api` tanpa login dashboard, yang punya test sendiri.
    admin: Router,
    state: Arc<Components>,
}

/// Provider tiruan yang selalu melaporkan 600 + 400 token.
async fn upstream() -> String {
    let app = Router::new().fallback(post(|| async {
        Json(json!({
            "id": "x", "object": "chat.completion", "model": "gpt-4o",
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 600, "completion_tokens": 400, "total_tokens": 1000 },
        }))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/v1")
}

async fn gateway() -> Gateway {
    let config = Arc::new(Database::in_memory());
    let mut state = Components::with_config(config.clone());
    // Aplikasi memakai satu database untuk config dan riwayat; test ini juga.
    state.db = config.clone();
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.connections.push(Connection {
        id: "akun".into(),
        provider: "openai".into(),
        auth_type: "apikey".into(),
        name: None,
        email: None,
        priority: 0,
        is_active: true,
        data: json!({ "apiKey": "sk-upstream", "baseUrl": upstream().await }),
    });
    config.save(&snap).unwrap();
    state.loader.invalidate();
    let state = Arc::new(state);
    let admin = Router::new().nest("/api", admin_api::router().with_state(state.clone()));
    Gateway { app: router(state.clone()), admin, state }
}

async fn body(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

impl Gateway {
    async fn send(&self, method: Method, path: &str, key: &str, content: Value) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", "application/json")
            .body(Body::from(content.to_string()))
            .unwrap();
        let app = if path.starts_with("/api") { &self.admin } else { &self.app };
        app.clone().oneshot(request).await.unwrap()
    }

    async fn chat(&self, key: &str, model: &str) -> Response {
        let content = json!({ "model": model, "messages": [{ "role": "user", "content": "halo" }] });
        self.send(Method::POST, "/v1/chat/completions", key, content).await
    }

    /// Buat key; hasilnya `(id, isi key)`.
    async fn key(&self, options: Value) -> (String, String) {
        let response = self.send(Method::POST, "/api/keys/generate", "", options).await;
        assert_eq!(response.status(), StatusCode::OK);
        let made = body(response).await;
        (made["id"].as_str().unwrap().into(), made["key"].as_str().unwrap().into())
    }

    async fn edit(&self, id: &str, change: Value) -> (StatusCode, Value) {
        let response = self.send(Method::PUT, &format!("/api/keys/{id}"), "", change).await;
        (response.status(), body(response).await)
    }
}

#[tokio::test]
async fn a_spent_key_gets_429_until_the_limit_is_raised() {
    let gw = gateway().await;
    let limit = |value: u32| json!({ "limit": { "type": "tokens", "value": value, "reset": "daily" } });
    let (id, key) = gw.key(json!({ "name": "Laptop", "limit": limit(1500)["limit"] })).await;
    let (_, other) = gw.key(json!({ "name": "Lain" })).await;

    assert_eq!(gw.chat(&key, "openai/gpt-4o").await.status(), StatusCode::OK);
    assert_eq!(gw.chat(&key, "openai/gpt-4o").await.status(), StatusCode::OK);
    let refused = gw.chat(&key, "openai/gpt-4o").await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.headers()["x-should-retry"], "false");
    let wait: i64 = refused.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=90_000).contains(&wait), "{wait}");
    let error = body(refused).await;
    assert_eq!(error["error"]["code"], "quota_exceeded");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("API key \"Laptop\" reached its daily limit of 1.5K tokens (2K tokens used)."), "{message}");

    // Yang tidak memakai jatah tetap jalan, dan key lain tidak ikut terhenti.
    assert_eq!(gw.send(Method::GET, "/v1/models", &key, json!(null)).await.status(), StatusCode::OK);
    assert_eq!(gw.chat(&other, "openai/gpt-4o").await.status(), StatusCode::OK);

    let list = body(gw.send(Method::GET, "/api/keys", "", json!(null)).await).await;
    let status = &list[0]["limitStatus"];
    assert_eq!((&status["used"], &status["blocked"]), (&json!(2000.0), &json!(true)));
    assert_eq!(list[1]["limitStatus"], Value::Null);
    assert!(!list.to_string().contains(&key), "daftar tidak memuat isi key");

    assert_eq!(gw.edit(&id, limit(5000)).await.0, StatusCode::OK);
    assert_eq!(gw.chat(&key, "openai/gpt-4o").await.status(), StatusCode::OK);

    let usage = body(gw.send(Method::GET, "/api/usage/keys", "", json!(null)).await).await;
    assert_eq!(usage["keys"][0]["requests"], 3);
    assert_eq!(usage["keys"][0]["promptTokens"], 1800);
    let one = body(gw.send(Method::GET, &format!("/api/usage/stats?keyId={id}"), "", json!(null)).await).await;
    assert_eq!((&one["totalRequests"], one["recentRequests"].as_array().unwrap().len()), (&json!(3), 3));
    let all = body(gw.send(Method::GET, "/api/usage/stats", "", json!(null)).await).await;
    assert_eq!(all["totalRequests"], 4);
    let unknown = gw.send(Method::GET, "/api/usage/stats?keyId=tidak-ada", "", json!(null)).await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_dollar_limit_counts_cost() {
    let gw = gateway().await;
    let limit = json!({ "type": "usd", "value": 0.001, "reset": "never" });
    let (_, key) = gw.key(json!({ "name": "Hemat", "limit": limit })).await;
    assert_eq!(gw.chat(&key, "openai/gpt-4o").await.status(), StatusCode::OK);
    let refused = gw.chat(&key, "openai/gpt-4o").await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.headers().get("retry-after").is_none(), "batas total tidak pulih sendiri");
    assert!(body(refused).await["error"]["message"].as_str().unwrap().contains("Raise the limit"));
}

#[tokio::test]
async fn expiry_applies_even_when_keys_are_optional() {
    let gw = gateway().await;
    let (id, key) = gw.key(json!({ "expiresAt": "2020-01-01T00:00:00Z" })).await;
    for required in [true, false] {
        let mut snap = gw.state.loader.snapshot().as_ref().clone();
        snap.settings.require_api_key = required;
        gw.state.config.save(&snap).unwrap();
        gw.state.loader.invalidate();
        for path in ["/v1/models", "/v1/chat/completions"] {
            let method = if path.ends_with("models") { Method::GET } else { Method::POST };
            let refused = gw.send(method, path, &key, json!({ "model": "openai/gpt-4o" })).await;
            assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(refused.headers()["x-should-retry"], "false");
            assert_eq!(body(refused).await["error"]["code"], "key_expired");
        }
    }
    assert_eq!(gw.edit(&id, json!({ "expiresAt": null })).await.0, StatusCode::OK);
    assert_eq!(gw.chat(&key, "openai/gpt-4o").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_restricted_key_reaches_only_its_models() {
    let gw = gateway().await;
    let (id, key) = gw.key(json!({})).await;
    let access = json!({ "access": { "restricted": true, "allow": ["openai/gpt-4o"] } });
    assert_eq!(gw.edit(&id, access).await.1["access_allow"], json!(["openai/gpt-4o"]));

    assert_eq!(gw.chat(&key, "openai/gpt-4o").await.status(), StatusCode::OK);
    for path in ["chat/completions", "messages", "responses", "responses/compact", "embeddings", "videos/generations"] {
        let content = json!({ "model": "openai/gpt-4o-mini", "messages": [], "input": "x" });
        let refused = gw.send(Method::POST, &format!("/v1/{path}"), &key, content).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let refused = gw.send(Method::POST, "/v1/web/fetch", &key, json!({ "url": "https://a.test" })).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let models = body(gw.send(Method::GET, "/v1/models", &key, json!(null)).await).await;
    assert_eq!(models["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn editing_touches_only_what_was_sent() {
    let gw = gateway().await;
    let limit = json!({ "type": "usd", "value": 5.0, "reset": "weekly" });
    let (id, key) = gw.key(json!({ "name": "A", "limit": limit })).await;
    let (_, after) = gw.edit(&id, json!({ "note": " punya Budi ", "isActive": false })).await;
    assert_eq!(after["note"], "punya Budi");
    assert_eq!((&after["name"], &after["limit"]), (&json!("A"), &limit));
    assert_eq!(gw.chat(&key, "openai/gpt-4o").await.status(), StatusCode::UNAUTHORIZED, "key dijeda");

    for bad in [
        json!({ "limit": { "type": "usd", "value": -1, "reset": "daily" } }),
        json!({ "expiresAt": "besok" }),
        json!({ "name": "x".repeat(101) }),
        json!({ "isActive": "ya" }),
    ] {
        assert_eq!(gw.edit(&id, bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(gw.edit("tidak-ada", json!({})).await.0, StatusCode::NOT_FOUND);
}
