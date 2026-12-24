//! Parity endpoint 9router untuk provider nodes.

use crate::{ApiError, ApiResult, Components, Connection, ProviderNode};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("node-{nanos}")
}

fn node_json(node: &ProviderNode) -> Value {
    json!({
        "id": node.id,
        "type": node.node_type,
        "name": node.name,
        "baseUrl": node.base_url,
        "apiType": node.api_type,
        "prefix": node.prefix.as_ref().unwrap_or(&node.id),
    })
}

fn pick_str<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| obj.get(*key))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// `prefix` dipakai sebagai id node — gateway mencocokkan prefix provider dengan `node.id`.
fn node_from_body(body: &Value, id_override: Option<String>) -> Result<ProviderNode, ApiError> {
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError::bad("node must be an object"))?;
    let name = pick_str(obj, &["name"]).map(str::to_owned);
    let prefix = pick_str(obj, &["prefix"]).map(str::to_owned);
    if name.is_none() && prefix.is_none() && id_override.is_none() {
        return Err(ApiError::bad("name or prefix is required"));
    }
    Ok(ProviderNode {
        id: id_override
            .or(prefix)
            .or_else(|| pick_str(obj, &["id"]).map(str::to_owned))
            .unwrap_or_else(new_id),
        node_type: pick_str(obj, &["type", "nodeType"]).map(str::to_owned),
        name,
        base_url: pick_str(obj, &["baseUrl", "base_url"]).map(str::to_owned),
        api_type: pick_str(obj, &["apiType", "api_type"]).map(str::to_owned),
        prefix: None,
    })
}

fn node_name(conn: &Connection) -> Option<&str> {
    conn.data
        .get("nodeName")
        .and_then(Value::as_str)
        .or_else(|| {
            conn.data
                .get("providerSpecificData")
                .and_then(|v| v.get("nodeName"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            conn.data
                .get("provider_specific_data")
                .and_then(|v| v.get("nodeName"))
                .and_then(Value::as_str)
        })
}

fn uses_node(conn: &Connection, node: &ProviderNode) -> bool {
    match (node_name(conn), node.name.as_deref()) {
        (Some(current), Some(wanted)) => current.eq_ignore_ascii_case(wanted),
        _ => false,
    }
}

fn rewrite_node_name(data: &mut Value, old: &str, new: Option<&str>) {
    let Some(map) = data.as_object_mut() else { return };
    if map
        .get("nodeName")
        .and_then(Value::as_str)
        .is_some_and(|value| value.eq_ignore_ascii_case(old))
    {
        match new {
            Some(name) => {
                map.insert("nodeName".to_owned(), json!(name));
            }
            None => {
                map.remove("nodeName");
            }
        }
    }
    for key in ["providerSpecificData", "provider_specific_data"] {
        if let Some(inner) = map.get_mut(key).and_then(Value::as_object_mut) {
            if inner
                .get("nodeName")
                .and_then(Value::as_str)
                .is_some_and(|value| value.eq_ignore_ascii_case(old))
            {
                match new {
                    Some(name) => {
                        inner.insert("nodeName".to_owned(), json!(name));
                    }
                    None => {
                        inner.remove("nodeName");
                    }
                }
            }
        }
    }
}

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    let nodes: Vec<Value> = snap.nodes.iter().map(node_json).collect();
    Ok(Json(json!({ "nodes": nodes })))
}

pub async fn create(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let node = node_from_body(&body, None)?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    if snap.nodes.iter().any(|existing| existing.id == node.id) {
        return Err(ApiError::bad(format!("node {} already exists", node.id)));
    }
    snap.nodes.push(node.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok((StatusCode::CREATED, Json(json!({ "node": node_json(&node) }))))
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
        .nodes
        .iter()
        .position(|node| node.id == id)
        .ok_or_else(|| ApiError::not_found(format!("node {id} not found")))?;
    let old = snap.nodes[pos].clone();
    let mut node = old.clone();

    if let Some(name) = pick_str(patch, &["name"]) {
        node.name = Some(name.to_owned());
    }
    if let Some(kind) = pick_str(patch, &["type", "nodeType"]) {
        node.node_type = Some(kind.to_owned());
    }
    if let Some(base_url) = pick_str(patch, &["baseUrl", "base_url"]) {
        node.base_url = Some(base_url.to_owned());
    }
    if let Some(api_type) = pick_str(patch, &["apiType", "api_type"]) {
        node.api_type = Some(api_type.to_owned());
    }
    snap.nodes[pos] = node.clone();

    if old.name.as_deref() != node.name.as_deref() {
        if let Some(previous) = old
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            for conn in &mut snap.connections {
                rewrite_node_name(&mut conn.data, previous, node.name.as_deref());
            }
        }
    }

    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "node": node_json(&node) })))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let pos = snap
        .nodes
        .iter()
        .position(|node| node.id == id)
        .ok_or_else(|| ApiError::not_found(format!("node {id} not found")))?;
    let node = snap.nodes.remove(pos);
    snap.connections.retain(|conn| !uses_node(conn, &node));
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "success": true })))
}
