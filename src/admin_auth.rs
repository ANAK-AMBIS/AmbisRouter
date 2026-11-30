//! Basic auth untuk dashboard /api/*. `/v1/*` memakai API key, tidak terpengaruh.

use axum::body::Body;
use axum::http::{header::AUTHORIZATION, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use serde_json::json;

pub async fn require_admin(req: Request<Body>, next: Next) -> Response {
    let Ok(password) = std::env::var("ADMIN_PASSWORD") else {
        return next.run(req).await;
    };
    if password.is_empty() {
        return next.run(req).await;
    }

    let authorized = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|v| base64::engine::general_purpose::STANDARD.decode(v).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|pair| pair.split_once(':').map(|(_, pass)| pass.to_owned()))
        .is_some_and(|pass| pass == password);

    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Basic realm=\"ambis-router\"")],
            json!({ "error": "unauthorized" }).to_string(),
        )
            .into_response();
    }
    next.run(req).await
}
