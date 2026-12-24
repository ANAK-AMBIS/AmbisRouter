use crate::{ApiResult, Components};
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

/// Jumlah baris untuk tabel di dashboard; angka totalnya ada di `/api/usage/stats`.
const ROWS: usize = 1000;

/// GET /api/usage — request terbaru, yang terlama lebih dulu.
pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let rows: Vec<Value> = state
        .db
        .recent_usage(ROWS)?
        .iter()
        .rev()
        .map(|row| {
            let time = row["timestamp"].as_str().unwrap_or_default();
            json!({
                "ts_ms": chrono::DateTime::parse_from_rfc3339(time).map_or(0, |t| t.timestamp_millis()),
                "model": row["model"].as_str().unwrap_or_default(),
                "provider": row["provider"].as_str().unwrap_or_default(),
                "connection_id": row["connectionId"],
                "status": row["status"],
                "latency_ms": row["latencyMs"],
                "prompt_tokens": row["promptTokens"],
                "completion_tokens": row["completionTokens"],
                "cached_tokens": row["cachedTokens"],
                "saved_tokens": row["savedTokens"],
                "cost": row["cost"],
            })
        })
        .collect();
    Ok(Json(json!(rows)))
}
