use crate::{ApiError, ApiResult, Components};
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn get(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    Ok(Json(json!(snap.settings)))
}

pub async fn put(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    // ponytail: `#[serde(alias)]` di Settings menerima camelCase & snake_case;
    // semua field punya default, jadi tak ada cek "field wajib" manual —
    // badan bukan objek / tipe salah ditolak 400 di sini.
    let settings: crate::Settings = serde_json::from_value(body)
        .map_err(|e| ApiError::bad(format!("invalid settings: {e}")))?;

    let mut snap = (*state.loader.snapshot()).clone();
    snap.settings = settings;
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(crate::admin_api::settings_extra::settings_view(&snap)))
}
