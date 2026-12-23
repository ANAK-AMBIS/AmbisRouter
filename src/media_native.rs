//! Port endpoint native Anthropic Messages + OpenAI Responses dari 9router.
//! Sama seperti `chat()`, tapi path upstream ditentukan format target, bukan
//! `state.executor` (executor hardcode `/chat/completions`).
//!
//! Asumsi: `upstream_base` sudah mengandung prefix `/v1` dan menormalkan suffix
//! `/responses`, jadi path ditemukan dengan `base + path`.

use crate::{
    credentials, target_format, upstream_base, BridgeError, ByteStream, Components, Connection,
    Format, ResponseTranslator, Route, Snapshot, UsageEvent,
};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        HeaderValue, StatusCode,
    },
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/messages", post(messages))
        .route("/responses", post(responses))
        .route("/responses/compact", post(compact))
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

async fn messages(State(state): State<Arc<Components>>, body: Bytes) -> Response {
    native(&state, &body, false).await
}

async fn responses(State(state): State<Arc<Components>>, body: Bytes) -> Response {
    native(&state, &body, false).await
}

async fn compact(State(state): State<Arc<Components>>, body: Bytes) -> Response {
    native(&state, &body, true).await
}

async fn native(state: &Arc<Components>, raw: &[u8], compact: bool) -> Response {
    let started = Instant::now();
    let body: Value = match serde_json::from_slice::<Value>(raw) {
        Ok(v) if v.is_object() => v,
        _ => return error_response(StatusCode::BAD_REQUEST, "invalid JSON object body"),
    };
    let source = state.req_translator.detect(&body);
    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let snap = state.loader.snapshot();
    // compact tanpa model memakai koneksi aktif pertama apa adanya, bukan
    // hasil picker yang bisa diurutkan ulang oleh prioritas.
    let compact_conn = if compact && requested.is_none() {
        snap.connections.iter().find(|c| c.is_active).cloned()
    } else {
        None
    };
    let routes = match resolve(state, &snap, requested.as_deref(), compact) {
        Ok(routes) => routes,
        Err(e) => return e,
    };
    if routes.is_empty() {
        return error_response(StatusCode::SERVICE_UNAVAILABLE, "no available provider");
    }

    let mut last_error = String::from("no available provider");
    let mut last_status = StatusCode::SERVICE_UNAVAILABLE;

    for route in &routes {
        let Some(conn) = compact_conn
            .clone()
            .or_else(|| state.picker.pick(&snap, &route.provider))
        else {
            last_error = format!("no active credentials for {}", route.provider);
            continue;
        };
        let target = target_format(&route.provider, &conn);

        // ponytail: compact memakai body apa adanya (9router menandai `_compact`
        // sebelum handleChat). Endpoint lain diterjemahkan ke format target.
        let payload = if compact {
            raw.to_vec()
        } else {
            let mut translated = match state.req_translator.translate(&body, source, target) {
                Ok(v) => v,
                Err(_) => {
                    // pesan error tidak memuat body maupun kredensial.
                    last_error = "unsupported format translation".into();
                    continue;
                }
            };
            translated["model"] = json!(route.model);
            match serde_json::to_vec(&translated) {
                Ok(v) => v,
                Err(_) => {
                    last_error = "invalid request body".into();
                    continue;
                }
            }
        };

        let cred = credentials(&conn);
        let Some(key) = cred.api_key.or(cred.access_token) else {
            last_error = format!("no active credentials for {}", route.provider);
            continue;
        };
        let builder = match apply_auth(
            client()
                .post(format!(
                    "{}{}",
                    upstream_base(&snap, &route.provider, &conn),
                    upstream_path(target, compact)
                ))
                .header(CONTENT_TYPE, "application/json"),
            target,
            &key,
        ) {
            Ok(builder) => builder,
            Err(e) => return e,
        };

        match builder.body(payload).send().await {
            Ok(upstream) => {
                let status = upstream.status();
                let content_type = upstream
                    .headers()
                    .get(CONTENT_TYPE)
                    .cloned()
                    .unwrap_or_else(|| HeaderValue::from_static("application/json"));
                record_usage(
                    state,
                    &route.model,
                    &route.provider,
                    Some(&conn),
                    status,
                    started,
                );
                let stream = translated_stream(
                    upstream,
                    state.res_translator.clone(),
                    target,
                    source,
                );
                return Response::builder()
                    .status(status)
                    .header(CONTENT_TYPE, content_type)
                    .body(Body::from_stream(stream))
                    .unwrap_or_else(|_| {
                        error_response(StatusCode::INTERNAL_SERVER_ERROR, "response build failed")
                    });
            }
            Err(_) => {
                // ponytail: detail reqwest sengaja dibuang supaya token/URL tak bocor.
                last_error = "upstream request failed".into();
                last_status = StatusCode::BAD_GATEWAY;
                state
                    .picker
                    .mark_unavailable(&conn.id, Duration::from_secs(30));
            }
        }
    }

    record_usage(
        state,
        requested.as_deref().unwrap_or(""),
        "",
        None,
        last_status,
        started,
    );
    error_response(last_status, &last_error)
}

fn resolve(
    state: &Components,
    snap: &Snapshot,
    requested: Option<&str>,
    compact: bool,
) -> Result<Vec<Route>, Response> {
    let Some(requested) = requested else {
        // compact tanpa model: pakai koneksi aktif pertama (berurutan) sebagai fallback.
        if !compact {
            return Err(error_response(StatusCode::BAD_REQUEST, "missing model"));
        }
        return Ok(snap
            .connections
            .iter()
            .filter(|c| c.is_active)
            .take(1)
            .map(|c| Route {
                provider: c.provider.clone(),
                model: String::new(),
                combo_name: None,
            })
            .collect());
    };
    let routes = state
        .resolver
        .resolve(snap, requested)
        .map_err(|e| error_response(StatusCode::BAD_REQUEST, &e.to_string()))?;
    Ok(state.combo.order(routes, snap))
}

/// Path upstream berdasar format target, bukan endpoint incoming.
fn upstream_path(format: Format, compact: bool) -> &'static str {
    if compact {
        return "/responses/compact";
    }
    match format {
        Format::Claude => "/messages",
        Format::OpenAiResponses => "/responses",
        Format::Gemini => "/generateContent",
        // ponytail: Antigravity/format lain memakai path OpenAI;
        // tambahkan cabang bila upstreamnya punya endpoint sendiri.
        _ => "/chat/completions",
    }
}

fn apply_auth(
    builder: reqwest::RequestBuilder,
    format: Format,
    key: &str,
) -> Result<reqwest::RequestBuilder, Response> {
    let value = |v: String| {
        HeaderValue::from_str(&v)
            .map_err(|_| error_response(StatusCode::BAD_GATEWAY, "invalid credentials"))
    };
    Ok(match format {
        Format::Claude => builder
            .header("x-api-key", value(key.to_owned())?)
            .header("anthropic-version", "2023-06-01"),
        Format::Gemini => builder.header("x-goog-api-key", value(key.to_owned())?),
        _ => builder.header(AUTHORIZATION, value(format!("Bearer {key}"))?),
    })
}

/// Buffer frame SSE (`\n\n`), terjemahkan satu per satu kembali ke format source.
fn translated_stream(
    upstream: reqwest::Response,
    translator: Arc<dyn ResponseTranslator>,
    from: Format,
    to: Format,
) -> ByteStream {
    let chunks = upstream.bytes_stream().map(|c| c.map_err(BridgeError::from));
    if from == to {
        return Box::pin(chunks);
    }
    Box::pin(stream::unfold(
        (chunks, Vec::new(), false),
        move |(mut s, mut buf, done)| {
            let translator = translator.clone();
            async move {
                if done {
                    return None;
                }
                loop {
                    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
                        let frame: Vec<u8> = buf.drain(..pos + 2).collect();
                        let out = translator
                            .translate_frame(&frame, from, to)
                            .unwrap_or(frame);
                        return Some((Ok(Bytes::from(out)), (s, buf, false)));
                    }
                    match s.next().await {
                        Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                        Some(Err(e)) => return Some((Err(e), (s, buf, true))),
                        None => {
                            if buf.is_empty() {
                                return None;
                            }
                            let frame = std::mem::take(&mut buf);
                            let out = translator
                                .translate_frame(&frame, from, to)
                                .unwrap_or(frame);
                            return Some((Ok(Bytes::from(out)), (s, buf, true)));
                        }
                    }
                }
            }
        },
    ))
}

fn record_usage(
    state: &Components,
    model: &str,
    provider: &str,
    conn: Option<&Connection>,
    status: StatusCode,
    started: Instant,
) {
    let event = UsageEvent {
        ts_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        model: model.to_owned(),
        provider: provider.to_owned(),
        connection_id: conn.map(|c| c.id.clone()),
        status: status.as_u16(),
        latency_ms: started.elapsed().as_millis() as u64,
        prompt_tokens: 0,
        completion_tokens: 0,
        cached_tokens: 0,
        saved_tokens: 0,
    };
    let _ = state.usage.record(event);
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}
