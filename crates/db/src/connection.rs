//! Koneksi SQLite tunggal dan helper query.
//!
//! Referensi memakai satu adapter global (bun/better/node/sql.js) yang dipakai bersama oleh
//! dashboard dan gateway. Di sini satu `Connection` memegang `rusqlite::Connection`, dengan
//! WAL + `busy_timeout` dari `PRAGMA_SQL` supaya penulis bersamaan tidak gagal instan.
//!
//! Semua SQL memakai placeholder bernomor (`?1`, `?2`, …), bukan `?` anonim: jumlah parameter
//! anonim menentukan posisi yang di-bind, sehingga query dengan parameter lebih sedikit dari
//! jumlah `?` bisa membaca nilai yang salah tanpa error.

use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{params_from_iter, Connection as Sqlite, OpenFlags, Row, TransactionBehavior};
use serde_json::Value;

use crate::error::Result;
use crate::helpers::{parse_json, strip_null_bytes, stringify_json};
use crate::paths::Paths;
use crate::schema::PRAGMA_SQL;

pub struct Connection {
    inner: Sqlite,
    paths: Paths,
}

impl Connection {
    /// Buka database di lokasi referensi (`<data_dir>/db/data.sqlite`), membuat direktori dan
    /// menjalankan migrasi bila perlu.
    pub fn open(paths: Paths) -> Result<Self> {
        paths.ensure_dirs()?;
        let file = paths.data_file();
        make_private(&file, &paths.backups_dir())?;
        let mut connection = Self::open_file(&file)?;
        connection.paths = paths;
        connection.migrate()?;
        Ok(connection)
    }

    /// Buka file database tanpa migrasi otomatis.
    pub fn open_file(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let inner = Sqlite::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        inner.busy_timeout(std::time::Duration::from_millis(5000))?;
        inner.execute_batch(PRAGMA_SQL)?;
        let paths = path
            .parent()
            .and_then(Path::parent)
            .map(Paths::at)
            .unwrap_or_else(|| Paths::at("."));
        Ok(Self { inner, paths })
    }

    /// Buka hanya-baca, untuk membaca database referensi tanpa menyentuhnya.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let inner = Sqlite::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let paths = path
            .parent()
            .and_then(Path::parent)
            .map(Paths::at)
            .unwrap_or_else(|| Paths::at("."));
        Ok(Self { inner, paths })
    }

    /// Database in-memory; semua test memakai ini supaya tidak butuh disk.
    pub fn in_memory() -> Result<Self> {
        let inner = Sqlite::open_in_memory()?;
        inner.execute_batch(PRAGMA_SQL)?;
        Ok(Self {
            inner,
            paths: Paths::at(":memory:"),
        })
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn raw(&self) -> &Sqlite {
        &self.inner
    }

    /// Eksekusi tanpa hasil (DDL, multi-statement).
    pub fn exec(&self, sql: &str) -> Result<()> {
        self.inner.execute_batch(sql)?;
        Ok(())
    }

    /// Jalankan DML dengan parameter JSON: string dibersihkan dari NUL, nilai lain dipetakan
    /// ke tipe SQLite yang sesuai.
    pub fn run(&self, sql: &str, params: &[Value]) -> Result<usize> {
        let values = bind_values(params);
        Ok(self.inner.execute(sql, params_from_iter(values.iter()))?)
    }

    /// Ambil satu kolom teks dari baris pertama, bila ada.
    pub fn get_text(&self, sql: &str, params: &[Value]) -> Result<Option<String>> {
        let values = bind_values(params);
        let mut statement = self.inner.prepare(sql)?;
        let mut rows = statement.query(params_from_iter(values.iter()))?;
        match rows.next()? {
            Some(row) => Ok(match row.get_ref(0)? {
                ValueRef::Null => None,
                ValueRef::Text(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
                ValueRef::Integer(value) => Some(value.to_string()),
                ValueRef::Real(value) => Some(value.to_string()),
                ValueRef::Blob(_) => None,
            }),
            None => Ok(None),
        }
    }

    /// Seluruh baris sebagai map kolom → JSON; dipakai repository yang mengembalikan data
    /// apa adanya ke dashboard.
    pub fn all(&self, sql: &str, params: &[Value]) -> Result<Vec<serde_json::Map<String, Value>>> {
        let values = bind_values(params);
        let mut statement = self.inner.prepare(sql)?;
        let column_names: Vec<String> = statement
            .column_names()
            .map(str::to_owned)
            .collect();
        let mut rows = statement.query(params_from_iter(values.iter()))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let mut object = serde_json::Map::with_capacity(column_names.len());
            for (index, name) in column_names.iter().enumerate() {
                object.insert(name.clone(), column_to_json(row, index)?);
            }
            out.push(object);
        }
        Ok(out)
    }

    pub fn count(&self, table: &str) -> Result<i64> {
        let sql = format!("SELECT COUNT(*) AS c FROM {table}");
        Ok(self
            .get_text(&sql, &[])?
            .and_then(|text| text.parse().ok())
            .unwrap_or(0))
    }

    /// Bungkus beberapa penulisan dalam satu transaksi; rollback bila closure gagal.
    pub fn transaction<T>(
        &mut self,
        body: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        // Langsung ambil kunci tulis: transaksi yang membaca dulu lalu menulis akan gagal tanpa
        // menunggu kalau proses lain sempat menulis di antaranya.
        let transaction = self.inner.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = body(&transaction)?;
        transaction.commit()?;
        Ok(value)
    }

    // ---- _meta (helpers/metaStore.js) ----

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        self.get_text("SELECT value FROM _meta WHERE key = ?1", &[Value::from(key)])
    }

    pub fn meta_or(&self, key: &str, fallback: &str) -> Result<String> {
        Ok(self.get_meta(key)?.unwrap_or_else(|| fallback.to_string()))
    }

    pub fn set_meta(&self, key: &str, value: impl ToString) -> Result<()> {
        self.run(
            "INSERT INTO _meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            &[Value::from(key), Value::from(value.to_string())],
        )?;
        Ok(())
    }

    // ---- kv (helpers/kvStore.js) ----

    pub fn kv_get(&self, scope: &str, key: &str, fallback: Value) -> Result<Value> {
        let raw = self.get_text(
            "SELECT value FROM kv WHERE scope = ?1 AND key = ?2",
            &[Value::from(scope), Value::from(key)],
        )?;
        Ok(parse_json(raw.as_deref(), fallback))
    }

    pub fn kv_get_all(&self, scope: &str) -> Result<serde_json::Map<String, Value>> {
        let rows = self.all(
            "SELECT key, value FROM kv WHERE scope = ?1 ORDER BY key",
            &[Value::from(scope)],
        )?;
        let mut out = serde_json::Map::new();
        for row in rows {
            let key = row
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let value = parse_json(row.get("value").and_then(Value::as_str), Value::Null);
            out.insert(key, value);
        }
        Ok(out)
    }

    pub fn kv_set(&self, scope: &str, key: &str, value: &Value) -> Result<()> {
        self.run(
            "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            &[
                Value::from(scope),
                Value::from(key),
                Value::from(stringify_json(value)),
            ],
        )?;
        Ok(())
    }

    pub fn kv_set_many(
        &mut self,
        scope: &str,
        entries: &serde_json::Map<String, Value>,
    ) -> Result<()> {
        let scope = scope.to_string();
        let entries: Vec<(String, String)> = entries
            .iter()
            .map(|(key, value)| (key.clone(), stringify_json(value)))
            .collect();
        self.transaction(|tx| {
            for (key, value) in &entries {
                tx.execute(
                    "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![scope, key, value],
                )?;
            }
            Ok(())
        })
    }

    pub fn kv_remove(&self, scope: &str, key: &str) -> Result<()> {
        self.run(
            "DELETE FROM kv WHERE scope = ?1 AND key = ?2",
            &[Value::from(scope), Value::from(key)],
        )?;
        Ok(())
    }

    pub fn kv_clear(&self, scope: &str) -> Result<()> {
        self.run("DELETE FROM kv WHERE scope = ?1", &[Value::from(scope)])?;
        Ok(())
    }

    fn migrate(&self) -> Result<()> {
        crate::migrate::run_migration_once(self)
    }
}

/// Isinya kredensial. Di Unix hanya pemiliknya yang bisa membaca (file `-wal` mengikuti izin file
/// utamanya); di Windows folder profil sudah tertutup untuk akun lain.
#[cfg(unix)]
fn make_private(file: &Path, backups: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(file)?;
    std::fs::set_permissions(backups, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn make_private(_file: &Path, _backups: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Parameter binding: string dibersihkan dari NUL, angka/boolean/null dipetakan langsung.
fn bind_values(params: &[Value]) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value as Sql;

    params
        .iter()
        .map(|value| match value {
            Value::Null => Sql::Null,
            Value::Bool(flag) => Sql::Integer(i64::from(*flag)),
            Value::Number(number) => {
                if let Some(int) = number.as_i64() {
                    Sql::Integer(int)
                } else if let Some(float) = number.as_f64() {
                    Sql::Real(float)
                } else {
                    Sql::Null
                }
            }
            Value::String(text) => Sql::Text(strip_null_bytes(text).into_owned()),
            other => Sql::Text(other.to_string()),
        })
        .collect()
}

fn column_to_json(row: &Row<'_>, index: usize) -> Result<Value> {
    Ok(match row.get_ref(index)? {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(value) => Value::from(value),
        ValueRef::Real(value) => Value::from(value),
        ValueRef::Text(bytes) => Value::from(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => Value::from(String::from_utf8_lossy(bytes).into_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seeded() -> Connection {
        let connection = Connection::in_memory().expect("in-memory db");
        connection.migrate().expect("migrasi awal");
        connection
    }

    #[test]
    fn migration_creates_all_tables() {
        let connection = seeded();
        for def in crate::schema::TABLES {
            let sql = format!("SELECT COUNT(*) AS c FROM {}", def.name);
            connection
                .get_text(&sql, &[])
                .unwrap_or_else(|error| panic!("tabel {} tidak ada: {error}", def.name));
        }
    }

    #[test]
    fn meta_roundtrip() {
        let connection = seeded();
        assert_eq!(connection.get_meta("tidak-ada").unwrap(), None);
        connection.set_meta("schemaVersion", 2).unwrap();
        assert_eq!(
            connection.get_meta("schemaVersion").unwrap().as_deref(),
            Some("2")
        );
        connection.set_meta("schemaVersion", 3).unwrap();
        assert_eq!(
            connection.get_meta("schemaVersion").unwrap().as_deref(),
            Some("3")
        );
    }

    #[test]
    fn kv_roundtrip_and_scoping() {
        let mut connection = seeded();
        connection
            .kv_set("modelAliases", "gpt", &json!("gpt-4o"))
            .unwrap();
        connection
            .kv_set("pricing", "gpt", &json!({ "in": 1 }))
            .unwrap();
        assert_eq!(
            connection
                .kv_get("modelAliases", "gpt", Value::Null)
                .unwrap(),
            json!("gpt-4o")
        );
        assert_eq!(
            connection.kv_get("pricing", "gpt", Value::Null).unwrap(),
            json!({ "in": 1 })
        );
        assert_eq!(
            connection
                .kv_get("modelAliases", "tidak-ada", json!("fallback"))
                .unwrap(),
            json!("fallback")
        );

        connection
            .kv_set_many(
                "disabledModels",
                json!({ "a": [1], "b": [2] }).as_object().unwrap(),
            )
            .unwrap();
        assert_eq!(connection.kv_get_all("disabledModels").unwrap().len(), 2);

        connection.kv_remove("modelAliases", "gpt").unwrap();
        assert_eq!(
            connection.kv_get("modelAliases", "gpt", Value::Null).unwrap(),
            Value::Null
        );
        connection.kv_clear("disabledModels").unwrap();
        assert!(connection.kv_get_all("disabledModels").unwrap().is_empty());
    }

    #[test]
    fn strings_with_nul_bytes_are_sanitised() {
        let connection = seeded();
        connection
            .run(
                "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)",
                &[json!("s"), json!("k\0ey"), json!("v\0alue")],
            )
            .unwrap();
        assert_eq!(connection.count("kv").unwrap(), 1);
        let rows = connection.all("SELECT scope, key, value FROM kv", &[]).unwrap();
        let stored_key = rows[0].get("key").and_then(Value::as_str).unwrap_or_default();
        let stored_value = rows[0]
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert_eq!(stored_key, "key", "kunci tersimpan harus bebas NUL");
        assert_eq!(stored_value, "value", "nilai tersimpan harus bebas NUL");
    }

    #[test]
    fn kv_columns_hold_json_not_raw_text() {
        // Kontrak kolom `value` adalah JSON: `parseJson` mengembalikan fallback untuk teks
        // mentah. Ini sengaja dicatat sebagai test supaya tidak dikira bug NUL.
        let connection = seeded();
        connection
            .run(
                "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)",
                &[json!("s"), json!("k"), json!("bukan-json")],
            )
            .unwrap();
        assert_eq!(
            connection.kv_get("s", "k", json!("fallback")).unwrap(),
            json!("fallback")
        );
        assert_eq!(
            connection.kv_get("s", "k", Value::Null).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn sql_with_fewer_params_than_placeholders_is_detectable() {
        // Regresi: dengan `?` anonim, query ini dulu mengembalikan None alih-alih "key".
        // Penomoran eksplisit membuat rusqlite melaporkan parameter yang tidak terikat.
        let connection = seeded();
        connection
            .run(
                "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)",
                &[json!("s"), json!("k"), json!("v")],
            )
            .unwrap();
        let found = connection
            .get_text("SELECT value FROM kv WHERE scope = ?1", &[json!("s")])
            .unwrap();
        assert_eq!(found.as_deref(), Some("v"));

        let missing = connection.get_text("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", &[json!("s")]);
        assert!(missing.is_err(), "parameter kurang harus jadi error, bukan diam-diam None");
    }
}
