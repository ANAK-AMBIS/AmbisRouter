//! Parity endpoint model 9router. Lead: `admin_api::router().merge(models::router())`.

use crate::{live_models, ApiError, ApiResult, Components};
use ambis_shared::providers::{self, ModelPreset};
use axum::extract::{Query, State};
use axum::routing::{get, put as put_route};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/models", get(list).put(put_route(put)))
        .route(
            "/models/alias",
            get(alias_list).put(alias_put).delete(alias_delete),
        )
        .route(
            "/models/custom",
            get(custom_list).post(custom_add).delete(custom_delete),
        )
        .route(
            "/models/disabled",
            get(disabled_list)
                .post(disabled_set)
                .delete(disabled_delete),
        )
        .route(
            "/models/availability",
            get(availability_list).post(availability_post),
        )
        .route("/models/catalog-sync", get(catalog_sync).post(sync_now))
        .route("/catalog", get(catalog))
}

fn ok(value: Value) -> ApiResult {
    Ok(Json(value))
}

fn req_str(body: &Value, key: &str) -> Result<String, ApiError> {
    body.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ApiError::bad(format!("{key} is required")))
}

fn caps_of(model: &Value) -> Value {
    json!({
        "vision": model.get("vision").and_then(Value::as_bool).unwrap_or(false),
        "search": model.get("search").and_then(Value::as_bool).unwrap_or(false),
        "reasoning": model.get("reasoning").and_then(Value::as_bool).unwrap_or(false),
        "contextWindow": model.get("contextWindow").and_then(Value::as_u64).unwrap_or(0),
        "maxOutput": model.get("maxOutput").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// Cari nama alias untuk `fullModel`. `aliases` bisa berisi dua arah:
/// `alias -> fullModel` (endpoint /alias) atau `model -> alias` (quirk PUT /models).
fn alias_for(aliases: &std::collections::HashMap<String, String>, full: &str) -> String {
    aliases
        .iter()
        .find_map(|(k, v)| {
            if v == full {
                Some(k.clone())
            } else if k == full {
                Some(v.clone())
            } else {
                None
            }
        })
        .unwrap_or_default()
}

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    let lists = live_models::saved(&state);
    let mut models = Vec::new();
    for preset in providers::visible() {
        let disabled: &[String] = snap
            .disabled_models
            .get(&preset.alias)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for model in live_models::models_of(&lists, &preset.id) {
            if disabled.iter().any(|id| *id == model.id) {
                continue;
            }
            let full = format!("{}/{}", preset.alias, model.id);
            models.push(json!({
                "provider": preset.id,
                "model": model.id,
                "name": model.name,
                "fullModel": full,
                "routedModel": full,
                "alias": alias_for(&snap.aliases, &full),
                // ponytail: ModelPreset generated tak punya field caps jadi default false/0.
                // Tambah lookup caps custom model bila katalog mulai mengeksposnya.
                "caps": caps_of(&json!({})),
            }));
        }
    }
    ok(json!({ "models": models }))
}

/// QUIRK 9router: `setModelAlias(model, alias)` menyimpan key=model, value=alias.
pub async fn put(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let model = req_str(&body, "model")?;
    let alias = req_str(&body, "alias")?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.aliases.insert(model.clone(), alias.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "success": true, "model": model, "alias": alias }))
}

pub async fn alias_list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    ok(json!({ "aliases": snap.aliases }))
}

/// Arah normal: key=alias, value=model — kebalikan dari `put`.
pub async fn alias_put(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let model = req_str(&body, "model")?;
    let alias = req_str(&body, "alias")?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.aliases.insert(alias.clone(), model.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "success": true, "model": model, "alias": alias }))
}

#[derive(Debug, Deserialize)]
pub struct AliasQuery {
    pub alias: String,
}

pub async fn alias_delete(
    State(state): State<Arc<Components>>,
    Query(query): Query<AliasQuery>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.aliases.remove(&query.alias);
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "success": true }))
}

pub async fn custom_list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    ok(json!({ "models": snap.custom_models }))
}

pub async fn custom_add(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let provider = req_str(&body, "providerAlias")?;
    let id = req_str(&body, "id")?;
    let mut added = Map::new();
    added.insert("providerAlias".into(), Value::String(provider));
    added.insert("id".into(), Value::String(id));
    for key in ["type", "name", "caps", "transport"] {
        if let Some(value) = body.get(key) {
            added.insert(key.into(), value.clone());
        }
    }
    let added = Value::Object(added);
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.custom_models.push(added.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "success": true, "added": added }))
}

#[derive(Debug, Deserialize)]
pub struct CustomQuery {
    #[serde(rename = "providerAlias")]
    pub provider_alias: String,
    pub id: String,
    #[serde(rename = "type", default)]
    pub model_type: Option<String>,
}

pub async fn custom_delete(
    State(state): State<Arc<Components>>,
    Query(query): Query<CustomQuery>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.custom_models.retain(|model| {
        let match_base = model.get("providerAlias").and_then(Value::as_str)
            == Some(query.provider_alias.as_str())
            && model.get("id").and_then(Value::as_str) == Some(query.id.as_str());
        let match_type = query
            .model_type
            .as_deref()
            .map_or(true, |t| model.get("type").and_then(Value::as_str) == Some(t));
        !(match_base && match_type)
    });
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "success": true }))
}

#[derive(Debug, Deserialize)]
pub struct DisabledListQuery {
    #[serde(rename = "providerAlias", default)]
    pub provider_alias: Option<String>,
}

pub async fn disabled_list(
    State(state): State<Arc<Components>>,
    Query(query): Query<DisabledListQuery>,
) -> ApiResult {
    let snap = state.loader.snapshot();
    if let Some(alias) = query.provider_alias.filter(|s| !s.is_empty()) {
        let ids: Vec<String> = snap
            .disabled_models
            .get(&alias)
            .cloned()
            .unwrap_or_default();
        ok(json!({ "ids": ids }))
    } else {
        ok(json!({ "disabled": snap.disabled_models }))
    }
}

pub async fn disabled_set(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let alias = req_str(&body, "providerAlias")?;
    let ids: Vec<String> = body
        .get("ids")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::bad("ids must be an array"))?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.disabled_models.insert(alias, ids);
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "success": true }))
}

#[derive(Debug, Deserialize)]
pub struct DisabledQuery {
    #[serde(rename = "providerAlias")]
    pub provider_alias: String,
    #[serde(default)]
    pub id: Option<String>,
}

pub async fn disabled_delete(
    State(state): State<Arc<Components>>,
    Query(query): Query<DisabledQuery>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    match query.id.filter(|s| !s.is_empty()) {
        None => {
            snap.disabled_models.remove(&query.provider_alias);
        }
        Some(id) => {
            if let Some(ids) = snap.disabled_models.get_mut(&query.provider_alias) {
                ids.retain(|v| v != &id);
            }
        }
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "success": true }))
}

pub async fn availability_list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut models = Vec::new();
    for conn in &snap.connections {
        let Some(data) = conn.data.as_object() else { continue };
        for (key, lock) in data {
            let Some(encoded) = key.strip_prefix("modelLock_") else { continue };
            let (provider, model) = encoded
                .split_once('/')
                .unwrap_or((conn.provider.as_str(), encoded));
            // ponytail: format lock 9router bisa objek `{until,status,lastError}`,
            // angka epoch, atau string epoch. Status turunan waktu bila tak ada di objek.
            let mut status = None;
            let mut until = None;
            let mut last_error = String::new();
            match lock {
                Value::Object(m) => {
                    status = m
                        .get("status")
                        .and_then(Value::as_str)
                        .filter(|s| *s == "cooldown" || *s == "unavailable")
                        .map(str::to_owned);
                    until = m
                        .get("until")
                        .and_then(Value::as_u64)
                        .or_else(|| m.get("untilMs").and_then(Value::as_u64));
                    last_error = m
                        .get("lastError")
                        .and_then(Value::as_str)
                        .or_else(|| m.get("error").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_owned();
                }
                Value::Number(n) => until = n.as_u64(),
                Value::String(s) => until = s.parse().ok(),
                _ => {}
            }
            let cooling = until.is_some_and(|u| u > now);
            let status = status.unwrap_or_else(|| {
                if cooling {
                    "cooldown".to_owned()
                } else {
                    "unavailable".to_owned()
                }
            });
            let mut entry = json!({
                "provider": provider,
                "model": model,
                "status": status,
                "connectionId": conn.id,
                "connectionName": conn.name.clone().unwrap_or_default(),
                "lastError": last_error,
            });
            if let Some(u) = until {
                entry["until"] = json!(u);
            }
            models.push(entry);
        }
    }
    let unavailable_count = models
        .iter()
        .filter(|m| m["status"] == "unavailable")
        .count();
    ok(json!({
        "models": models,
        "unavailableCount": unavailable_count,
    }))
}

pub async fn availability_post(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let action = req_str(&body, "action")?;
    if action != "clearCooldown" {
        return Err(ApiError::bad(format!("unsupported action: {action}")));
    }
    let provider = req_str(&body, "provider")?;
    let model = req_str(&body, "model")?;
    let key = format!("modelLock_{provider}/{model}");
    let bare_key = format!("modelLock_{model}");
    let mut snap = state.loader.snapshot().as_ref().clone();
    for conn in &mut snap.connections {
        if let Some(data) = conn.data.as_object_mut() {
            let removed = data.remove(&key).is_some() || data.remove(&bare_key).is_some();
            // ponytail: reset ke "untested" — nilai default testStatus 9router.
            if removed {
                data.insert("testStatus".into(), json!("untested"));
            }
        }
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok(json!({ "ok": true }))
}

/// Kapan daftar model tiap provider terakhir diambil langsung.
pub async fn catalog_sync(State(state): State<Arc<Components>>) -> ApiResult {
    let lists = live_models::saved(&state);
    let synced: HashMap<_, _> = lists.iter().map(|(provider, list)| (provider, list.synced_at)).collect();
    ok(json!({ "syncedAt": synced.values().max(), "providers": synced }))
}

/// Ambil daftar model satu provider sekarang juga.
pub async fn sync_now(State(state): State<Arc<Components>>, Json(body): Json<Value>) -> ApiResult {
    let provider = req_str(&body, "provider")?;
    let list = live_models::refresh(&state, &provider).await.map_err(ApiError::bad)?;
    ok(json!({ "provider": provider, "models": list.models.len(), "syncedAt": list.synced_at }))
}

/// Katalog untuk dashboard, dengan daftar langsung menggantikan daftar bawaan.
pub async fn catalog(State(state): State<Arc<Components>>) -> ApiResult {
    let lists = live_models::saved(&state);
    let catalog = providers::catalog();
    let mut models: HashMap<&str, Vec<ModelPreset>> =
        catalog.models.iter().map(|(alias, list)| (alias.as_str(), list.clone())).collect();
    let mut synced = HashMap::new();
    for (provider, list) in &lists {
        let key = providers::get(provider).map_or(provider.as_str(), |preset| &preset.alias);
        models.insert(key, live_models::models_of(&lists, provider));
        synced.insert(key, list.synced_at);
    }
    ok(json!({ "presets": catalog.presets, "models": models, "synced": synced }))
}
