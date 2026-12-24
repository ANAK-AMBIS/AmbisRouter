//! Halaman Console Log: log server yang tersimpan di memori, lalu baris baru begitu muncul.

use crate::{console_log, Components};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

pub fn router() -> Router<Arc<Components>> {
    Router::new().route("/logs", get(list).delete(clear)).route("/logs/stream", get(follow))
}

async fn list() -> Json<Value> {
    Json(json!({ "lines": console_log::follow().0 }))
}

async fn clear() -> Json<Value> {
    console_log::clear();
    Json(json!({ "success": true }))
}

/// Tiap pesan berisi satu baris; mulai dari yang tersimpan.
async fn follow() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (saved, live) = console_log::follow();
    let live = stream::unfold(live, |mut live| async move {
        loop {
            match live.recv().await {
                Ok(line) => return Some((line, live)),
                // Pembaca tertinggal: lanjut dari yang masih ada.
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return None,
            }
        }
    });
    let lines = stream::iter(saved).chain(live);
    Sse::new(lines.map(|line| Ok(Event::default().data(json!(line).to_string())))).keep_alive(KeepAlive::default())
}
