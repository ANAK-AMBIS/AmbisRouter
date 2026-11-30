//! Parity endpoint 9router untuk provider connections.
//! Ponytail: hanya route CRUD + client + overrides; probe upstream/OAuth sengaja tidak ada.

use crate::{ApiError, ApiResult, BridgeError, Components, Snapshot};
use ambis_shared::providers as catalog;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// 409 butuh body dengan `code`/`existingId`, di luar bentuk `ApiError` standar.
#[derive(Debug)]
pub enum ProviderError {
    Api(ApiError),
    Conflict(Value),
}

impl From<ApiError> for ProviderError {
    fn from(err: ApiError) -> Self {
        Self::Api(err)
    }
}

impl From<BridgeError> for ProviderError {
    fn from(err: BridgeError) -> Self {
        Self::Api(ApiError::internal(err.to_string()))
    }
}

impl IntoResponse for ProviderError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(err) => err.into_response(),
            Self::Conflict(body) => (StatusCode::CONFLICT, Json(body)).into_response(),
        }
    }
}

type ValueResult<T> = Result<T, ApiError>;
type CreateResult = Result<(StatusCode, Json<Value>), ProviderError>;

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("conn-{nanos}")
}

const SECRET_KEYS: &[&str] = &[
    "apiKey",
    "accessToken",
    "refreshToken",
    "idToken",
    "cookie",
    "mimoPassToken",
    "clientSecret",
    "password",
];

/// Buang secret secara rekursif; kunci snake_case ikut kena.
fn scrub(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| {
                    !SECRET_KEYS
                        .iter()
                        .any(|secret| secret.eq_ignore_ascii_case(key.as_str()))
                })
                .map(|(key, val)| (key.clone(), scrub(val)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        _ => value.clone(),
    }
}

fn pick<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| obj.get(*key))
        .filter(|value| !value.is_null())
}

fn pick_value(obj: &Map<String, Value>, keys: &[&str]) -> Option<Value> {
    pick(obj, keys).cloned()
}

fn pick_str(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    pick(obj, keys)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|value| !value.is_empty())
}

fn pick_i32(obj: &Map<String, Value>, keys: &[&str]) -> Option<i32> {
    pick(obj, keys).and_then(Value::as_i64).map(|n| n as i32)
}

fn safe_connection(conn: &crate::Connection) -> Value {
    let data = match scrub(&conn.data) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let mut out = json!({
        "id": conn.id,
        "provider": conn.provider,
        "authType": conn.auth_type,
        "name": conn.name,
        "email": conn.email,
        "priority": conn.priority,
        "isActive": conn.is_active,
        "defaultModel": pick_value(&data, &["defaultModel", "default_model"]),
        "testStatus": pick_value(&data, &["testStatus", "test_status"]),
        "lastError": pick_value(&data, &["lastError", "last_error"]),
        "lastTested": pick_value(&data, &["lastTested", "last_tested"]),
        "providerSpecificData": pick_value(
            &data,
            &["providerSpecificData", "provider_specific_data"],
        )
        .unwrap_or_else(|| json!({})),
    });
    let obj = out
        .as_object_mut()
        .expect("safe connection is an object");
    for (camel, snake) in [("createdAt", "created_at"), ("updatedAt", "updated_at")] {
        if let Some(value) = pick_value(&data, &[camel, snake]) {
            obj.insert(camel.to_owned(), value);
        }
    }
    out
}

fn name_key(conn: &crate::Connection) -> Option<String> {
    let raw = conn
        .name
        .as_deref()
        .or_else(|| conn.data.get("displayName").and_then(Value::as_str))
        .or_else(|| conn.data.get("name").and_then(Value::as_str))?;
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn display_name(conn: &crate::Connection) -> String {
    conn.name
        .clone()
        .or_else(|| {
            conn.data
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

fn provider_key(conn: &crate::Connection) -> String {
    catalog::get(&conn.provider)
        .map(|preset| preset.alias.to_owned())
        .unwrap_or_else(|| conn.provider.clone())
}

fn deep_merge(base: &Value, patch: &Value) -> Value {
    match (base, patch) {
        (Value::Object(base), Value::Object(patch)) => {
            let mut merged = base.clone();
            for (key, value) in patch {
                let next = match merged.get(key) {
                    Some(existing) => deep_merge(existing, value),
                    None => deep_merge(&Value::Null, value),
                };
                merged.insert(key.clone(), next);
            }
            Value::Object(merged)
        }
        _ => patch.clone(),
    }
}

fn is_control_key(key: &str, include_data: bool) -> bool {
    matches!(
        key,
        "id"
            | "provider"
            | "name"
            | "displayName"
            | "email"
            | "priority"
            | "globalPriority"
            | "authType"
            | "auth_type"
            | "isActive"
            | "is_active"
            | "allowOverwrite"
            | "overwrite"
    ) || (include_data && key == "data")
}

fn connection_from_body(body: &Value, id_override: Option<String>) -> ValueResult<(crate::Connection, bool)> {
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError::bad("provider must be an object"))?;
    let provider =
        pick_str(obj, &["provider"]).ok_or_else(|| ApiError::bad("provider is required"))?;
    let name = pick_str(obj, &["name", "displayName"]);
    let email = pick_str(obj, &["email"]);
    let auth_type = pick_str(obj, &["authType", "auth_type"]).unwrap_or_else(|| {
        catalog::get(&provider)
            .map(|preset| preset.auth_type.to_owned())
            .unwrap_or_else(|| "apikey".to_owned())
    });
    let id = pick_str(obj, &["id"])
        .or(id_override)
        .unwrap_or_else(new_id);
    let priority = pick_i32(obj, &["priority", "globalPriority"]).unwrap_or(0);
    let is_active = pick(obj, &["isActive", "is_active"])
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let overwrite = pick(obj, &["overwrite", "allowOverwrite"])
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // ponytail: semua field selain kontrol masuk ke data — termasuk apiKey dan
    // providerSpecificData. Redaksi hanya saat response (safe_connection).
    let mut data = Map::new();
    if let Some(existing) = obj.get("data").and_then(Value::as_object) {
        for (key, value) in existing {
            data.insert(key.clone(), value.clone());
        }
    }
    for (key, value) in obj {
        if !is_control_key(key, true) {
            data.insert(key.clone(), value.clone());
        }
    }
    if let Some(display) = pick_str(obj, &["displayName"]) {
        data.entry("displayName".to_owned())
            .or_insert_with(|| Value::String(display));
    }

    Ok((
        crate::Connection {
            id,
            provider,
            auth_type,
            name,
            email,
            priority,
            is_active,
            data: Value::Object(data),
        },
        overwrite,
    ))
}

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    let connections: Vec<Value> = snap.connections.iter().map(safe_connection).collect();
    Ok(Json(json!({ "connections": connections })))
}

pub async fn create(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> CreateResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let (mut conn, overwrite) = connection_from_body(&body, None)?;
    let key = name_key(&conn);
    let conflict = key.as_ref().and_then(|wanted| {
        snap.connections
            .iter()
            .position(|existing| name_key(existing).as_deref() == Some(wanted.as_str()))
    });

    if let Some(pos) = conflict {
        if !overwrite {
            let existing = &snap.connections[pos];
            return Err(ProviderError::Conflict(json!({
                "error": format!("provider name '{}' already exists", display_name(&conn)),
                "code": "PROVIDER_NAME_CONFLICT",
                "existingId": existing.id,
                "existingName": display_name(existing),
            })));
        }
        conn.id = snap.connections[pos].id.clone();
        snap.connections[pos] = conn.clone();
    } else {
        snap.connections.push(conn.clone());
    }

    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok((
        StatusCode::CREATED,
        Json(json!({ "connection": safe_connection(&conn) })),
    ))
}

pub async fn get(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let snap = state.loader.snapshot();
    let conn = snap
        .connections
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| ApiError::not_found(format!("provider {id} not found")))?;
    Ok(Json(json!({ "connection": safe_connection(conn) })))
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
        .connections
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| ApiError::not_found(format!("provider {id} not found")))?;
    let mut conn = snap.connections[pos].clone();

    if let Some(provider) = pick_str(patch, &["provider"]) {
        conn.provider = provider;
    }
    if let Some(auth_type) = pick_str(patch, &["authType", "auth_type"]) {
        conn.auth_type = auth_type;
    }
    if let Some(name) = pick_str(patch, &["name", "displayName"]) {
        conn.name = Some(name);
    }
    if let Some(email) = pick_str(patch, &["email"]) {
        conn.email = Some(email);
    }
    if let Some(priority) = pick_i32(patch, &["priority", "globalPriority"]) {
        conn.priority = priority;
    }
    if let Some(active) = pick(patch, &["isActive", "is_active"]).and_then(Value::as_bool) {
        conn.is_active = active;
    }

    let mut data_patch = Map::new();
    if let Some(data) = patch.get("data").and_then(Value::as_object) {
        for (key, value) in data {
            data_patch.insert(key.clone(), value.clone());
        }
    }
    for (key, value) in patch {
        if !is_control_key(key, true) {
            data_patch.insert(key.clone(), value.clone());
        }
    }
    conn.data = deep_merge(&conn.data, &Value::Object(data_patch));

    snap.connections[pos] = conn.clone();
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "connection": safe_connection(&conn) })))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let before = snap.connections.len();
    snap.connections.retain(|c| c.id != id);
    if snap.connections.len() == before {
        return Err(ApiError::not_found(format!("provider {id} not found")));
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "message": "Connection deleted successfully" })))
}

#[derive(Debug, Deserialize)]
pub struct ClientQuery {
    provider: Option<String>,
    #[serde(rename = "accountStatus", alias = "account_status")]
    account_status: Option<String>,
    sort: Option<String>,
    page: Option<usize>,
    #[serde(rename = "pageSize", alias = "page_size")]
    page_size: Option<usize>,
}

fn account_status(conn: &crate::Connection) -> String {
    if let Some(status) = pick_str(&as_map(&conn.data), &["accountStatus", "account_status"]) {
        return status.to_ascii_lowercase();
    }
    if !conn.is_active {
        return "inactive".to_owned();
    }
    if pick_str(&as_map(&conn.data), &["lastError", "last_error"]).is_some() {
        return "error".to_owned();
    }
    pick_str(&as_map(&conn.data), &["testStatus", "test_status"])
        .map(|status| status.to_ascii_lowercase())
        .unwrap_or_else(|| "active".to_owned())
}

fn as_map(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

pub async fn client(
    State(state): State<Arc<Components>>,
    Query(query): Query<ClientQuery>,
) -> ApiResult {
    let snap = state.loader.snapshot();
    let mut options: Vec<String> = snap
        .connections
        .iter()
        .map(|conn| conn.provider.clone())
        .collect();
    options.sort();
    options.dedup();

    let provider_ids = query.provider.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|provider| {
        match catalog::get(provider) {
            Some(preset) => vec![preset.id.to_owned(), preset.alias.to_owned()],
            None => vec![provider.to_owned()],
        }
    });
    let wanted_statuses: Vec<String> = query
        .account_status
        .as_deref()
        .map(|raw| {
            raw.split(',')
                .map(|part| part.trim().to_ascii_lowercase())
                .filter(|part| !part.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut filtered: Vec<&crate::Connection> = snap
        .connections
        .iter()
        .filter(|conn| {
            provider_ids.as_ref().map_or(true, |ids| {
                ids.iter().any(|id| id.eq_ignore_ascii_case(&conn.provider))
            })
        })
        .filter(|conn| {
            wanted_statuses.is_empty() || wanted_statuses.iter().any(|want| account_status(conn) == *want)
        })
        .collect();

    if let Some(sort) = query.sort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (descending, key) = match sort.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, sort),
        };
        filtered.sort_by(|left, right| {
            let order = match key {
                "priority" => left.priority.cmp(&right.priority),
                "provider" => left.provider.to_ascii_lowercase().cmp(&right.provider.to_ascii_lowercase()),
                "name" | "displayName" => {
                    name_key(left).unwrap_or_default().cmp(&name_key(right).unwrap_or_default())
                }
                _ => left.id.cmp(&right.id),
            };
            if descending { order.reverse() } else { order }
        });
    }

    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(50).clamp(1, 500);
    let total = filtered.len();
    let total_pages = (total + page_size - 1) / page_size;
    let start = (page - 1).saturating_mul(page_size);
    let connections: Vec<Value> = filtered
        .into_iter()
        .skip(start)
        .take(page_size)
        .map(safe_connection)
        .collect();

    Ok(Json(json!({
        "connections": connections,
        "providerOptions": options,
        "pagination": {
            "page": page,
            "pageSize": page_size,
            "total": total,
            "totalPages": total_pages,
        },
        "totals": {
            "eligibleConnections": snap.connections.len(),
            "providerFilteredConnections": total,
        },
    })))
}

fn headers_for(snap: &Snapshot, key: &str) -> Value {
    snap.settings
        .extra
        .get("providerOverrides")
        .and_then(|v| v.get(key))
        .and_then(|v| v.get("headers"))
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn find_provider_key(snap: &Snapshot, id: &str) -> Result<String, ApiError> {
    snap.connections
        .iter()
        .find(|conn| conn.id == id)
        .map(provider_key)
        .ok_or_else(|| ApiError::not_found(format!("provider {id} not found")))
}

pub async fn get_overrides(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let snap = state.loader.snapshot();
    let key = find_provider_key(&snap, &id)?;
    Ok(Json(json!({ "headers": headers_for(&snap, &key) })))
}

pub async fn put_overrides(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError::bad("body must be an object"))?;
    let headers = obj.get("headers").cloned().unwrap_or_else(|| json!({}));
    if !headers.is_object() {
        return Err(ApiError::bad("headers must be an object"));
    }
    let key = find_provider_key(&state.loader.snapshot(), &id)?;

    let mut snap = state.loader.snapshot().as_ref().clone();
    if !snap.settings.extra.is_object() {
        snap.settings.extra = json!({});
    }
    let root = snap
        .settings
        .extra
        .as_object_mut()
        .expect("settings.extra is an object");
    let overrides = root
        .entry("providerOverrides".to_owned())
        .or_insert_with(|| json!({}));
    if !overrides.is_object() {
        *overrides = json!({});
    }
    let map = overrides
        .as_object_mut()
        .expect("providerOverrides is an object");
    if headers.as_object().is_some_and(|h| h.is_empty()) {
        map.remove(&key);
    } else {
        map.insert(key, json!({ "headers": headers.clone() }));
    }

    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "headers": headers })))
}
