//! Tabel sederhana bertenaga `data` JSON: `providerNodes`, `proxyPools`, `combos`.
//!
//! Polanya identik dengan `connections`: kolom tetap diangkat, sisanya tersimpan di kolom
//! `data`. Bedanya, ketiganya tidak punya aturan dedup/health khusus provider.

use serde_json::{json, Map, Value};

use crate::connection::Connection;
use crate::error::Result;
use crate::helpers::parse_json;
use crate::repos::connections::{new_uuid_v4, sql_to_json};

pub type Record = Map<String, Value>;

fn now() -> String {
    crate::backup::now_iso8601()
}

fn text_of(record: &Record, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).map(str::to_string)
}

/// `isActive === false ? 0 : 1` dari referensi.
fn active_flag(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Bool(false)) => 0,
        _ => 1,
    }
}

fn bool_flag(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

// ---------------------------------------------------------------------------
// providerNodes
// ---------------------------------------------------------------------------

const NODE_COLUMNS: &str = "id, type, name, data, createdAt, updatedAt";

fn node_to_row(node: &Record) -> Vec<Value> {
    let mut data = node.clone();
    let mut take = |key: &str| data.remove(key).unwrap_or(Value::Null);
    let id = take("id");
    let node_type = take("type");
    let name = take("name");
    let created = take("createdAt");
    let updated = take("updatedAt");
    vec![
        id,
        node_type,
        name,
        Value::from(crate::helpers::stringify_json(&Value::Object(data))),
        created,
        updated,
    ]
}

fn read_rows(
    statement: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<Record>> {
    let mut cursor = statement.query(params)?;
    let mut rows = Vec::new();
    while let Some(row) = cursor.next()? {
        let mut record = Map::new();
        for name in ["id", "type", "name", "data", "createdAt", "updatedAt"] {
            let index = row.as_ref().column_index(name).expect("kolom providerNodes");
            record.insert(name.to_string(), sql_to_json(row.get::<_, rusqlite::types::Value>(index)?));
        }
        rows.push(record);
    }
    Ok(rows)
}

fn upsert_node(tx: &rusqlite::Transaction<'_>, node: &Record) -> Result<()> {
    let params = node_to_row(node);
    tx.execute(
        "INSERT INTO providerNodes(id, type, name, data, createdAt, updatedAt)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
           type=excluded.type, name=excluded.name, data=excluded.data, updatedAt=excluded.updatedAt",
        rusqlite::params_from_iter(crate::repos::connections::bind_json_pub(&params)),
    )?;
    Ok(())
}

pub fn get_nodes(connection: &Connection, node_type: Option<&str>) -> Result<Vec<Record>> {
    let (sql, params) = match node_type {
        Some(node_type) => (
            format!("SELECT {NODE_COLUMNS} FROM providerNodes WHERE type = ?1"),
            vec![Value::from(node_type)],
        ),
        None => (
            format!("SELECT {NODE_COLUMNS} FROM providerNodes"),
            Vec::new(),
        ),
    };
    let rows = connection.all(&sql, &params)?;
    Ok(rows.iter().map(node_from_row).collect())
}

/// Baris mentah → node: `data` menyebar ke permukaan, kolom menang.
fn node_from_row(row: &Record) -> Record {
    let mut node = match row.get("data").and_then(Value::as_str) {
        Some(raw) => match parse_json(Some(raw), json!({})) {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        None => Map::new(),
    };
    for key in ["id", "type", "name", "createdAt", "updatedAt"] {
        node.insert(key.to_string(), row.get(key).cloned().unwrap_or(Value::Null));
    }
    node
}

pub fn get_node_by_id(connection: &Connection, id: &str) -> Result<Option<Record>> {
    let rows = connection.all(
        &format!("SELECT {NODE_COLUMNS} FROM providerNodes WHERE id = ?1"),
        &[Value::from(id)],
    )?;
    Ok(rows.first().map(node_from_row))
}

pub fn create_node(connection: &mut Connection, data: Record) -> Result<Record> {
    let stamp = now();
    let mut node = Map::new();
    node.insert(
        "id".into(),
        data.get("id").cloned().filter(|value| !value.is_null()).unwrap_or_else(|| Value::from(new_uuid_v4())),
    );
    for key in ["type", "name", "prefix", "apiType", "baseUrl"] {
        if let Some(value) = data.get(key) {
            node.insert(key.to_string(), value.clone());
        }
    }
    node.insert("createdAt".into(), Value::from(stamp.clone()));
    node.insert("updatedAt".into(), Value::from(stamp));

    // Field tak dikenal tetap tersimpan di kolom `data` (keputusan yang sama dengan connections).
    let known = ["id", "type", "name", "prefix", "apiType", "baseUrl", "createdAt", "updatedAt"];
    for (key, value) in &data {
        if known.contains(&key.as_str()) || value.is_null() {
            continue;
        }
        node.insert(key.clone(), value.clone());
    }

    connection.transaction(|tx| upsert_node(tx, &node))?;
    Ok(node)
}

pub fn update_node(connection: &mut Connection, id: &str, data: Record) -> Result<Option<Record>> {
    connection.transaction(|tx| {
        let rows = {
            let mut statement = tx.prepare(&format!(
                "SELECT {NODE_COLUMNS} FROM providerNodes WHERE id = ?1"
            ))?;
            read_rows(&mut statement, [id])?
        };
        let Some(row) = rows.first() else { return Ok(None) };
        let mut merged = node_from_row(row);
        for (key, value) in data {
            merged.insert(key, value);
        }
        merged.insert("updatedAt".into(), Value::from(now()));
        upsert_node(tx, &merged)?;
        Ok(Some(merged))
    })
}

/// Hapus node + model kustom miliknya (`kv` scope `customModels`, awalan `{id}|`).
pub fn delete_node(connection: &mut Connection, id: &str) -> Result<Option<Record>> {
    connection.transaction(|tx| {
        let rows = {
            let mut statement = tx.prepare(&format!(
                "SELECT {NODE_COLUMNS} FROM providerNodes WHERE id = ?1"
            ))?;
            read_rows(&mut statement, [id])?
        };
        let Some(row) = rows.first() else { return Ok(None) };
        let removed = node_from_row(row);
        tx.execute("DELETE FROM providerNodes WHERE id = ?1", [id])?;
        tx.execute(
            "DELETE FROM kv WHERE scope = 'customModels' AND key LIKE ?1",
            rusqlite::params![format!("{id}|%")],
        )?;
        Ok(Some(removed))
    })
}

// ---------------------------------------------------------------------------
// proxyPools
// ---------------------------------------------------------------------------

const POOL_COLUMNS: &str = "id, isActive, testStatus, data, createdAt, updatedAt";

fn pool_to_row(pool: &Record) -> Vec<Value> {
    let mut data = pool.clone();
    let mut take = |key: &str| data.remove(key).unwrap_or(Value::Null);
    let id = take("id");
    let is_active = take("isActive");
    let test_status = take("testStatus");
    let created = take("createdAt");
    let updated = take("updatedAt");
    vec![
        id,
        Value::from(active_flag(Some(&is_active))),
        test_status,
        Value::from(crate::helpers::stringify_json(&Value::Object(data))),
        created,
        updated,
    ]
}

fn pool_from_row(row: &Record) -> Record {
    let mut pool = match row.get("data").and_then(Value::as_str) {
        Some(raw) => match parse_json(Some(raw), json!({})) {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        None => Map::new(),
    };
    for key in ["id", "testStatus", "createdAt", "updatedAt"] {
        pool.insert(key.to_string(), row.get(key).cloned().unwrap_or(Value::Null));
    }
    pool.insert(
        "isActive".into(),
        Value::Bool(row.get("isActive").and_then(Value::as_i64) == Some(1)),
    );
    pool
}

pub struct PoolFilter {
    pub is_active: Option<bool>,
    pub test_status: Option<String>,
}

impl PoolFilter {
    pub fn new() -> Self {
        Self {
            is_active: None,
            test_status: None,
        }
    }

    pub fn is_active(mut self, is_active: bool) -> Self {
        self.is_active = Some(is_active);
        self
    }

    pub fn test_status(mut self, test_status: impl Into<String>) -> Self {
        self.test_status = Some(test_status.into());
        self
    }
}

impl Default for PoolFilter {
    fn default() -> Self {
        Self::new()
    }
}

pub fn get_pools(connection: &Connection, filter: &PoolFilter) -> Result<Vec<Record>> {
    let mut sql = format!("SELECT {POOL_COLUMNS} FROM proxyPools");
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    if let Some(is_active) = filter.is_active {
        params.push(Value::from(i64::from(is_active)));
        clauses.push(format!("isActive = ?{}", params.len()));
    }
    if let Some(test_status) = &filter.test_status {
        params.push(Value::from(test_status.clone()));
        clauses.push(format!("testStatus = ?{}", params.len()));
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }

    let rows = connection.all(&sql, &params)?;
    let mut list: Vec<Record> = rows.iter().map(pool_from_row).collect();
    // Referensi: terbaru dulu (`new Date(b.updatedAt) - new Date(a.updatedAt)`).
    list.sort_by(|left, right| {
        let left_stamp = text_of(left, "updatedAt").unwrap_or_default();
        let right_stamp = text_of(right, "updatedAt").unwrap_or_default();
        right_stamp.cmp(&left_stamp)
    });
    Ok(list)
}

pub fn get_pool_by_id(connection: &Connection, id: &str) -> Result<Option<Record>> {
    let rows = connection.all(
        &format!("SELECT {POOL_COLUMNS} FROM proxyPools WHERE id = ?1"),
        &[Value::from(id)],
    )?;
    Ok(rows.first().map(pool_from_row))
}

/// Nilai awal `createProxyPool`; kunci yang tidak dikirim memakai default ini.
const POOL_DEFAULTS: &[(&str, fn() -> Value)] = &[
    ("name", || Value::Null),
    ("proxyUrl", || Value::Null),
    ("noProxy", || json!("")),
    ("type", || json!("http")),
    ("strictProxy", || json!(false)),
    ("testStatus", || json!("unknown")),
    ("lastTestedAt", || Value::Null),
    ("lastError", || Value::Null),
];

pub fn create_pool(connection: &mut Connection, data: Record) -> Result<Record> {
    let stamp = now();
    let mut pool = Map::new();
    pool.insert(
        "id".into(),
        data.get("id").cloned().filter(|value| !value.is_null()).unwrap_or_else(|| Value::from(new_uuid_v4())),
    );
    for (key, default) in POOL_DEFAULTS {
        let value = match data.get(*key) {
            Some(value) if !value.is_null() => value.clone(),
            _ => default(),
        };
        pool.insert((*key).to_string(), value);
    }
    // `isActive` memakai pola `!== undefined ? value : true`.
    pool.insert(
        "isActive".into(),
        data.get("isActive").cloned().unwrap_or_else(|| Value::Bool(true)),
    );
    pool.insert("createdAt".into(), Value::from(stamp.clone()));
    pool.insert("updatedAt".into(), Value::from(stamp));

    connection.transaction(|tx| {
        let params = pool_to_row(&pool);
        tx.execute(
            "INSERT INTO proxyPools(id, isActive, testStatus, data, createdAt, updatedAt)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               isActive=excluded.isActive, testStatus=excluded.testStatus,
               data=excluded.data, updatedAt=excluded.updatedAt",
            rusqlite::params_from_iter(crate::repos::connections::bind_json_pub(&params)),
        )?;
        Ok(())
    })?;
    Ok(pool)
}

pub fn update_pool(connection: &mut Connection, id: &str, data: Record) -> Result<Option<Record>> {
    connection.transaction(|tx| {
        let rows = {
            let mut statement = tx.prepare(&format!(
                "SELECT {POOL_COLUMNS} FROM proxyPools WHERE id = ?1"
            ))?;
            let mut cursor = statement.query([id])?;
            let mut rows = Vec::new();
            while let Some(row) = cursor.next()? {
                let mut record = Map::new();
                for name in ["id", "isActive", "testStatus", "data", "createdAt", "updatedAt"] {
                    let index = row.as_ref().column_index(name).expect("kolom proxyPools");
                    record.insert(name.to_string(), sql_to_json(row.get::<_, rusqlite::types::Value>(index)?));
                }
                rows.push(record);
            }
            rows
        };
        let Some(row) = rows.first() else { return Ok(None) };
        let mut merged = pool_from_row(row);
        for (key, value) in data {
            merged.insert(key, value);
        }
        merged.insert("updatedAt".into(), Value::from(now()));
        let params = pool_to_row(&merged);
        tx.execute(
            "INSERT INTO proxyPools(id, isActive, testStatus, data, createdAt, updatedAt)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               isActive=excluded.isActive, testStatus=excluded.testStatus,
               data=excluded.data, updatedAt=excluded.updatedAt",
            rusqlite::params_from_iter(crate::repos::connections::bind_json_pub(&params)),
        )?;
        Ok(Some(merged))
    })
}

pub fn delete_pool(connection: &mut Connection, id: &str) -> Result<Option<Record>> {
    connection.transaction(|tx| {
        let rows = {
            let mut statement = tx.prepare(&format!(
                "SELECT {POOL_COLUMNS} FROM proxyPools WHERE id = ?1"
            ))?;
            let mut cursor = statement.query([id])?;
            let mut rows = Vec::new();
            while let Some(row) = cursor.next()? {
                let mut record = Map::new();
                for name in ["id", "isActive", "testStatus", "data", "createdAt", "updatedAt"] {
                    let index = row.as_ref().column_index(name).expect("kolom proxyPools");
                    record.insert(name.to_string(), sql_to_json(row.get::<_, rusqlite::types::Value>(index)?));
                }
                rows.push(record);
            }
            rows
        };
        let Some(row) = rows.first() else { return Ok(None) };
        let removed = pool_from_row(row);
        tx.execute("DELETE FROM proxyPools WHERE id = ?1", [id])?;
        Ok(Some(removed))
    })
}

// ---------------------------------------------------------------------------
// combos
// ---------------------------------------------------------------------------

const COMBO_COLUMNS: &str = "id, name, kind, models, createdAt, updatedAt";

fn combo_from_row(row: &Record) -> Record {
    let mut combo = Map::new();
    for key in ["id", "name", "kind", "createdAt", "updatedAt"] {
        combo.insert(key.to_string(), row.get(key).cloned().unwrap_or(Value::Null));
    }
    let models = row
        .get("models")
        .and_then(Value::as_str)
        .map(|raw| parse_json(Some(raw), json!([])))
        .unwrap_or_else(|| json!([]));
    combo.insert("models".into(), models);
    combo
}

pub fn get_combos(connection: &Connection) -> Result<Vec<Record>> {
    let rows = connection.all(
        &format!("SELECT {COMBO_COLUMNS} FROM combos ORDER BY createdAt ASC"),
        &[],
    )?;
    Ok(rows.iter().map(combo_from_row).collect())
}

pub fn get_combo_by_id(connection: &Connection, id: &str) -> Result<Option<Record>> {
    let rows = connection.all(
        &format!("SELECT {COMBO_COLUMNS} FROM combos WHERE id = ?1"),
        &[Value::from(id)],
    )?;
    Ok(rows.first().map(combo_from_row))
}

pub fn get_combo_by_name(connection: &Connection, name: &str) -> Result<Option<Record>> {
    let rows = connection.all(
        &format!("SELECT {COMBO_COLUMNS} FROM combos WHERE name = ?1"),
        &[Value::from(name)],
    )?;
    Ok(rows.first().map(combo_from_row))
}

pub fn create_combo(connection: &mut Connection, data: Record) -> Result<Record> {
    let stamp = now();
    let combo = json!({
        "id": new_uuid_v4(),
        "name": data.get("name").cloned().unwrap_or(Value::Null),
        "kind": data.get("kind").cloned().unwrap_or(Value::Null),
        "models": data.get("models").cloned().unwrap_or_else(|| json!([])),
        "createdAt": stamp.clone(),
        "updatedAt": stamp,
    });
    let combo = combo.as_object().expect("literal").clone();

    connection.transaction(|tx| {
        tx.execute(
            "INSERT INTO combos(id, name, kind, models, createdAt, updatedAt) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                text_of(&combo, "id").unwrap_or_default(),
                text_of(&combo, "name"),
                text_of(&combo, "kind"),
                crate::helpers::stringify_json(combo.get("models").expect("models")),
                text_of(&combo, "createdAt").unwrap_or_default(),
                text_of(&combo, "updatedAt").unwrap_or_default(),
            ],
        )?;
        Ok(())
    })?;
    Ok(combo)
}

pub fn update_combo(connection: &mut Connection, id: &str, data: Record) -> Result<Option<Record>> {
    connection.transaction(|tx| {
        let rows = connection_all_combos(tx, id);
        let Some(row) = rows.first() else { return Ok(None) };
        let mut merged = combo_from_row(row);
        for (key, value) in data {
            merged.insert(key, value);
        }
        merged.insert("updatedAt".into(), Value::from(now()));
        let params = crate::repos::connections::bind_json_pub(&[
            merged.get("name").cloned().unwrap_or(Value::Null),
            merged.get("kind").cloned().unwrap_or(Value::Null),
            Value::from(crate::helpers::stringify_json(
                &merged.get("models").cloned().unwrap_or_else(|| json!([])),
            )),
            Value::from(text_of(&merged, "updatedAt").unwrap_or_default()),
            Value::from(id),
        ]);
        tx.execute(
            "UPDATE combos SET name = ?1, kind = ?2, models = ?3, updatedAt = ?4 WHERE id = ?5",
            rusqlite::params_from_iter(params),
        )?;
        Ok(Some(merged))
    })
}

/// `rusqlite::params!` menolak `Value::Null`? Tidak — yang ditolak adalah `Value` sebagai
/// `ToSql`. Dua pemanggil di atas memakai `params_from_iter(bind_json_pub(..))` untuk itu;
/// yang di sini aman karena argumennya `&str`/`String`/`i64`. Fungsi kecil ini hanya membaca.
fn connection_all_combos(tx: &rusqlite::Transaction<'_>, id: &str) -> Vec<Record> {
    let mut statement = tx
        .prepare(&format!("SELECT {COMBO_COLUMNS} FROM combos WHERE id = ?1"))
        .expect("combos");
    let mut cursor = statement.query([id]).expect("query");
    let mut rows = Vec::new();
    while let Some(row) = cursor.next().expect("baris") {
        let mut record = Map::new();
        for name in ["id", "name", "kind", "models", "createdAt", "updatedAt"] {
            let index = row.as_ref().column_index(name).expect("kolom combos");
            record.insert(name.to_string(), sql_to_json(row.get::<_, rusqlite::types::Value>(index).expect("nilai")));
        }
        rows.push(record);
    }
    rows
}

/// Hapus combo; `true` bila ada baris yang hilang.
pub fn delete_combo(connection: &mut Connection, id: &str) -> Result<bool> {
    connection.transaction(|tx| {
        let changes = tx.execute("DELETE FROM combos WHERE id = ?1", [id])?;
        Ok(changes > 0)
    })
}

// helper publik kecil untuk flag boolean pada Record
pub fn is_active_flag(record: &Record) -> bool {
    bool_flag(record.get("isActive"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::run_migration;

    fn db() -> Connection {
        let connection = Connection::in_memory().expect("db");
        run_migration(&connection).expect("migrasi");
        connection
    }

    #[test]
    fn node_roundtrip_keeps_extra_fields() {
        let mut connection = db();
        let mut data = Map::new();
        data.insert("type".into(), json!("openai-compatible"));
        data.insert("name".into(), json!("Relay"));
        data.insert("baseUrl".into(), json!("https://api.example.com"));
        data.insert("fieldLain".into(), json!({ "nested": true }));

        let created = create_node(&mut connection, data).expect("buat");
        let id = text_of(&created, "id").unwrap();

        let stored = get_node_by_id(&connection, &id).expect("baca").expect("ada");
        assert_eq!(stored.get("baseUrl"), Some(&json!("https://api.example.com")));
        assert_eq!(stored.get("fieldLain"), Some(&json!({ "nested": true })));

        assert_eq!(get_nodes(&connection, Some("openai-compatible")).unwrap().len(), 1);
        assert!(get_nodes(&connection, Some("lain")).unwrap().is_empty());
    }

    #[test]
    fn update_node_merges_and_delete_removes_custom_models() {
        let mut connection = db();
        let mut data = Map::new();
        data.insert("type".into(), json!("openai-compatible"));
        data.insert("name".into(), json!("Lama"));
        let created = create_node(&mut connection, data).expect("buat");
        let id = text_of(&created, "id").unwrap();

        // Seed model kustom milik node ini.
        connection
            .run(
                "INSERT INTO kv(scope, key, value) VALUES('customModels', ?1, ?2)",
                &[Value::from(format!("{id}|m1|llm")), Value::from("{}")],
            )
            .expect("seed");

        let mut patch = Map::new();
        patch.insert("name".into(), json!("Baru"));
        let updated = update_node(&mut connection, &id, patch).expect("update").expect("ada");
        assert_eq!(updated.get("name"), Some(&json!("Baru")));
        // `type` lama bertahan.
        assert_eq!(updated.get("type"), Some(&json!("openai-compatible")));

        assert!(delete_node(&mut connection, &id).expect("hapus").is_some());
        assert!(get_node_by_id(&connection, &id).unwrap().is_none());
        assert_eq!(
            connection
                .count("kv")
                .expect("hitung kv"),
            0,
            "model kustom milik node harus ikut terhapus"
        );
    }

    #[test]
    fn pool_create_defaults_and_filters() {
        let mut connection = db();
        let mut data = Map::new();
        data.insert("name".into(), json!("Pool A"));
        data.insert("proxyUrl".into(), json!("http://proxy:8080"));
        let created = create_pool(&mut connection, data).expect("buat");
        assert_eq!(created.get("type"), Some(&json!("http")));
        assert_eq!(created.get("isActive"), Some(&Value::Bool(true)));
        assert_eq!(created.get("testStatus"), Some(&json!("unknown")));
        assert_eq!(created.get("noProxy"), Some(&json!("")));
        assert_eq!(created.get("strictProxy"), Some(&Value::Bool(false)));

        let mut inactive = Map::new();
        inactive.insert("name".into(), json!("Pool B"));
        inactive.insert("isActive".into(), json!(false));
        // Referensi mengurutkan berdasar `updatedAt` ISO (presisi milidetik); pastikan dua
        // baris punya stamp berbeda supaya urutan terukur, bukan seri.
        std::thread::sleep(std::time::Duration::from_millis(4));
        create_pool(&mut connection, inactive).expect("buat B");

        assert_eq!(get_pools(&connection, &PoolFilter::new()).unwrap().len(), 2);
        assert_eq!(get_pools(&connection, &PoolFilter::new().is_active(true)).unwrap().len(), 1);
        assert_eq!(
            get_pools(&connection, &PoolFilter::new().test_status("unknown")).unwrap().len(),
            2
        );

        // Urutan: terbaru dulu.
        let list = get_pools(&connection, &PoolFilter::new()).unwrap();
        assert_eq!(list[0].get("name"), Some(&json!("Pool B")));
    }

    #[test]
    fn pool_update_merges_and_delete_roundtrip() {
        let mut connection = db();
        let mut data = Map::new();
        data.insert("name".into(), json!("Pool A"));
        let created = create_pool(&mut connection, data).expect("buat");
        let id = text_of(&created, "id").unwrap();

        let mut patch = Map::new();
        patch.insert("testStatus".into(), json!("ok"));
        let updated = update_pool(&mut connection, &id, patch).expect("update").expect("ada");
        assert_eq!(updated.get("testStatus"), Some(&json!("ok")));
        assert_eq!(updated.get("name"), Some(&json!("Pool A")));
        assert!(is_active_flag(&updated));

        assert!(delete_pool(&mut connection, &id).expect("hapus").is_some());
        assert!(get_pool_by_id(&connection, &id).unwrap().is_none());
        assert!(delete_pool(&mut connection, &id).expect("hapus lagi").is_none());
    }

    #[test]
    fn combo_crud_and_lookup_by_name() {
        let mut connection = db();
        let mut data = Map::new();
        data.insert("name".into(), json!("Campuran"));
        data.insert("kind".into(), json!("roundrobin"));
        data.insert("models".into(), json!(["a", "b"]));
        let created = create_combo(&mut connection, data).expect("buat");
        let id = text_of(&created, "id").unwrap();

        assert_eq!(created.get("models"), Some(&json!(["a", "b"])));
        assert_eq!(
            get_combo_by_name(&connection, "Campuran").unwrap().expect("ada").get("id"),
            Some(created.get("id").expect("id"))
        );
        assert!(get_combo_by_name(&connection, "tidak-ada").unwrap().is_none());

        let mut patch = Map::new();
        patch.insert("models".into(), json!(["c"]));
        let updated = update_combo(&mut connection, &id, patch).expect("update").expect("ada");
        assert_eq!(updated.get("models"), Some(&json!(["c"])));
        assert_eq!(updated.get("kind"), Some(&json!("roundrobin")));

        assert_eq!(get_combos(&connection).unwrap().len(), 1);
        assert!(delete_combo(&mut connection, &id).unwrap());
        assert!(!delete_combo(&mut connection, &id).unwrap());
    }

    #[test]
    fn combo_models_come_back_as_array_not_string() {
        let mut connection = db();
        let mut data = Map::new();
        data.insert("name".into(), json!("C"));
        let created = create_combo(&mut connection, data).expect("buat");
        let id = text_of(&created, "id").unwrap();

        let stored = get_combo_by_id(&connection, &id).expect("baca").expect("ada");
        assert!(
            stored.get("models").expect("models").is_array(),
            "models harus array, bukan teks JSON"
        );
    }
}
