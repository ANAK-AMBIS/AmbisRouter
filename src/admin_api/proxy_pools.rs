//! Parity endpoint 9router untuk proxy pools.
//! Ponytail: tidak ada probe jaringan — lihat `test`.

use crate::{ApiError, ApiResult, Components, Snapshot};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const TYPES: &[&str] = &["http", "vercel", "cloudflare", "deno", "netlify"];

/// Path relatif terhadap `/api`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/proxy-pools", get(list).post(create))
        .route("/proxy-pools/{id}", get(get_one).put(update).delete(delete))
        .route("/proxy-pools/{id}/test", post(test))
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(rename = "isActive")]
    is_active: Option<String>,
    #[serde(rename = "includeUsage")]
    include_usage: Option<String>,
}

fn req_str(obj: &Map<String, Value>, key: &str, error: &str) -> Result<String, ApiError> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ApiError::bad(error))
}

fn flag(obj: &Map<String, Value>, key: &str, default: bool) -> bool {
    match obj.get(key) {
        Some(Value::Bool(value)) => *value,
        // ponytail: `null` dan tipe lain berlaku false, seperti `=== true` di JS.
        Some(_) => false,
        None => default,
    }
}

fn kind(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|value| TYPES.contains(value))
        .unwrap_or("http")
        .to_owned()
}

fn pool_from_body(body: &Value) -> Result<Value, ApiError> {
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError::bad("body must be an object"))?;
    // ponytail: error sengaja generik — proxyUrl bisa memuat user:pass, jangan di-echo.
    let name = req_str(obj, "name", "Name is required")?;
    let proxy_url = req_str(obj, "proxyUrl", "Proxy URL is required")?;
    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let now = crate::oauth::common::now_iso();
    Ok(json!({
        "id": crate::oauth::common::new_id("pool"),
        "name": name,
        "proxyUrl": proxy_url,
        "noProxy": no_proxy,
        "isActive": flag(obj, "isActive", true),
        "strictProxy": flag(obj, "strictProxy", false),
        "type": kind(obj, "type"),
        "testStatus": "unknown",
        "lastTestedAt": Value::Null,
        "lastError": Value::Null,
        "createdAt": now.clone(),
        "updatedAt": now,
    }))
}

/// Proxy URL bisa memuat `user:pass@`.
fn masked(pool: &Value) -> Value {
    let mut out = crate::secrets::mask_secrets(pool);
    if let Some(url) = pool.get("proxyUrl").and_then(Value::as_str) {
        out["proxyUrl"] = json!(crate::secrets::mask_url(url));
    }
    out
}

fn apply_patch(pool: &mut Map<String, Value>, patch: &Map<String, Value>) -> Result<(), ApiError> {
    if patch.contains_key("name") {
        let name = req_str(patch, "name", "Name is required")?;
        pool.insert("name".into(), json!(name));
    }
    if patch.contains_key("proxyUrl") {
        let url = req_str(patch, "proxyUrl", "Proxy URL is required")?;
        // URL tersamar yang dikirim balik oleh dashboard berarti "tidak berubah".
        if !crate::secrets::is_masked(&url) {
            pool.insert("proxyUrl".into(), json!(url));
        }
    }
    if patch.contains_key("noProxy") {
        let no_proxy = patch
            .get("noProxy")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        pool.insert("noProxy".into(), json!(no_proxy));
    }
    if patch.contains_key("isActive") {
        pool.insert("isActive".into(), json!(flag(patch, "isActive", false)));
    }
    if patch.contains_key("strictProxy") {
        pool.insert(
            "strictProxy".into(),
            json!(flag(patch, "strictProxy", false)),
        );
    }
    if patch.contains_key("type") {
        pool.insert("type".into(), json!(kind(patch, "type")));
    }
    pool.insert("updatedAt".into(), json!(crate::oauth::common::now_iso()));
    Ok(())
}

fn bound_count(snap: &Snapshot, id: &str) -> usize {
    snap.connections
        .iter()
        .filter(|conn| {
            conn.data
                .get("providerSpecificData")
                .and_then(|value| value.get("proxyPoolId"))
                .and_then(Value::as_str)
                == Some(id)
        })
        .count()
}

fn find_pool<'a>(snap: &'a Snapshot, id: &str) -> Result<&'a Value, ApiError> {
    snap.proxy_pools
        .iter()
        .find(|pool| pool.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| ApiError::not_found("Proxy pool not found"))
}

pub async fn list(
    State(state): State<Arc<Components>>,
    Query(query): Query<ListQuery>,
) -> ApiResult {
    let snap = state.loader.snapshot();
    let active = match query.is_active.as_deref() {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    };
    let mut pools: Vec<Value> = snap
        .proxy_pools
        .iter()
        .filter(|pool| {
            active.map_or(true, |want| {
                pool.get("isActive").and_then(Value::as_bool) == Some(want)
            })
        })
        .cloned()
        .collect();

    if query.include_usage.as_deref() == Some("true") {
        for pool in &mut pools {
            let count = pool
                .get("id")
                .and_then(Value::as_str)
                .map(|id| bound_count(&snap, id))
                .unwrap_or(0);
            if let Some(obj) = pool.as_object_mut() {
                obj.insert("boundConnectionCount".into(), json!(count));
            }
        }
    }
    let pools: Vec<Value> = pools.iter().map(masked).collect();
    Ok(Json(json!({ "proxyPools": pools })))
}

pub async fn create(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let pool = pool_from_body(&body)?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.proxy_pools.push(pool.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok((StatusCode::CREATED, Json(json!({ "proxyPool": masked(&pool) }))))
}

pub async fn get_one(State(state): State<Arc<Components>>, Path(id): Path<String>) -> ApiResult {
    let snap = state.loader.snapshot();
    let pool = find_pool(&snap, &id)?;
    Ok(Json(json!({ "proxyPool": masked(pool) })))
}

pub async fn update(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let patch = body
        .as_object()
        .ok_or_else(|| ApiError::bad("patch must be an object"))?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    let pos = snap
        .proxy_pools
        .iter()
        .position(|pool| pool.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .ok_or_else(|| ApiError::not_found("Proxy pool not found"))?;
    let pool = snap.proxy_pools[pos]
        .as_object_mut()
        .ok_or_else(|| ApiError::internal("proxy pool must be an object"))?;
    apply_patch(pool, patch)?;
    let updated = pool.clone();
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "proxyPool": masked(&Value::Object(updated)) })))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let pos = snap
        .proxy_pools
        .iter()
        .position(|pool| pool.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .ok_or_else(|| ApiError::not_found("Proxy pool not found"))?;
    let count = bound_count(&snap, &id);
    if count > 0 {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "Proxy pool is currently in use",
                "boundConnectionCount": count,
            })),
        ));
    }
    snap.proxy_pools.remove(pos);
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok((StatusCode::OK, Json(json!({ "success": true }))))
}

pub async fn test(State(state): State<Arc<Components>>, Path(id): Path<String>) -> ApiResult {
    // ponytail: source memanggil testProxyUrl / testVercelRelay (network nyata).
    // Offline mode: tidak ada upstream dipanggil, status 200 sesuai kontrak ini.
    let snap = state.loader.snapshot();
    find_pool(&snap, &id)?;
    Ok(Json(json!({ "success": false, "error": "offline mode" })))
}
