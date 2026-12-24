//! Halaman CLI Tools: sambungkan alat coding di komputer ini ke router, atau lepaskan lagi.

use crate::cli_tools::{self, Choice, Machine, Tool};
use crate::{key_access, ApiError, ApiResult, Components, Snapshot};
use ambis_engine::capabilities::get_capabilities_for_model;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/cli-tools", get(list))
        .route("/cli-tools/{tool}/apply", post(apply))
        .route("/cli-tools/{tool}/restore", post(restore))
}

fn machine(state: &Components) -> Result<&Machine, ApiError> {
    state.machine.as_ref().ok_or_else(|| ApiError::internal("folder pengguna tidak ditemukan"))
}

fn tool(id: &str) -> Result<Tool, ApiError> {
    Tool::from_id(id).ok_or_else(|| ApiError::not_found(format!("alat '{id}' tidak dikenal")))
}

fn keys(snap: &Snapshot) -> Vec<&str> {
    snap.api_keys.iter().map(|key| key.key.as_str()).collect()
}

/// GET /api/cli-tools.
async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let machine = machine(&state)?;
    let snap = state.loader.snapshot();
    let tools: Vec<_> = Tool::ALL.iter().map(|tool| cli_tools::status(*tool, machine, &keys(&snap))).collect();
    Ok(Json(json!({ "baseUrl": machine.base, "tools": tools })))
}

#[derive(Deserialize)]
struct Request {
    model: String,
    opus: Option<String>,
    sonnet: Option<String>,
    haiku: Option<String>,
}

/// POST /api/cli-tools/{tool}/apply.
async fn apply(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Json(body): Json<Request>,
) -> ApiResult {
    let (tool, machine) = (tool(&id)?, machine(&state)?);
    let snap = state.loader.snapshot();
    let own = |name: Option<String>| name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    let model = own(Some(body.model)).ok_or_else(|| ApiError::bad("Pilih model dulu."))?;
    let (opus, sonnet, haiku) = (own(body.opus), own(body.sonnet), own(body.haiku));

    // Batas terkecil dari semua model yang mungkin menjawab.
    let (mut context, mut output, mut vision) = (i64::MAX, i64::MAX, true);
    for name in [Some(&model), opus.as_ref(), sonnet.as_ref(), haiku.as_ref()].into_iter().flatten() {
        let routes = state.resolver.resolve(&snap, name).ok().filter(|routes| !routes.is_empty());
        let routes = routes.ok_or_else(|| ApiError::bad(format!("Model '{name}' tidak dikenal.")))?;
        for route in routes {
            let caps = get_capabilities_for_model(&route.provider, &route.model);
            context = context.min(caps.context_window);
            output = output.min(caps.max_output);
            vision &= caps.vision;
        }
    }
    // `LOCAL_API_KEY` menggantikan semua API key yang tersimpan (lihat `require_auth`).
    let forced = std::env::var("LOCAL_API_KEY").ok().filter(|key| !key.is_empty());
    // Alat coding butuh key yang masih berlaku; yang dibatasi ke model tertentu hanya kalau terpaksa.
    let stored = || {
        let mut usable = snap.api_keys.iter().filter(|key| key.is_active && !key_access::expired(key));
        let first = usable.clone().next();
        usable.find(|key| !key.access_restricted).or(first).map(|key| key.key.clone())
    };
    let key = match forced.or_else(stored) {
        Some(key) => key,
        None if snap.settings.require_api_key => {
            return Err(ApiError::bad("Buat API key dulu di menu Endpoint & Key."));
        }
        // Alatnya menolak kunci kosong, sedangkan router tidak memeriksanya.
        None => "ambis-router".into(),
    };
    let choice = Choice { key, model, opus, sonnet, haiku, context, output, vision };
    let files = cli_tools::apply(tool, machine, &choice, &keys(&snap)).map_err(ApiError::bad)?;
    tracing::info!(alat = tool.id(), model = %choice.model, "config alat diarahkan ke router");
    Ok(Json(json!({ "tool": cli_tools::status(tool, machine, &keys(&snap)), "files": files })))
}

/// POST /api/cli-tools/{tool}/restore.
async fn restore(State(state): State<Arc<Components>>, Path(id): Path<String>) -> ApiResult {
    let (tool, machine) = (tool(&id)?, machine(&state)?);
    let snap = state.loader.snapshot();
    let files = cli_tools::restore(tool, machine, &keys(&snap)).map_err(ApiError::bad)?;
    tracing::info!(alat = tool.id(), "config alat dikembalikan");
    Ok(Json(json!({ "tool": cli_tools::status(tool, machine, &keys(&snap)), "files": files })))
}
