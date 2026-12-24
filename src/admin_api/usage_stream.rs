//! GET /api/usage/stream — SSE snapshot usage, port dari 9router
//! `src/app/api/usage/stream/route.js`.

use crate::{ApiError, Components};
use axum::{
    extract::State,
    http::{
        header::{CACHE_CONTROL, CONTENT_TYPE},
        HeaderValue,
    },
    response::{
        sse::{Event, Sse},
        IntoResponse, Response,
    },
};
use futures_util::stream;
use serde_json::json;
use std::convert::Infallible;
use std::sync::Arc;

/// GET /api/usage/stream.
///
/// ponytail: 9router menjaga stream long-lived — emitter `update`/`pending`,
/// quick push + full recalc, keepalive `: ping` tiap 25s. Di sini cukup satu
/// event `usage` berisi snapshot lalu stream ditutup. Upgrade: broadcast channel
/// (tokio::sync::broadcast) bila UI butuh push realtime.
pub async fn stream(State(state): State<Arc<Components>>) -> Result<Response, ApiError> {
    // `recent_usage` tidak membawa API key maupun isi request.
    let recent = state.db.recent_usage(20)?;
    let stats = state.db.usage_stats(None, None)?;
    let payload = json!({
        "stats": {
            "totalRequests": stats["totalRequests"],
            "totalPromptTokens": stats["totalPromptTokens"],
            "totalCompletionTokens": stats["totalCompletionTokens"],
            "totalCachedTokens": stats["totalCachedTokens"],
            "totalCost": stats["totalCost"],
            "activeRequests": 0,
            "pending": 0,
        },
        "history": recent,
        "recent": recent,
    });

    let event = Event::default().event("usage").data(payload.to_string());
    let mut response = Sse::new(stream::iter(std::iter::once(Ok::<Event, Infallible>(event))))
        .into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert("X-Accel-Buffering", HeaderValue::from_static("no"));
    Ok(response)
}
