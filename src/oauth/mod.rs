//! Endpoint OAuth/import 9router. Lead yang mendaftarkan submodule.

pub mod authorize;
pub mod codebuddy;
pub mod codex;
pub mod common;
pub mod device;
pub mod imports;
pub mod login;
pub mod mimo_ecdh;
pub mod native_extra;
pub mod refresh;
pub mod social_lease;
pub mod web;

use axum::routing::get;
use axum::Router;
use std::sync::Arc;

use crate::Components;

/// Router ini di-merge ke `/api`, jadi path di sini relatif terhadap `/api/oauth`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/health", get(common_health))
        .merge(authorize::router())
        .merge(codebuddy::router())
        .merge(codex::router())
        .merge(device::router())
        .merge(imports::router())
        .merge(login::router())
        .merge(mimo_ecdh::router())
        .merge(native_extra::router())
        .merge(social_lease::router())
        .merge(web::router())
}

async fn common_health() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "ok": true }))
}
