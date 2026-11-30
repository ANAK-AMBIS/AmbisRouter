//! GET /api/usage/stream — SSE snapshot usage, port dari 9router
//! `src/app/api/usage/stream/route.js`.

use crate::{Components, Snapshot};
use axum::{
    extract::State,
    http::{
        header::{CACHE_CONTROL, CONTENT_TYPE},
        HeaderValue,
    },
    response::{
        sse::{Event, Sse},
        IntoResponse,
    },
};
use futures_util::stream;
use serde_json::{json, Map, Value};
use std::convert::Infallible;
use std::sync::Arc;

/// Allowlist field usage yang boleh dipancarkan. apiKey/token/request body sengaja
/// tidak masuk — turunan dari `Snapshot.usage_history` bisa membawa kredensial.
const SAFE_FIELDS: &[&str] = &[
    "id",
    "timestamp",
    "ts",
    "tsMs",
    "provider",
    "model",
    "connectionId",
    "connection_id",
    "endpoint",
    "promptTokens",
    "prompt_tokens",
    "completionTokens",
    "completion_tokens",
    "cachedTokens",
    "cached_tokens",
    "cost",
    "status",
    "durationMs",
    "latencyMs",
    "success",
];

fn sanitize(row: &Value) -> Value {
    let mut out = Map::new();
    if let Some(obj) = row.as_object() {
        for key in SAFE_FIELDS {
            if let Some(value) = obj.get(*key) {
                out.insert((*key).to_owned(), value.clone());
            }
        }
    }
    Value::Object(out)
}

fn num(row: &Value, keys: &[&str]) -> f64 {
    keys.iter()
        .find_map(|key| row.get(*key).and_then(Value::as_f64))
        .unwrap_or(0.0)
}

fn stats(snap: &Snapshot) -> Value {
    let (mut prompt, mut completion, mut cached, mut cost) = (0u64, 0u64, 0u64, 0.0f64);
    for row in &snap.usage_history {
        prompt += num(row, &["promptTokens", "prompt_tokens"]).max(0.0) as u64;
        completion += num(row, &["completionTokens", "completion_tokens"]).max(0.0) as u64;
        cached += num(row, &["cachedTokens", "cached_tokens"]).max(0.0) as u64;
        cost += num(row, &["cost"]);
    }
    json!({
        "totalRequests": snap.usage_history.len(),
        "totalPromptTokens": prompt,
        "totalCompletionTokens": completion,
        "totalCachedTokens": cached,
        "totalCost": cost,
        "activeRequests": 0,
        "pending": 0,
    })
}

/// GET /api/usage/stream.
///
/// ponytail: 9router menjaga stream long-lived — emitter `update`/`pending`,
/// quick push + full recalc, keepalive `: ping` tiap 25s. Di sini cukup satu
/// event `usage` berisi snapshot lalu stream ditutup. Upgrade: broadcast channel
/// (tokio::sync::broadcast) bila UI butuh push realtime.
pub async fn stream(State(state): State<Arc<Components>>) -> impl IntoResponse {
    let snap = state.loader.snapshot();
    let recent: Vec<Value> = snap
        .usage_history
        .iter()
        .rev()
        .take(20)
        .map(sanitize)
        .collect();
    let payload = json!({
        "stats": stats(&snap),
        "history": recent.clone(),
        "recent": recent,
    });

    let event = Event::default().event("usage").data(payload.to_string());
    let mut response = Sse::new(stream::iter(std::iter::once(Ok::<Event, Infallible>(event))))
        .into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert("X-Accel-Buffering", HeaderValue::from_static("no"));
    response
}
