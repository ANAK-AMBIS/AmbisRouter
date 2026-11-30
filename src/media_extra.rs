//! Port endpoint util/media dari 9router: search, systemone, web/fetch,
//! messages/count_tokens, models/info. Lead: `nest("/v1", media_extra::router())`.
//!
//! Asumsi: `upstream_base` sudah termasuk `/v1` (lihat README), jadi path proxy
//! cukup `/search`, `/systemone`, `/web/fetch`, `/messages/count_tokens`.
//! `/web/fetch` tidak pernah mengambil URL target secara langsung — URL hanya
//! diteruskan ke upstream sebagai JSON.

use crate::{
    credentials, target_format, upstream_base, Components, Connection, Format, Snapshot,
};
use ambis_shared::providers::{self, ModelPreset};
use axum::{
    body::{Body, Bytes},
    extract::{Query, State},
    http::{
        header::{CONTENT_TYPE, AUTHORIZATION},
        HeaderMap, HeaderValue, StatusCode,
    },
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/search", post(search))
        .route("/systemone", post(systemone))
        .route("/messages/count_tokens", post(count_tokens))
        .route("/web/fetch", get(web_fetch).post(web_fetch))
        .route("/models/info", get(models_info))
}

#[derive(Deserialize)]
struct ProviderQuery {
    provider: Option<String>,
}

async fn search(
    State(state): State<Arc<Components>>,
    Query(query): Query<ProviderQuery>,
    body: Bytes,
) -> Response {
    proxy_json("/search", &state, &body, query.provider.as_deref()).await
}

async fn systemone(
    State(state): State<Arc<Components>>,
    Query(query): Query<ProviderQuery>,
    body: Bytes,
) -> Response {
    proxy_json("/systemone", &state, &body, query.provider.as_deref()).await
}

async fn count_tokens(
    State(state): State<Arc<Components>>,
    Query(query): Query<ProviderQuery>,
    body: Bytes,
) -> Response {
    proxy_json("/messages/count_tokens", &state, &body, query.provider.as_deref()).await
}

async fn proxy_json(
    path: &'static str,
    state: &Arc<Components>,
    raw: &[u8],
    query_hint: Option<&str>,
) -> Response {
    let body: Value = match serde_json::from_slice::<Value>(raw) {
        Ok(v) if v.is_object() => v,
        _ => return error_response(StatusCode::BAD_REQUEST, "invalid JSON object body"),
    };
    let requested = non_empty_str(body.get("model")).map(str::to_owned);
    let hint = query_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| non_empty_str(body.get("provider")))
        .map(str::to_owned);
    proxy(state, path, body, requested.as_deref(), hint.as_deref()).await
}

async fn proxy(
    state: &Arc<Components>,
    path: &'static str,
    body: Value,
    requested: Option<&str>,
    hint: Option<&str>,
) -> Response {
    let snap = state.loader.snapshot();
    let routes = match routes_for(state, &snap, requested, hint) {
        Ok(routes) => routes,
        Err(e) => return e,
    };
    if routes.is_empty() {
        return error_response(StatusCode::SERVICE_UNAVAILABLE, "no active connection");
    }
    let client = reqwest::Client::new();
    let mut last_status = StatusCode::SERVICE_UNAVAILABLE;

    for provider in routes {
        let Some(conn) = state.picker.pick(&snap, &provider) else {
            continue;
        };
        let Some(key) = key_of(&conn) else {
            last_status = StatusCode::SERVICE_UNAVAILABLE;
            continue;
        };
        let headers = match auth_headers(target_format(&provider, &conn), &key) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let url = format!(
            "{}{path}",
            upstream_base(&snap, &provider, &conn).trim_end_matches('/')
        );
        match client
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .headers(headers)
            .json(&body)
            .send()
            .await
        {
            Ok(res) => return copy_response(res).await,
            Err(_) => {
                last_status = StatusCode::BAD_GATEWAY;
                state
                    .picker
                    .mark_unavailable(&conn.id, Duration::from_secs(30));
            }
        };
    }
    error_response(last_status, "no available upstream")
}

fn routes_for(
    state: &Arc<Components>,
    snap: &Snapshot,
    requested: Option<&str>,
    hint: Option<&str>,
) -> Result<Vec<String>, Response> {
    if let Some(model) = requested {
        let routes = state
            .resolver
            .resolve(snap, model)
            .map_err(|e| error_response(StatusCode::BAD_REQUEST, &e.to_string()))?;
        Ok(state
            .combo
            .order(routes, snap)
            .into_iter()
            .map(|r| r.provider)
            .collect())
    } else if let Some(provider) = hint {
        Ok(vec![provider.to_owned()])
    } else {
        Ok(snap
            .connections
            .iter()
            .filter(|c| c.is_active)
            .map(|c| c.provider.clone())
            .collect())
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn key_of(conn: &Connection) -> Option<String> {
    let cred = credentials(conn);
    cred.api_key.or(cred.access_token)
}

fn auth_headers(target: Format, key: &str) -> Result<HeaderMap, Response> {
    let mut headers = HeaderMap::new();
    let bearer = HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| error_response(StatusCode::BAD_GATEWAY, "invalid credential header"))?;
    headers.insert(AUTHORIZATION, bearer);
    match target {
        Format::Claude => {
            let value = HeaderValue::from_str(key)
                .map_err(|_| error_response(StatusCode::BAD_GATEWAY, "invalid credential header"))?;
            headers.insert("x-api-key", value);
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        Format::Gemini => {
            let value = HeaderValue::from_str(key)
                .map_err(|_| error_response(StatusCode::BAD_GATEWAY, "invalid credential header"))?;
            headers.insert("x-goog-api-key", value);
        }
        _ => {}
    }
    Ok(headers)
}

async fn copy_response(upstream: reqwest::Response) -> Response {
    let status = upstream.status();
    let content_type = upstream
        .headers()
        .get(CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/json"));
    // ponytail: buffer penuh, bukan stream. Endpoint util di sini JSON kecil;
    // ganti bytes_stream() kalau upstream mulai mengirim payload besar.
    let bytes = match upstream.bytes().await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::BAD_GATEWAY, "upstream read failed"),
    };
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Body::from(bytes))
        .unwrap_or_else(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR, "response build failed"))
}

#[derive(Deserialize)]
struct FetchQuery {
    url: Option<String>,
}

async fn web_fetch(
    State(state): State<Arc<Components>>,
    Query(query): Query<FetchQuery>,
    body: Bytes,
) -> Response {
    let mut body: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&body) {
            Ok(v) if v.is_object() => v,
            _ => return error_response(StatusCode::BAD_REQUEST, "invalid JSON object body"),
        }
    };
    let url = query
        .url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| non_empty_str(body.get("url")).map(str::to_owned));
    let Some(url) = url else {
        return error_response(StatusCode::BAD_REQUEST, "missing url");
    };
    let parsed = match reqwest::Url::parse(&url) {
        Ok(u) => u,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "invalid URL"),
    };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return error_response(StatusCode::BAD_REQUEST, "unsupported URL scheme");
    }

    let object = body.as_object_mut().expect("body checked as object");
    object.insert("url".into(), json!(url));
    let hint = object
        .get("provider")
        .or_else(|| object.get("model"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    proxy(&state, "/web/fetch", body, None, hint.as_deref()).await
}

#[derive(Deserialize)]
struct InfoQuery {
    model: Option<String>,
}

async fn models_info(
    State(state): State<Arc<Components>>,
    Query(query): Query<InfoQuery>,
) -> Response {
    let Some(model) = query.model.filter(|s| !s.trim().is_empty()) else {
        return error_response(StatusCode::BAD_REQUEST, "missing model");
    };
    let snap = state.loader.snapshot();
    let (alias_part, model_id) = match model.split_once('/') {
        Some((a, m)) => (a, m),
        None => ("", model.as_str()),
    };
    let provider = providers::get(alias_part)
        .map(|p| p.id)
        .unwrap_or_else(|| if alias_part.is_empty() { "" } else { alias_part });
    let found = lookup_catalog(alias_part, model_id);
    let alias = alias_of(&snap, &format!("{provider}/{model_id}"))
        .or_else(|| alias_of(&snap, &format!("{alias_part}/{model_id}")));

    let mut out = json!({
        "model": model,
        "provider": provider,
        "exists": found.is_some(),
    });
    if let Some((name, kind)) = found {
        out["id"] = json!(format!("{provider}/{}", model_id));
        out["name"] = json!(name);
        out["kind"] = json!(kind);
    }
    if let Some(alias) = alias {
        out["alias"] = json!(alias);
    }
    Json(out).into_response()
}

fn lookup_catalog(alias: &str, model_id: &str) -> Option<(&'static str, &'static str)> {
    if model_id.is_empty() {
        return None;
    }
    let mut candidates: Vec<&str> = vec![alias];
    if let Some(preset) = providers::get(alias) {
        candidates.push(preset.id);
        candidates.push(preset.alias);
    }
    for candidate in candidates {
        if candidate.is_empty() {
            continue;
        }
        if let Some(m) = find_model(providers::models_for(candidate), model_id) {
            return Some((m.name, m.kind));
        }
    }
    // Model tanpa prefix provider: cari di seluruh katalog.
    for (_, models) in providers::PROVIDER_MODELS {
        if let Some(m) = find_model(models, model_id) {
            return Some((m.name, m.kind));
        }
    }
    None
}

fn find_model(models: &'static [ModelPreset], id: &str) -> Option<&'static ModelPreset> {
    models.iter().find(|m| m.id == id)
}

/// `aliases` bisa `alias -> fullModel` atau sebaliknya (quirk PUT /models).
fn alias_of(snap: &Snapshot, full: &str) -> Option<String> {
    snap.aliases.iter().find_map(|(k, v)| {
        if v == full {
            Some(k.clone())
        } else if k == full {
            Some(v.clone())
        } else {
            None
        }
    })
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}
