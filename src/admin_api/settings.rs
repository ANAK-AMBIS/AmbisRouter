use crate::{ApiError, ApiResult, Components};
use axum::extract::State;
use axum::Json;
use serde_json::Value;
use std::sync::Arc;

pub async fn put(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let mut snap = (*state.loader.snapshot()).clone();
    // Dashboard mengirim balik hasil GET, yang nilai rahasianya tersamar.
    let body = crate::secrets::unmask(&body, &snap.settings.to_value());
    // ponytail: `#[serde(alias)]` di Settings menerima camelCase & snake_case;
    // semua field punya default, jadi tak ada cek "field wajib" manual —
    // badan bukan objek / tipe salah ditolak 400 di sini.
    let mut settings: crate::Settings = serde_json::from_value(body)
        .map_err(|e| ApiError::bad(format!("invalid settings: {e}")))?;
    crate::setup::keep_access(&mut settings, &snap.settings);

    snap.settings = settings;
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(crate::admin_api::settings_extra::settings_view(&snap)))
}
