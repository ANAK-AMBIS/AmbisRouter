use crate::store::SqliteStore;
use crate::{reference_database, ApiError, ApiResult, Components, ConfigStore, Snapshot};
use axum::extract::State;
use axum::Json;
use serde_json::json;
use std::sync::Arc;

/// Salin data 9router ke config sendiri. Database 9router hanya dibaca.
pub async fn import_9router(State(state): State<Arc<Components>>) -> ApiResult {
    let path = reference_database()
        .ok_or_else(|| ApiError::not_found("database 9router tidak ditemukan di komputer ini"))?;
    let imported = SqliteStore::new(path).load()?;
    let counts = json!({
        "connections": imported.connections.len(),
        "combos": imported.combos.len(),
        "aliases": imported.aliases.len(),
    });
    let snap = merge(imported, &state.loader.snapshot());
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(counts))
}

/// Data impor menang untuk id yang sama; yang hanya ada di sini tetap disimpan. Password,
/// wajib login, dan wajib API key selalu milik instalasi ini.
fn merge(mut next: Snapshot, current: &Snapshot) -> Snapshot {
    fn keep<T: Clone>(next: &mut Vec<T>, current: &[T], same: impl Fn(&T, &T) -> bool) {
        for item in current {
            if !next.iter().any(|other| same(other, item)) {
                next.push(item.clone());
            }
        }
    }
    keep(&mut next.connections, &current.connections, |a, b| a.id == b.id);
    keep(&mut next.nodes, &current.nodes, |a, b| a.id == b.id);
    keep(&mut next.combos, &current.combos, |a, b| a.id == b.id || a.name == b.name);
    keep(&mut next.api_keys, &current.api_keys, |a, b| a.id == b.id || a.key == b.key);
    keep(&mut next.proxy_pools, &current.proxy_pools, |a, b| a.get("id") == b.get("id"));
    keep(&mut next.custom_models, &current.custom_models, |a, b| a == b);
    for (name, target) in &current.aliases {
        next.aliases.entry(name.clone()).or_insert_with(|| target.clone());
    }
    for (provider, models) in &current.disabled_models {
        next.disabled_models.entry(provider.clone()).or_insert_with(|| models.clone());
    }
    next.settings.require_api_key = current.settings.require_api_key;
    if let Some(map) = next.settings.extra.as_object_mut() {
        map.remove("requireLogin");
    }
    crate::setup::keep_access(&mut next.settings, &current.settings);
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_local_data_and_access() {
        let current: Snapshot = serde_json::from_value(json!({
            "settings": { "requireApiKey": true, "password": "sendiri", "requireLogin": true },
            "connections": [{ "id": "lokal", "provider": "openai" }],
            "api_keys": [{ "id": "k1", "key": "sk-lokal", "isActive": true }],
        }))
        .unwrap();
        let imported: Snapshot = serde_json::from_value(json!({
            "settings": { "requireApiKey": false, "password": "luar", "requireLogin": false },
            "connections": [{ "id": "impor", "provider": "claude" }],
        }))
        .unwrap();
        let snap = merge(imported, &current);
        assert_eq!(snap.connections.len(), 2);
        assert_eq!(snap.api_keys.len(), 1);
        assert!(snap.settings.require_api_key);
        assert_eq!(snap.settings.extra["password"], "sendiri");
        assert_eq!(snap.settings.extra["requireLogin"], true);
    }
}
