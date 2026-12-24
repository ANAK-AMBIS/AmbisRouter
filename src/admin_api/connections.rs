use crate::secrets::{mask_secrets, unmask};
use crate::{ApiError, ApiResult, Components, Connection};
use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, to_value, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("conn-{nanos}")
}

fn as_value<T: serde::Serialize>(value: &T) -> Result<Value, ApiError> {
    to_value(value).map_err(|e| ApiError::internal(e.to_string()))
}

fn ok_json<T: serde::Serialize>(value: &T) -> ApiResult {
    Ok(Json(as_value(value)?))
}

/// Dashboard cukup tahu kredensialnya ada; nilai utuh tidak pernah dikirim balik.
fn masked(conn: &Connection) -> Connection {
    Connection { data: mask_secrets(&conn.data), ..conn.clone() }
}

fn parse_connection(body: Value) -> Result<Connection, ApiError> {
    let mut body = unmask(&body, &Value::Null);
    let Some(obj) = body.as_object_mut() else {
        return Err(ApiError::bad("connection must be an object"));
    };
    if obj
        .get("id")
        .and_then(Value::as_str)
        .map_or(true, str::is_empty)
    {
        obj.insert("id".into(), Value::String(new_id()));
    }
    if !obj
        .get("provider")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.trim().is_empty())
    {
        return Err(ApiError::bad("provider is required"));
    }
    serde_json::from_value(body).map_err(|e| ApiError::bad(format!("invalid connection: {e}")))
}

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    let with_status = |conn: &Connection| -> Result<Value, ApiError> {
        let mut out = as_value(&masked(conn))?;
        out["hasQuota"] = json!(crate::quota::supported(&conn.provider));
        out["needsLogin"] = json!(state.tokens.needs_login(conn));
        out["resting"] = json!(state.picker.resting(conn).map(|rest| {
            json!({ "seconds": rest.remaining.as_secs().max(1), "models": rest.models })
        }));
        Ok(out)
    };
    ok_json(&snap.connections.iter().map(with_status).collect::<Result<Vec<_>, _>>()?)
}

pub async fn create(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let conn = parse_connection(body)?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.connections.push(conn.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok_json(&masked(&conn))
}

pub async fn update(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let Some(patch) = body.as_object() else {
        return Err(ApiError::bad("patch must be an object"));
    };
    let mut snap = state.loader.snapshot().as_ref().clone();
    let pos = snap
        .connections
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| ApiError::not_found(format!("connection {id} not found")))?;

    let mut merged = as_value(&snap.connections[pos])?;
    // ponytail: merge dangkal — patch "data" menimpa seluruh objek; deep merge jika UI butuh patch per-key.
    let map = merged
        .as_object_mut()
        .ok_or_else(|| ApiError::internal("connection is not an object"))?;
    for (key, value) in patch {
        // ponytail: alias bawaan Connection; tanpa ini patch isActive bikin field duplikat saat deserialize.
        let canonical = match key.as_str() {
            "authType" => "auth_type",
            "isActive" => "is_active",
            _ => key.as_str(),
        };
        // Nilai tersamar yang dikirim balik oleh dashboard berarti "tidak berubah".
        let value = unmask(value, map.get(canonical).unwrap_or(&Value::Null));
        map.insert(canonical.to_owned(), value);
    }
    map.insert("id".into(), Value::String(id));

    let conn: Connection = serde_json::from_value(merged)
        .map_err(|e| ApiError::bad(format!("invalid connection: {e}")))?;
    if conn.provider.trim().is_empty() {
        return Err(ApiError::bad("provider is required"));
    }
    snap.connections[pos] = conn.clone();
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok_json(&masked(&conn))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let before = snap.connections.len();
    snap.connections.retain(|c| c.id != id);
    if snap.connections.len() == before {
        return Err(ApiError::not_found(format!("connection {id} not found")));
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    ok_json(&json!({ "deleted": id }))
}
