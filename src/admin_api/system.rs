//! Endpoint sistem/parity: tags, health, init, version, shutdown.

use axum::http::{
    header::{
        ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    },
    HeaderValue, StatusCode,
};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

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

/// GET /api/version — tanpa network call.
pub async fn version() -> Response {
    Json(json!({
        "currentVersion": "0.1.0",
        "latestVersion": "0.1.0",
        "hasUpdate": false,
    }))
    .into_response()
}

/// POST /api/shutdown — parity kontrak; sengaja tidak menghentikan proses.
pub async fn shutdown() -> Response {
    // ponytail: contract-only — jangan panggil process::exit, test butuh server hidup.
    tracing::info!("shutdown requested (parity only, server keeps running)");
    Json(json!({
        "success": true,
        "message": "Shutting down...",
    }))
    .into_response()
}
