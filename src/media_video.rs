//! Port endpoint video 9router (xAI Grok Imagine shape): generations, edits,
//! extensions, dan poll status. Pattern proxy `media.rs` — reqwest langsung
//! karena `state.executor` pathnya hardcode `/chat/completions`.
//!
//! Lead: `nest("/v1", media_video::router())`. Path di sini relatif `/v1`.

use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{
        header::CONTENT_TYPE,
        HeaderMap, HeaderValue, StatusCode, Uri,
    },
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::{
    credentials, target_format, upstream_base, Components, Connection, Format, UsageEvent,
};

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/videos/generations", post(generations))
        .route("/videos/edits", post(edits))
        .route("/videos/extensions", post(extensions))
        .route("/videos/{id}", get(status))
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

async fn generations(
    State(state): State<Arc<Components>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_create(state, "generations", uri, headers, body).await
}

async fn edits(
    State(state): State<Arc<Components>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_create(state, "edits", uri, headers, body).await
}

async fn extensions(
    State(state): State<Arc<Components>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_create(state, "extensions", uri, headers, body).await
}

/// ponytail: 9router menjalankan job async + refresh token + retry 401/403 +
/// `x-9router-connection-id`; di sini cukup passthrough upstream sekali jalan.
/// Upgrade: tambah mapping task/poll bila provider selain xAI dipakai.
async fn proxy_create(
    state: Arc<Components>,
    action: &'static str,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let started = Instant::now();
    let pairs = query_pairs(uri.query());
    let content_type = headers
        .get(CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/json"));
    let is_json = content_type
        .to_str()
        .map(|v| v.contains("application/json"))
        .unwrap_or(false);

    let (requested, mut json_value) = if is_json {
        let value: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return error_response(StatusCode::BAD_REQUEST, "invalid JSON"),
        };
        let Some(model) = value.get("model").and_then(Value::as_str) else {
            return error_response(StatusCode::BAD_REQUEST, "missing model");
        };
        (model.to_owned(), Some(value))
    } else {
        // Body multipart tidak diparse: model dari query atau field teks `model`.
        let model = find_value(&pairs, "model")
            .map(str::to_owned)
            .or_else(|| multipart_model(&body, content_type.to_str().unwrap_or_default()));
        let Some(model) = model else {
            return error_response(StatusCode::BAD_REQUEST, "missing model");
        };
        (model, None)
    };

    let snap = state.loader.snapshot();
    let routes = match state.resolver.resolve(&snap, &requested) {
        Ok(routes) => state.combo.order(routes, &snap),
        Err(e) => return error_response(StatusCode::BAD_REQUEST, &e.to_string()),
    };

    let mut last_status = StatusCode::SERVICE_UNAVAILABLE;
    let mut last_error = "no credentials";

    for route in &routes {
        let Some(conn) = state.picker.pick(&snap, &route.provider) else {
            continue;
        };
        if key_of(&conn).is_none() {
            continue;
        }

        let mut request_pairs = pairs.clone();
        if !is_json {
            request_pairs.retain(|(k, _)| k != "model");
            request_pairs.push(("model".into(), route.model.clone()));
        }
        let url = match target_url(
            &upstream_base(&snap, &route.provider, &conn),
            &["videos", action],
            request_pairs,
        ) {
            Ok(url) => url,
            Err(e) => return e,
        };
        let builder = match apply_auth(
            client()
                .post(url)
                .header(CONTENT_TYPE, content_type.clone()),
            &conn,
            target_format(&route.provider, &conn),
        ) {
            Ok(builder) => builder,
            Err(e) => return e,
        };

        let sent = if let Some(value) = json_value.as_mut() {
            value["model"] = json!(route.model);
            match serde_json::to_vec(value) {
                Ok(payload) => builder.body(payload).send().await,
                Err(_) => {
                    last_error = "invalid request body";
                    last_status = StatusCode::BAD_REQUEST;
                    continue;
                }
            }
        } else {
            builder.body(body.clone()).send().await
        };

        match sent {
            Ok(upstream) => {
                let status = upstream.status();
                record(
                    &state,
                    &route.model,
                    &route.provider,
                    &conn,
                    status,
                    started,
                );
                // Body upstream tidak pernah masuk pesan error/log.
                return forward(upstream).await;
            }
            Err(_) => {
                // ponytail: detail reqwest sengaja dibuang supaya token/URL tidak bocor.
                last_error = "upstream request failed";
                last_status = StatusCode::BAD_GATEWAY;
                state
                    .picker
                    .mark_unavailable(&conn.id, Duration::from_secs(30));
            }
        }
    }

    error_response(last_status, last_error)
}

/// GET poll job: 9router menyematkan akun lewat `x-connection-id`; di sini
/// koneksi aktif pertama atau `?provider=`. URL berasal dari `upstream_base`
/// saja — tidak pernah fetch URL eksternal yang dikirim klien.
async fn status(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    uri: Uri,
) -> Response {
    let started = Instant::now();
    let snap = state.loader.snapshot();
    let pairs = query_pairs(uri.query());
    let provider = find_value(&pairs, "provider").map(str::to_owned);

    let conn = match &provider {
        Some(p) => state.picker.pick(&snap, p),
        None => snap.connections.iter().find(|c| c.is_active).cloned(),
    };
    let Some(conn) = conn else {
        return error_response(StatusCode::SERVICE_UNAVAILABLE, "no credentials");
    };
    if key_of(&conn).is_none() {
        return error_response(StatusCode::SERVICE_UNAVAILABLE, "no credentials");
    }

    let forwarded: Vec<(String, String)> =
        pairs.into_iter().filter(|(k, _)| k != "provider").collect();
    let url = match target_url(
        &upstream_base(&snap, &conn.provider, &conn),
        &["videos", &id],
        forwarded,
    ) {
        Ok(url) => url,
        Err(e) => return e,
    };
    let builder = match apply_auth(
        client().get(url),
        &conn,
        target_format(&conn.provider, &conn),
    ) {
        Ok(builder) => builder,
        Err(e) => return e,
    };

    match builder.send().await {
        Ok(upstream) => {
            let status = upstream.status();
            record(&state, "", &conn.provider, &conn, status, started);
            forward(upstream).await
        }
        Err(_) => error_response(StatusCode::BAD_GATEWAY, "upstream request failed"),
    }
}

fn key_of(conn: &Connection) -> Option<String> {
    let cred = credentials(conn);
    cred.api_key.or(cred.access_token)
}

fn apply_auth(
    builder: reqwest::RequestBuilder,
    conn: &Connection,
    format: Format,
) -> Result<reqwest::RequestBuilder, Response> {
    let cred = credentials(conn);
    let Some(key) = cred.api_key.or(cred.access_token) else {
        return Ok(builder);
    };
    let header = |value: String| {
        HeaderValue::from_str(&value)
            .map_err(|_| error_response(StatusCode::BAD_GATEWAY, "invalid upstream credentials"))
    };
    match format {
        Format::Claude => Ok(builder
            .header("x-api-key", header(key)?)
            .header("anthropic-version", "2023-06-01")),
        Format::Gemini => Ok(builder.header("x-goog-api-key", header(key)?)),
        _ => Ok(builder.header(
            axum::http::header::AUTHORIZATION,
            header(format!("Bearer {key}"))?,
        )),
    }
}

fn record(
    state: &Components,
    model: &str,
    provider: &str,
    conn: &Connection,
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
        connection_id: Some(conn.id.clone()),
        status: status.as_u16(),
        latency_ms: started.elapsed().as_millis() as u64,
        prompt_tokens: 0,
        completion_tokens: 0,
        cached_tokens: 0,
        saved_tokens: 0,
    };
    let _ = state.usage.record(event);
}

async fn forward(upstream: reqwest::Response) -> Response {
    let status = upstream.status();
    let content_type = upstream
        .headers()
        .get(CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/json"));
    let Ok(bytes) = upstream.bytes().await else {
        return error_response(StatusCode::BAD_GATEWAY, "upstream read failed");
    };
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Body::from(bytes))
        .expect("valid response builder")
}

fn query_pairs(query: Option<&str>) -> Vec<(String, String)> {
    let mut url = reqwest::Url::parse("http://local.invalid/").expect("static url");
    if let Some(query) = query {
        url.set_query(Some(query));
    }
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn find_value<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn target_url(
    base: &str,
    segments: &[&str],
    pairs: Vec<(String, String)>,
) -> Result<reqwest::Url, Response> {
    let mut url = reqwest::Url::parse(&format!("{}/", base.trim_end_matches('/')))
        .map_err(|_| error_response(StatusCode::BAD_GATEWAY, "invalid upstream base url"))?;
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().extend(segments.iter().copied());
    }
    if !pairs.is_empty() {
        url.query_pairs_mut()
            .clear()
            .extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    Ok(url)
}

/// Field teks `model` pada multipart. File tidak pernah dibaca/diparse.
fn multipart_model(body: &[u8], content_type: &str) -> Option<String> {
    let boundary = content_type.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        if key.eq_ignore_ascii_case("boundary") {
            Some(value.trim_matches('"').as_bytes().to_vec())
        } else {
            None
        }
    })?;
    let field = find_bytes(body, b"name=\"model\"")?;
    let start = find_bytes(&body[field..], b"\r\n\r\n")? + field + 4;
    let delimiter: Vec<u8> = [b"\r\n--".as_slice(), boundary.as_slice()].concat();
    let end = find_bytes(&body[start..], &delimiter)
        .map(|offset| start + offset)
        .unwrap_or(body.len());
    let value = std::str::from_utf8(&body[start..end]).ok()?.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
