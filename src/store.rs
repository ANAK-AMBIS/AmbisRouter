// Owner: agent-store. Implement `SqliteStore` (ConfigStore) here.
use crate::contracts::{
    ApiKey, BridgeError, Combo, ConfigStore, Connection, ProviderNode, Settings, Snapshot,
};
use rusqlite::{types::ValueRef, Connection as SqliteConnection, OpenFlags, Statement};
use serde_json::{Map, Value};
use std::path::PathBuf;

/// 9router config bridge. SQLite dibuka read-only; tidak pernah menulis DB.
pub struct SqliteStore {
    pub path: PathBuf,
}

impl SqliteStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl ConfigStore for SqliteStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        if !self.path.exists() {
            return Ok(Snapshot::default());
        }
        let conn = SqliteConnection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut snap = Snapshot::default();
        load_settings(&conn, &mut snap)?;
        load_connections(&conn, &mut snap)?;
        load_nodes(&conn, &mut snap)?;
        load_api_keys(&conn, &mut snap)?;
        load_combos(&conn, &mut snap)?;
        load_kv(&conn, &mut snap)?;
        load_proxy_pools(&conn, &mut snap)?;
        load_usage_history(&conn, &mut snap)?;
        load_request_details(&conn, &mut snap)?;
        Ok(snap)
    }
}

/// Tabel absen = kosong, bukan error. DB kosong valid untuk config bridge.
fn prepare<'a>(
    conn: &'a SqliteConnection,
    table: &str,
) -> Result<Option<Statement<'a>>, BridgeError> {
    let present = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |_| Ok(()),
        )
        .is_ok();
    if !present {
        return Ok(None);
    }
    // ponytail: `table` konstanta internal, bukan input user — aman disisipkan.
    Ok(Some(conn.prepare(&format!("SELECT * FROM \"{table}\""))?))
}

/// Kolom SQL → Value. Kolom tak dikenal / blob dibaca sebagai null.
fn cell(row: &rusqlite::Row<'_>, key: &str) -> Value {
    match row.get_ref(key) {
        Ok(ValueRef::Null) | Ok(ValueRef::Blob(_)) => Value::Null,
        Ok(ValueRef::Integer(i)) => Value::from(i),
        Ok(ValueRef::Real(f)) => Value::from(f),
        Ok(ValueRef::Text(t)) => Value::from(String::from_utf8_lossy(t).into_owned()),
        Err(_) => Value::Null, // ponytail: kolom opsional boleh absen dari skema.
    }
}

fn json_cell(row: &rusqlite::Row<'_>, key: &str, fallback: Value) -> Value {
    match cell(row, key) {
        Value::Null => fallback,
        Value::String(s) => serde_json::from_str(&s).unwrap_or(fallback),
        v => v,
    }
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(s) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn put_string(m: &mut Map<String, Value>, key: &str, v: Value) {
    if let Some(s) = text(&v) {
        m.insert(key.into(), Value::String(s));
    }
}

fn priority(row: &rusqlite::Row<'_>) -> Option<i64> {
    let v = cell(row, "priority");
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn load_settings(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "settings")? {
        let mut rows = st.query([])?;
        if let Some(row) = rows.next()? {
            let data = json_cell(row, "data", Value::Object(Map::new()));
            snap.settings = serde_json::from_value::<Settings>(data)?;
        }
    }
    Ok(())
}

fn load_connections(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "providerConnections")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let raw = json_cell(row, "data", Value::Object(Map::new()));
            let mut m = obj(raw.clone());
            // Kolom SQL menang atas kunci sama di JSON; kunci lain dari JSON dipertahankan.
            if let Some(id) = text(&cell(row, "id")) {
                m.insert("id".into(), Value::String(id));
            }
            if let Some(provider) = text(&cell(row, "provider")) {
                m.insert("provider".into(), Value::String(provider));
            }
            if let Some(auth) = text(&cell(row, "authType")) {
                m.insert("authType".into(), Value::String(auth));
            }
            put_string(&mut m, "name", cell(row, "name"));
            put_string(&mut m, "email", cell(row, "email"));
            if let Some(p) = priority(row) {
                m.insert("priority".into(), Value::from(p));
            }
            let active = cell(row, "isActive");
            if !active.is_null() {
                m.insert("isActive".into(), Value::Bool(truthy(&active)));
            }
            m.insert("data".into(), raw);
            snap.connections
                .push(serde_json::from_value::<Connection>(Value::Object(m))?);
        }
    }
    Ok(())
}

fn load_nodes(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "providerNodes")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            // baseUrl / apiType ada di JSON `data`, bukan kolom SQL.
            let mut m = obj(json_cell(row, "data", Value::Object(Map::new())));
            if let Some(id) = text(&cell(row, "id")) {
                m.insert("id".into(), Value::String(id));
            }
            if let Some(t) = text(&cell(row, "type")) {
                m.insert("type".into(), Value::String(t));
            }
            put_string(&mut m, "name", cell(row, "name"));
            snap.nodes
                .push(serde_json::from_value::<ProviderNode>(Value::Object(m))?);
        }
    }
    Ok(())
}

fn load_api_keys(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "apiKeys")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let mut m = Map::new();
            m.insert(
                "id".into(),
                Value::String(text(&cell(row, "id")).unwrap_or_default()),
            );
            m.insert(
                "key".into(),
                Value::String(text(&cell(row, "key")).unwrap_or_default()),
            );
            put_string(&mut m, "name", cell(row, "name"));
            put_string(&mut m, "machineId", cell(row, "machineId"));
            m.insert(
                "isActive".into(),
                Value::Bool(truthy(&cell(row, "isActive"))),
            );
            m.insert(
                "accessRestricted".into(),
                Value::Bool(truthy(&cell(row, "accessRestricted"))),
            );
            m.insert(
                "accessAllow".into(),
                json_cell(row, "accessAllow", Value::Array(vec![])),
            );
            snap.api_keys
                .push(serde_json::from_value::<ApiKey>(Value::Object(m))?);
        }
    }
    Ok(())
}

fn load_combos(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "combos")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let mut m = Map::new();
            m.insert(
                "id".into(),
                Value::String(text(&cell(row, "id")).unwrap_or_default()),
            );
            m.insert(
                "name".into(),
                Value::String(text(&cell(row, "name")).unwrap_or_default()),
            );
            put_string(&mut m, "kind", cell(row, "kind"));
            m.insert("models".into(), json_cell(row, "models", Value::Array(vec![])));
            snap.combos
                .push(serde_json::from_value::<Combo>(Value::Object(m))?);
        }
    }
    Ok(())
}

fn load_kv(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "kv")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let scope = text(&cell(row, "scope")).unwrap_or_default();
            let key = text(&cell(row, "key")).unwrap_or_default();
            if key.is_empty() {
                continue;
            }
            let value = json_cell(row, "value", Value::Null);
            match scope.as_str() {
                "modelAliases" => {
                    // ponytail: value harus JSON string; tipe lain diabaikan.
                    if let Some(target) = value.as_str() {
                        snap.aliases.insert(key, target.to_owned());
                    }
                }
                "pricing" => {
                    if !snap.pricing.is_object() {
                        snap.pricing = Value::Object(Map::new());
                    }
                    if let Some(pricing) = snap.pricing.as_object_mut() {
                        pricing.insert(key, value);
                    }
                }
                "customModels" => snap.custom_models.push(value),
                "disabledModels" => {
                    if let Some(ids) = value.as_array() {
                        snap.disabled_models.insert(
                            key,
                            ids.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                        );
                    }
                }
                "mitmAlias" => {
                    if let Some(target) = value.as_str() {
                        snap.mitm_alias.insert(key, target.to_owned());
                    } else if let Some(o) = value.as_object() {
                        if let Some(alias) = o.get("alias").and_then(Value::as_str) {
                            snap.mitm_alias.insert(key, alias.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn row_json(row: &rusqlite::Row<'_>, keys: &[&str]) -> Value {
    let mut m = Map::new();
    for key in keys {
        m.insert((*key).to_owned(), cell(row, key));
    }
    for key in ["data", "tokens", "meta", "models", "accessAllow"] {
        if let Ok(ValueRef::Text(t)) = row.get_ref(key) {
            if let Ok(v) = serde_json::from_slice::<Value>(t) {
                m.insert(key.to_owned(), v);
                continue;
            }
        }
        m.entry(key.to_owned()).or_insert(cell(row, key));
    }
    Value::Object(m)
}

fn load_proxy_pools(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "proxyPools")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            snap.proxy_pools.push(row_json(
                row,
                &["id", "isActive", "testStatus", "createdAt", "updatedAt"],
            ));
        }
    }
    Ok(())
}

fn load_usage_history(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "usageHistory")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            snap.usage_history.push(row_json(
                row,
                &[
                    "id", "timestamp", "provider", "model", "connectionId", "apiKey", "endpoint",
                    "promptTokens", "completionTokens", "cost", "status",
                ],
            ));
        }
    }
    Ok(())
}

fn load_request_details(conn: &SqliteConnection, snap: &mut Snapshot) -> Result<(), BridgeError> {
    if let Some(mut st) = prepare(conn, "requestDetails")? {
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            snap.request_details.push(row_json(
                row,
                &["id", "timestamp", "provider", "model", "connectionId", "status"],
            ));
        }
    }
    Ok(())
}
