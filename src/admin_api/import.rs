use crate::store::SqliteStore;
use crate::{data_dir, ApiResult, Components};
use axum::extract::State;
use axum::Json;
use serde_json::json;
use std::sync::Arc;

pub async fn import_9router(State(state): State<Arc<Components>>) -> ApiResult {
    // ponytail: path DB 9router fix dari data_dir; tak ada opsi override.
    let store = SqliteStore::new(data_dir().join("db").join("data.sqlite"));
    let snap = state.config.import_from(&store)?;
    state.loader.invalidate();
    Ok(Json(json!({
        "connections": snap.connections.len(),
        "combos": snap.combos.len(),
        "aliases": snap.aliases.len(),
    })))
}
