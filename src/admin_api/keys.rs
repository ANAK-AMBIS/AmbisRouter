use crate::{ApiError, ApiKey, ApiResult, Components};
use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    // ponytail: key dikembalikan apa adanya untuk dashboard lokal; hash/mask saat dipakai lintas-user.
    Ok(Json(json!(snap.api_keys)))
}

pub async fn create(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let key = body
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad("key wajib"))?
        .to_owned();
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            // ponytail: ID berbasis nanos cukup untuk dashboard lokal; ganti generator kuat bila butuh jaminan lintas-proses.
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            format!("key-{nanos}")
        });
    let name = body.get("name").and_then(Value::as_str).map(str::to_owned);
    let machine_id = body
        .get("machineId")
        .or_else(|| body.get("machine_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let is_active = body
        .get("isActive")
        .or_else(|| body.get("is_active"))
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let api_key = ApiKey {
        id,
        key,
        name,
        machine_id,
        is_active,
        ..Default::default()
    };
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.api_keys.push(api_key.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(api_key)))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let before = snap.api_keys.len();
    snap.api_keys.retain(|k| k.id != id);
    if snap.api_keys.len() == before {
        return Err(ApiError::not_found(format!("key '{id}' tidak ada")));
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(snap.api_keys)))
}
