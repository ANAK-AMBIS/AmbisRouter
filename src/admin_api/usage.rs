use crate::usage::read_events;
use crate::{ApiResult, Components};
use axum::extract::State;
use axum::Json;
use serde_json::json;
use std::sync::Arc;

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    // ponytail: file belum ada = belum ada usage. Cukup cek exists; tak perlu 500.
    if !state.usage_path.exists() {
        return Ok(Json(json!([])));
    }
    let events = read_events(&state.usage_path)?;
    Ok(Json(json!(events)))
}
