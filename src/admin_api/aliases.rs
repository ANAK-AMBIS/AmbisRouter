use crate::{ApiError, ApiResult, Components};
use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    Ok(Json(json!(snap.aliases)))
}

pub async fn put(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    // ponytail: name/target dipakai apa adanya; tanpa trim atau normalisasi.
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad("name wajib"))?
        .to_owned();
    let target = body
        .get("target")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad("target wajib"))?
        .to_owned();

    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.aliases.insert(name, target);
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(snap.aliases)))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(name): Path<String>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    if snap.aliases.remove(&name).is_none() {
        return Err(ApiError::not_found(format!("alias '{name}' tidak ada")));
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(snap.aliases)))
}
