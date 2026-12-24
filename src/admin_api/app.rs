//! Aplikasi yang terpasang: versi, pembaruan, dan jalan saat login.

use crate::provider_data::ProviderData;
use crate::update::{self, Stop, Updater};
use crate::{desktop, ApiError, ApiResult, Components};
use axum::extract::State;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/app", get(show))
        .route("/app/autostart", put(autostart))
        .route("/app/provider-data/check", post(check_data))
        .route("/app/update/check", post(check))
        .route("/app/update/install", post(install))
}

fn updater(state: &Components) -> Result<&Arc<Updater>, ApiError> {
    state.updater.as_ref().ok_or_else(|| ApiError::internal("pembaruan tidak tersedia"))
}

/// GET /api/app.
async fn show(State(state): State<Arc<Components>>) -> ApiResult {
    Ok(Json(json!({
        "update": updater(&state)?.status(),
        "autoUpdateCheck": update::may_check(&state),
        "autostart": desktop::autostart(),
        "providerData": state.provider_data.as_deref().map(ProviderData::status),
    })))
}

#[derive(Deserialize)]
struct Autostart {
    enabled: bool,
}

/// PUT /api/app/autostart.
async fn autostart(state: State<Arc<Components>>, Json(body): Json<Autostart>) -> ApiResult {
    desktop::set_autostart(body.enabled).map_err(ApiError::bad)?;
    show(state).await
}

/// POST /api/app/update/check.
async fn check(state: State<Arc<Components>>) -> ApiResult {
    updater(&state)?.check().await.map_err(ApiError::bad)?;
    show(state).await
}

/// POST /api/app/provider-data/check: data yang lebih baru langsung dipakai.
async fn check_data(state: State<Arc<Components>>) -> ApiResult {
    let data = state.provider_data.as_ref().ok_or_else(|| ApiError::internal("data provider tidak tersedia"))?;
    data.check().await.map_err(ApiError::bad)?;
    show(state).await
}

#[derive(Deserialize)]
struct Install {
    version: String,
}

/// POST /api/app/update/install: versi yang dilihat dan disetujui pengguna.
async fn install(State(state): State<Arc<Components>>, Json(body): Json<Install>) -> ApiResult {
    let updater = updater(&state)?;
    let exe = updater.fetch(&body.version).await.map_err(ApiError::bad)?;
    // Versi baru boleh mengubah skema data.
    state.db.backup("sebelum-pembaruan")?;
    updater.stop_soon(Stop::Update(exe));
    tracing::info!("memasang versi {}", body.version);
    Ok(Json(json!({ "restarting": true, "version": body.version })))
}
