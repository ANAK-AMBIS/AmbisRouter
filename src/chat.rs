//! Endpoint chat: `/v1/chat/completions`, `/v1/messages`, `/v1/responses`.
//!
//! Ketiganya memakai satu jalur: format klien ditentukan alamat endpoint, engine menerjemahkan dan
//! mengirim, dan modul ini memilih akun, pindah akun saat gagal, serta mencatat pemakaian.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ambis_engine::chat_core::{
    error_body, handle_chat_core, ChatConnection, ChatError, ChatReply, ChatRequest,
};
use ambis_engine::registry::Registry;
use ambis_engine::wire::Format;
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{
        header::{CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER},
        HeaderMap, StatusCode,
    },
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};

use crate::{outbound, usage, Components, Connection, Route, Snapshot};

const COOLDOWN: Duration = Duration::from_secs(30);
/// Klien memutus koneksi sebelum jawaban selesai (konvensi nginx).
const CLIENT_CLOSED: u16 = 499;

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/chat/completions", post(chat_completions))
        .route("/messages", post(messages))
        .route("/messages/count_tokens", post(count_tokens))
        .route("/responses", post(responses))
        .route("/responses/compact", post(compact))
}

async fn chat_completions(State(state): State<Arc<Components>>, headers: HeaderMap, body: Bytes) -> Response {
    handle(state, &headers, &body, Format::Openai).await
}

async fn messages(State(state): State<Arc<Components>>, headers: HeaderMap, body: Bytes) -> Response {
    handle(state, &headers, &body, Format::Claude).await
}

async fn responses(State(state): State<Arc<Components>>, headers: HeaderMap, body: Bytes) -> Response {
    handle(state, &headers, &body, Format::OpenaiResponses).await
}

async fn handle(state: Arc<Components>, headers: &HeaderMap, raw: &[u8], client: Format) -> Response {
    let started = Instant::now();
    let bad = |message: &str| error_response(client, &ChatError::new(400, message));
    let body = match serde_json::from_slice::<Value>(raw) {
        Ok(body) if body.is_object() => body,
        Ok(_) => return bad("invalid JSON: body must be an object"),
        Err(e) => return bad(&format!("invalid JSON: {e}")),
    };
    let Some(requested) = body["model"].as_str().filter(|m| !m.is_empty()) else {
        return bad("missing model");
    };
    let snap = state.loader.snapshot();
    let routes = match state.resolver.resolve(&snap, requested) {
        Ok(routes) => state.combo.order(routes, &snap),
        Err(e) => return bad(&e.to_string()),
    };
    let headers: BTreeMap<String, String> = headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();

    let mut waiting = candidates(&state, &snap, &routes);
    let mut failure = {
        let names: Vec<&str> = routes.iter().map(|r| r.provider.as_str()).collect();
        ChatError::new(503, format!("no active credentials for {}", names.join(", ")))
    };
    let mut last = None;
    while !waiting.is_empty() {
        let Candidate { route, conn } = waiting.remove(0);
        let connection = chat_connection(&snap, &conn);
        let proxy = outbound::route_for(&snap, &conn);
        let result = handle_chat_core(ChatRequest {
            body: &body,
            client_format: client,
            provider: &conn.provider,
            model: &route.model,
            connection: &connection,
            headers: &headers,
            proxy: &proxy,
            retry: waiting.is_empty(),
        })
        .await;
        let recorder = usage::Recorder::new(&state, &route.model, &route.provider, Some(&conn.id), started);
        match result {
            Ok(ChatReply::Json { body, usage }) => {
                recorder.record(200, usage.as_ref());
                return Json(body).into_response();
            }
            Ok(ChatReply::Stream(stream)) => {
                let stream = stream.on_end(move |end| {
                    let status = match end.error {
                        Some((status, _)) => status,
                        None if end.completed => 200,
                        None => CLIENT_CLOSED,
                    };
                    recorder.record(status, end.usage.as_ref());
                });
                let stream = futures_util::StreamExt::map(stream, Ok::<_, std::convert::Infallible>);
                return (
                    [
                        (CONTENT_TYPE, "text/event-stream; charset=utf-8"),
                        (CACHE_CONTROL, "no-cache"),
                    ],
                    // Tanpa ini nginx menahan stream sampai selesai.
                    [("x-accel-buffering", "no")],
                    Body::from_stream(stream),
                )
                    .into_response();
            }
            Err(error) => {
                tracing::warn!(provider = %conn.provider, status = error.status, "percobaan chat gagal");
                if is_account_problem(error.status) {
                    if waiting.iter().any(|c| c.conn.provider == conn.provider) {
                        state.picker.mark_unavailable(&conn.id, COOLDOWN);
                    }
                } else {
                    // Akun lain akan menolak request yang sama; hanya model lain yang mungkin bisa.
                    waiting.retain(|c| {
                        (&c.route.provider, &c.route.model) != (&route.provider, &route.model)
                    });
                }
                last = Some(recorder);
                failure = error;
            }
        }
    }
    last.unwrap_or_else(|| usage::Recorder::new(&state, requested, "", None, started))
        .record(failure.status, None);
    error_response(client, &failure)
}

/// Kegagalan yang bisa hilang dengan akun lain: login, kuota, atau gangguan sementara.
fn is_account_problem(status: u16) -> bool {
    matches!(status, 401..=404 | 408 | 429) || (status >= 500 && status != 501)
}

struct Candidate {
    route: Route,
    conn: Connection,
}

/// Semua akun yang boleh dicoba, berurutan: akun sehat tiap route, lalu yang sedang istirahat.
fn candidates(state: &Components, snap: &Snapshot, routes: &[Route]) -> Vec<Candidate> {
    let (mut ready, mut resting) = (Vec::new(), Vec::new());
    for route in routes {
        let id = provider_id(&route.provider);
        let mut pool = Snapshot {
            connections: snap
                .connections
                .iter()
                .filter(|c| c.is_active && (c.provider == route.provider || c.provider == id))
                .cloned()
                .map(|c| Connection { provider: id.to_string(), ..c })
                .collect(),
            ..Default::default()
        };
        if pool.connections.is_empty() && Registry::global().get(id).is_some_and(|p| p.no_auth) {
            pool.connections.push(anonymous(id));
        }
        while let Some(conn) = state.picker.pick(&pool, id) {
            pool.connections.retain(|c| c.id != conn.id);
            ready.push(Candidate { route: route.clone(), conn });
        }
        pool.connections.sort_by_key(|c| std::cmp::Reverse(c.priority));
        resting.extend(pool.connections.into_iter().map(|conn| Candidate { route: route.clone(), conn }));
    }
    ready.append(&mut resting);
    ready
}

/// `cc/...` dan alias provider lain → id aslinya.
fn provider_id(name: &str) -> &str {
    Registry::global().get(name).map_or(name, |p| p.id.as_str())
}

/// Provider gratis tanpa akun tidak perlu didaftarkan dulu.
fn anonymous(provider: &str) -> Connection {
    Connection {
        id: format!("{provider}-noauth"),
        provider: provider.to_string(),
        auth_type: "none".into(),
        name: None,
        email: None,
        priority: 0,
        is_active: true,
        data: json!({}),
    }
}

fn chat_connection(snap: &Snapshot, conn: &Connection) -> ChatConnection {
    let node = crate::provider_node(snap, &conn.provider);
    let format = match conn.string("format").as_deref() {
        Some("anthropic") => Some(Format::Claude),
        Some(name) => name.parse().ok(),
        None => match node.and_then(|n| n.api_type.as_deref()) {
            Some("responses") => Some(Format::OpenaiResponses),
            Some("chat") => Some(Format::Openai),
            _ => None,
        },
    };
    // Preset yang hanya ada di katalog dashboard tetap punya alamat bawaan.
    let base_url = crate::custom_base(snap, &conn.provider, conn).or_else(|| {
        let known = Registry::global().get(&conn.provider).is_some();
        ambis_shared::providers::get(&conn.provider).filter(|_| !known).map(|p| p.base_url.to_string())
    });
    ChatConnection { data: conn.data.clone(), base_url, format }
}

fn error_response(client: Format, error: &ChatError) -> Response {
    let status = StatusCode::from_u16(error.status)
        .ok()
        .filter(|s| s.is_client_error() || s.is_server_error())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response = (status, Json(error_body(client, status.as_u16(), &error.message))).into_response();
    if let Some(wait) = error.retry_after.as_ref().and_then(|v| v.parse().ok()) {
        response.headers_mut().insert(RETRY_AFTER, wait);
    }
    response
}

/// `POST /v1/messages/count_tokens` — taksiran lokal, kira-kira empat huruf per token.
async fn count_tokens(body: Bytes) -> Response {
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return error_response(Format::Claude, &ChatError::new(400, "Invalid JSON body"));
    };
    let mut chars = value_chars(&body["system"]) + value_chars(&body["tools"]);
    for message in body["messages"].as_array().into_iter().flatten() {
        chars += match &message["content"] {
            Value::Array(blocks) => blocks.iter().map(block_chars).sum(),
            content => value_chars(content),
        };
    }
    Json(json!({ "input_tokens": chars.div_ceil(4) })).into_response()
}

fn block_chars(block: &Value) -> usize {
    match block["type"].as_str() {
        Some("text") => value_chars(&block["text"]),
        Some("tool_use") => value_chars(&block["name"]) + value_chars(&block["input"]),
        Some("tool_result") => value_chars(&block["content"]),
        Some("thinking") => value_chars(&block["thinking"]),
        _ => value_chars(block),
    }
}

fn value_chars(value: &Value) -> usize {
    match value {
        Value::Null => 0,
        Value::String(text) => text.chars().count(),
        Value::Array(items) => items.iter().map(value_chars).sum(),
        Value::Object(map) => map.iter().map(|(k, v)| k.chars().count() + value_chars(v)).sum(),
        other => other.to_string().len(),
    }
}

/// `POST /v1/responses/compact` — khusus provider Responses; body diteruskan apa adanya.
async fn compact(State(state): State<Arc<Components>>, raw: Bytes) -> Response {
    let started = Instant::now();
    let client = Format::OpenaiResponses;
    let fail = |status, message: &str| error_response(client, &ChatError::new(status, message));
    let Ok(body) = serde_json::from_slice::<Value>(&raw) else {
        return fail(400, "invalid JSON");
    };
    if !body.is_object() {
        return fail(400, "invalid JSON: body must be an object");
    }
    let snap = state.loader.snapshot();
    let attempts = match body["model"].as_str().filter(|m| !m.is_empty()) {
        Some(model) => match state.resolver.resolve(&snap, model) {
            Ok(routes) => candidates(&state, &snap, &state.combo.order(routes, &snap)),
            Err(e) => return fail(400, &e.to_string()),
        },
        // Tanpa model: koneksi aktif pertama.
        None => snap
            .connections
            .iter()
            .find(|c| c.is_active)
            .map(|conn| Candidate {
                route: Route { provider: conn.provider.clone(), model: String::new(), combo_name: None },
                conn: conn.clone(),
            })
            .into_iter()
            .collect(),
    };
    let mut last_error = (503, "no active credentials".to_string());
    for Candidate { route, conn } in attempts {
        let url = format!("{}/responses/compact", crate::upstream_base(&snap, &conn.provider, &conn));
        let mut request = outbound::client().post(url).header(CONTENT_TYPE, "application/json").body(raw.clone());
        let keys = crate::credentials(&conn);
        if let Some(key) = keys.api_key.or(keys.access_token) {
            request = request.bearer_auth(key);
        }
        let recorder = usage::Recorder::new(&state, &route.model, &route.provider, Some(&conn.id), started);
        match outbound::send(&snap, &conn, request).await {
            Ok(upstream) => {
                recorder.record(upstream.status().as_u16(), None);
                let kind = upstream.headers().get(CONTENT_TYPE).cloned();
                let mut response = Response::new(Body::empty());
                *response.status_mut() = upstream.status();
                if let Some(kind) = kind {
                    response.headers_mut().insert(CONTENT_TYPE, kind);
                }
                *response.body_mut() = Body::from_stream(upstream.bytes_stream());
                return response;
            }
            Err(message) => {
                state.picker.mark_unavailable(&conn.id, COOLDOWN);
                last_error = (502, message);
            }
        }
    }
    fail(last_error.0, &last_error.1)
}
