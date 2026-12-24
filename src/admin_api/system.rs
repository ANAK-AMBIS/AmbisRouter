//! Endpoint sistem/parity: tags, health, init, version, shutdown.

use crate::update::{Stop, VERSION};
use crate::Components;
use axum::extract::State;
use axum::http::{
    header::{
        ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    },
    HeaderValue, StatusCode,
};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

fn json_cors(value: serde_json::Value) -> Response {
    let mut res = Json(value).into_response();
    res.headers_mut()
        .insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    res
}

fn options_cors() -> Response {
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut()
        .insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    res.headers_mut().insert(
        ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, OPTIONS"),
    );
    res.headers_mut()
        .insert(ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("*"));
    res
}

/// GET /api/tags — daftar model Ollama statis.
pub async fn tags() -> Response {
    json_cors(json!([
        { "name": "codellama", "model": "codellama" }
    ]))
}

pub async fn tags_options() -> Response {
    options_cors()
}

/// GET /api/health.
pub async fn health() -> Response {
    json_cors(json!({ "ok": true }))
}

pub async fn health_options() -> Response {
    options_cors()
}

/// GET /api/init — teks biasa tanpa state.
pub async fn init() -> Response {
    (StatusCode::OK, "Initialized").into_response()
}

/// GET /api/version — hasil pemeriksaan terakhir, tanpa network call.
pub async fn version(State(state): State<Arc<Components>>) -> Response {
    let latest = state.updater.as_ref().and_then(|updater| updater.available());
    Json(json!({
        "currentVersion": VERSION,
        "latestVersion": latest.as_deref().unwrap_or(VERSION),
        "hasUpdate": latest.is_some(),
    }))
    .into_response()
}

/// POST /api/shutdown.
pub async fn shutdown(State(state): State<Arc<Components>>) -> Response {
    if let Some(updater) = &state.updater {
        tracing::info!("dihentikan lewat API");
        updater.stop_soon(Stop::Quit);
    }
    Json(json!({
        "success": true,
        "message": "Shutting down...",
    }))
    .into_response()
}
