//! Migrasi database, salinan `src/lib/db/migrate.js`.
//!
//! Urutan yang harus dijaga (referensi bergantung padanya):
//! 1. deteksi database masih kosong **sebelum** `_meta` diisi versi,
//! 2. backup bila `backupSchemaVersion` tertinggal dari `SCHEMA_VERSION`,
//! 3. migrasi berversi (aman lompat versi),
//! 4. auto-sync aditif: tabel/kolom/index yang belum ada ditambahkan,
//! 5. impor sekali dari file JSON lama **hanya** bila database kosong saat dibuka.

use std::path::Path;

use serde_json::Value;

use crate::backup;
use crate::connection::Connection;
use crate::error::{Error, Result};
use crate::helpers::stringify_json;
use crate::schema::{self, SCHEMA_VERSION, TABLES};

/// Versi aplikasi yang dicatat di `_meta.appVersion`.
pub fn app_version() -> String {
    option_env!("AMBI_APP_VERSION")
        .map(str::to_string)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

pub struct MigrationOutcome {
    pub fresh: bool,
    pub applied: usize,
    pub from_version: i64,
    pub to_version: i64,
    pub imported_legacy: bool,
    pub prefixed_backup: Option<std::path::PathBuf>,
}

/// Jalankan seluruh langkah migrasi pada koneksi.
pub fn run_migration_once(connection: &Connection) -> Result<()> {
    run_migration(connection).map(|_| ())
}

pub fn run_migration(connection: &Connection) -> Result<MigrationOutcome> {
    let paths = connection.paths().clone();
    let fresh = is_fresh_db(connection)?;

    backup::prune_old_backups(&paths);
    connection.exec(&schema::table("_meta").expect("tabel _meta").create_sql())?;

    // Backup diambil sebelum ada perubahan skema apa pun.
    let stored_schema_version = meta_i64(connection, "backupSchemaVersion", 0)?;
    let schema_changing = !fresh && stored_schema_version < SCHEMA_VERSION;
    let prefixed_backup = if schema_changing {
        match take_schema_backup(connection, stored_schema_version) {
            Ok(path) => Some(path),
            Err(error) => {
                tracing::warn!("backup pra-skema gagal (lanjut): {error}");
                None
            }
        }
    } else {
        None
    };

    let migration = run_versioned_migrations(connection)?;

    sync_schema_from_tables(connection)?;
    connection.set_meta("backupSchemaVersion", SCHEMA_VERSION)?;

    let already_imported = paths.migrated_marker().exists();
    let legacy = legacy_payloads(&paths);
    let has_legacy = legacy.iter().any(Option::is_some);

    let mut imported_legacy = false;
    if fresh && has_legacy && !already_imported {
        let backup_dir = backup::make_backup_dir(&paths, "migrate-from-json", &app_version())?;
        for file in paths.legacy_files() {
            backup::backup_file(&file, &backup_dir)?;
        }

        match import_legacy(connection, &legacy) {
            Ok(()) => {
                connection.set_meta("appVersion", app_version())?;
                connection.set_meta("backupSchemaVersion", SCHEMA_VERSION)?;
                connection.set_meta("migratedAt", now_iso8601())?;
                let _ = std::fs::write(paths.migrated_marker(), now_iso8601());
                backup::prune_old_backups(&paths);
                imported_legacy = true;
                tracing::info!("JSON lama diimpor ke SQLite; file JSON dibiarkan di tempatnya");
            }
            Err(Error::MigrationAborted { .. }) => return Err(Error::MigrationAborted {
                table: String::new(),
                expected: 0,
                inserted: 0,
            }),
            Err(error) => return Err(error),
        }
    }

    // Versi aplikasi hanya untuk informasi; perubahan versi app tidak memicu backup.
    let current_app_version = app_version();
    if connection.get_meta("appVersion")?.as_deref() != Some(current_app_version.as_str()) {
        connection.set_meta("appVersion", current_app_version)?;
    }

    Ok(MigrationOutcome {
        fresh,
        applied: migration.applied,
        from_version: migration.from,
        to_version: migration.to,
        imported_legacy,
        prefixed_backup,
    })
}

fn take_schema_backup(connection: &Connection, from_version: i64) -> Result<std::path::PathBuf> {
    let paths = connection.paths().clone();
    let label = format!("schema-{from_version}-to-{SCHEMA_VERSION}");
    let dir = backup::make_backup_dir(&paths, &label, &app_version())?;
    let file = backup::backup_db_lite(connection, &dir)?;
    backup::prune_old_backups(&paths);
    tracing::info!("backup pra-skema {from_version} → {SCHEMA_VERSION}: {}", dir.display());
    Ok(file)
}

struct VersionedResult {
    applied: usize,
    from: i64,
    to: i64,
}

/// Migrasi berversi; aman untuk database yang tertinggal beberapa versi.
fn run_versioned_migrations(connection: &Connection) -> Result<VersionedResult> {
    connection.exec(&schema::table("_meta").expect("tabel _meta").create_sql())?;

    let current = meta_i64(connection, "schemaVersion", 0)?;
    let target = SCHEMA_VERSION;
    if current >= target {
        return Ok(VersionedResult {
            applied: 0,
            from: current,
            to: current,
        });
    }

    let mut applied = 0usize;
    let mut last = current;
    for migration in MIGRATIONS.iter().filter(|migration| migration.version > current) {
        (migration.up)(connection)?;
        connection.set_meta("schemaVersion", migration.version)?;
        applied += 1;
        last = migration.version;
        tracing::info!("migrasi #{} {} diterapkan", migration.version, migration.name);
    }

    // Referensi menstempel `schemaVersion` ke versi skema terkini, bukan ke versi migrasi
    // terakhir: skema bisa sudah lebih baru dari migrasi terakhir yang punya DDL sendiri
    // (mis. kolom baru yang ditambahkan lewat auto-sync). Tanpa ini, database baru tertinggal
    // di versi 1 dan memicu backup pra-skema di setiap pembukaan.
    if last < target {
        connection.set_meta("schemaVersion", target)?;
        last = target;
    }

    Ok(VersionedResult {
        applied,
        from: current,
        to: last,
    })
}

/// Tambah tabel/kolom/index yang belum ada. Hanya aditif: tidak pernah menghapus.
pub fn sync_schema_from_tables(connection: &Connection) -> Result<()> {
    for def in TABLES {
        connection.exec(&def.create_sql())?;

        let existing = existing_columns(connection, def.name)?;
        for (column, column_def) in def.columns {
            if existing.iter().any(|name| name == column) {
                continue;
            }
            // SQLite menolak PRIMARY KEY/UNIQUE pada ADD COLUMN; keduanya hanya sah saat
            // tabel dibuat, jadi dibuang sebelum ALTER.
            let safe_def = strip_create_only_constraints(column_def);
            let sql = format!("ALTER TABLE {} ADD COLUMN {column} {safe_def}", def.name);
            match connection.exec(&sql) {
                Ok(()) => tracing::info!("+kolom {}.{column}", def.name),
                Err(error) => tracing::warn!("gagal menambah kolom {}.{column}: {error}", def.name),
            }
        }

        for index in def.indexes {
            if let Err(error) = connection.exec(index) {
                tracing::debug!("index dilewati ({error}): {index}");
            }
        }
    }
    Ok(())
}

fn existing_columns(connection: &Connection, table: &str) -> Result<Vec<String>> {
    let rows = connection.all(&format!("PRAGMA table_info({table})"), &[])?;
    Ok(rows
        .into_iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// Buang `PRIMARY KEY [AUTOINCREMENT]` dan `UNIQUE` dari definisi kolom.
pub fn strip_create_only_constraints(column_def: &str) -> String {
    let mut out = String::with_capacity(column_def.len());
    let mut rest = column_def;
    loop {
        let lower = rest.to_ascii_lowercase();
        let primary = lower.find("primary key");
        let unique = lower.find("unique");
        let next = match (primary, unique) {
            (Some(p), Some(u)) => Some((p, "primary key", u)),
            (Some(p), None) => Some((p, "primary key", usize::MAX)),
            (None, Some(u)) => Some((u, "unique", usize::MAX)),
            (None, None) => None,
        };
        let Some((at, token, _)) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..at]);
        let after = at + token.len();
        let mut tail = &rest[after..];
        let tail_lower = tail.to_ascii_lowercase();
        let trimmed = tail_lower.trim_start();
        if token == "primary key" && trimmed.starts_with("autoincrement") {
            let offset = tail.len() - trimmed.len();
            tail = &tail[offset + "autoincrement".len()..];
        }
        rest = tail;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_fresh_db(connection: &Connection) -> Result<bool> {
    // Tabel `_meta` mungkin belum ada pada database yang benar-benar baru.
    match connection.count("_meta") {
        Ok(count) => Ok(count == 0),
        Err(_) => Ok(true),
    }
}

fn meta_i64(connection: &Connection, key: &str, fallback: i64) -> Result<i64> {
    Ok(connection
        .get_meta(key)?
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(fallback))
}

// ---------------- impor JSON lama ----------------

fn read_json_safe(path: &Path) -> Option<Value> {
    if !path.exists() {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn legacy_payloads(paths: &crate::paths::Paths) -> [Option<Value>; 4] {
    if !paths.imports_legacy() {
        return [None, None, None, None];
    }
    [
        read_json_safe(&paths.legacy_main()),
        read_json_safe(&paths.legacy_usage()),
        read_json_safe(&paths.legacy_disabled()),
        read_json_safe(&paths.legacy_details()),
    ]
}

fn import_legacy(connection: &Connection, legacy: &[Option<Value>; 4]) -> Result<()> {
    connection.exec("BEGIN IMMEDIATE")?;
    let outcome = (|| -> Result<()> {
        import_legacy_main(connection, legacy[0].as_ref())?;
        import_legacy_usage(connection, legacy[1].as_ref())?;
        import_legacy_disabled(connection, legacy[2].as_ref())?;
        import_legacy_details(connection, legacy[3].as_ref())?;
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            connection.exec("COMMIT")?;
            Ok(())
        }
        Err(error) => {
            let _ = connection.exec("ROLLBACK");
            Err(error)
        }
    }
}

fn import_with_assertion(
    connection: &Connection,
    table: &str,
    rows: &[Value],
    insert: impl Fn(&Value) -> Result<()>,
) -> Result<()> {
    let mut dropped = 0usize;
    for row in rows {
        if insert(row).is_err() {
            dropped += 1;
        }
    }
    let inserted = connection.count(table)? as usize;
    if inserted != rows.len() {
        tracing::warn!(
            "{table}: diharapkan {} baris, terpasang {inserted}, gagal {dropped}",
            rows.len()
        );
        return Err(Error::aborted(table, rows.len(), inserted));
    }
    Ok(())
}

fn as_array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn text_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    match object.get(key) {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Null) | None => None,
        Some(other) => Some(other.to_string()),
    }
}

fn import_legacy_main(connection: &Connection, data: Option<&Value>) -> Result<()> {
    let Some(Value::Object(data)) = data else {
        return Ok(());
    };

    if let Some(settings) = data.get("settings") {
        connection.run(
            "INSERT INTO settings(id, data) VALUES(1, ?1) ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            &[Value::from(stringify_json(settings))],
        )?;
    }

    import_with_assertion(
        connection,
        "providerConnections",
        as_array(data.get("providerConnections")),
        |row| {
            let Value::Object(object) = row else { return Ok(()) };
            let id = text_field(object, "id").unwrap_or_default();
            let rest = without_keys(object, &[
                "id",
                "provider",
                "authType",
                "name",
                "email",
                "priority",
                "isActive",
                "createdAt",
                "updatedAt",
            ]);
            let is_active = if matches!(object.get("isActive"), Some(Value::Bool(false))) { 0 } else { 1 };
            connection.run(
                "INSERT OR REPLACE INTO providerConnections(id, provider, authType, name, email, priority, isActive, data, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    Value::from(id),
                    text_field(object, "provider").map(Value::from).unwrap_or(Value::Null),
                    Value::from(text_field(object, "authType").unwrap_or_else(|| "oauth".into())),
                    opt_text(object, "name"),
                    opt_text(object, "email"),
                    opt_text(object, "priority"),
                    Value::from(is_active),
                    Value::from(stringify_json(&Value::Object(rest))),
                    Value::from(text_field(object, "createdAt").unwrap_or_else(now_iso8601)),
                    Value::from(text_field(object, "updatedAt").unwrap_or_else(now_iso8601)),
                ],
            )?;
            Ok(())
        },
    )?;

    import_with_assertion(connection, "providerNodes", as_array(data.get("providerNodes")), |row| {
        let Value::Object(object) = row else { return Ok(()) };
        let rest = without_keys(object, &["id", "type", "name", "createdAt", "updatedAt"]);
        connection.run(
            "INSERT OR REPLACE INTO providerNodes(id, type, name, data, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?)",
            &[
                Value::from(text_field(object, "id").unwrap_or_default()),
                opt_text(object, "type"),
                opt_text(object, "name"),
                Value::from(stringify_json(&Value::Object(rest))),
                Value::from(text_field(object, "createdAt").unwrap_or_else(now_iso8601)),
                Value::from(text_field(object, "updatedAt").unwrap_or_else(now_iso8601)),
            ],
        )?;
        Ok(())
    })?;

    import_with_assertion(connection, "proxyPools", as_array(data.get("proxyPools")), |row| {
        let Value::Object(object) = row else { return Ok(()) };
        let rest = without_keys(object, &["id", "isActive", "testStatus", "createdAt", "updatedAt"]);
        let is_active = if matches!(object.get("isActive"), Some(Value::Bool(false))) { 0 } else { 1 };
        connection.run(
            "INSERT OR REPLACE INTO proxyPools(id, isActive, testStatus, data, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?)",
            &[
                Value::from(text_field(object, "id").unwrap_or_default()),
                Value::from(is_active),
                Value::from(text_field(object, "testStatus").unwrap_or_else(|| "unknown".into())),
                Value::from(stringify_json(&Value::Object(rest))),
                Value::from(text_field(object, "createdAt").unwrap_or_else(now_iso8601)),
                Value::from(text_field(object, "updatedAt").unwrap_or_else(now_iso8601)),
            ],
        )?;
        Ok(())
    })?;

    import_with_assertion(connection, "apiKeys", as_array(data.get("apiKeys")), |row| {
        let Value::Object(object) = row else { return Ok(()) };
        let is_active = if matches!(object.get("isActive"), Some(Value::Bool(false))) { 0 } else { 1 };
        connection.run(
            "INSERT OR REPLACE INTO apiKeys(id, key, name, machineId, isActive, createdAt) VALUES(?, ?, ?, ?, ?, ?)",
            &[
                Value::from(text_field(object, "id").unwrap_or_default()),
                Value::from(text_field(object, "key").unwrap_or_default()),
                opt_text(object, "name"),
                opt_text(object, "machineId"),
                Value::from(is_active),
                Value::from(text_field(object, "createdAt").unwrap_or_else(now_iso8601)),
            ],
        )?;
        Ok(())
    })?;

    import_with_assertion(connection, "combos", as_array(data.get("combos")), |row| {
        let Value::Object(object) = row else { return Ok(()) };
        let models = object.get("models").cloned().unwrap_or_else(|| Value::Array(vec![]));
        connection.run(
            "INSERT OR REPLACE INTO combos(id, name, kind, models, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?)",
            &[
                Value::from(text_field(object, "id").unwrap_or_default()),
                Value::from(text_field(object, "name").unwrap_or_default()),
                opt_text(object, "kind"),
                Value::from(stringify_json(&models)),
                Value::from(text_field(object, "createdAt").unwrap_or_else(now_iso8601)),
                Value::from(text_field(object, "updatedAt").unwrap_or_else(now_iso8601)),
            ],
        )?;
        Ok(())
    })?;

    for (alias, model) in object_entries(data.get("modelAliases")) {
        connection.run(
            "INSERT OR REPLACE INTO kv(scope, key, value) VALUES('modelAliases', ?, ?)",
            &[Value::from(alias), Value::from(stringify_json(&model))],
        )?;
    }
    for model in as_array(data.get("customModels")) {
        let Value::Object(object) = model else { continue };
        let key = format!(
            "{}|{}|{}",
            text_field(object, "providerAlias").unwrap_or_default(),
            text_field(object, "id").unwrap_or_default(),
            text_field(object, "type").unwrap_or_else(|| "llm".into())
        );
        connection.run(
            "INSERT OR REPLACE INTO kv(scope, key, value) VALUES('customModels', ?, ?)",
            &[Value::from(key), Value::from(stringify_json(model))],
        )?;
    }
    for (tool, mappings) in object_entries(data.get("mitmAlias")) {
        let mappings = if mappings.is_null() { Value::Object(Default::default()) } else { mappings };
        connection.run(
            "INSERT OR REPLACE INTO kv(scope, key, value) VALUES('mitmAlias', ?, ?)",
            &[Value::from(tool), Value::from(stringify_json(&mappings))],
        )?;
    }
    for (provider, models) in object_entries(data.get("pricing")) {
        let models = if models.is_null() { Value::Object(Default::default()) } else { models };
        connection.run(
            "INSERT OR REPLACE INTO kv(scope, key, value) VALUES('pricing', ?, ?)",
            &[Value::from(provider), Value::from(stringify_json(&models))],
        )?;
    }

    Ok(())
}

fn import_legacy_usage(connection: &Connection, data: Option<&Value>) -> Result<()> {
    let Some(Value::Object(data)) = data else {
        return Ok(());
    };

    for entry in as_array(data.get("history")) {
        let Value::Object(object) = entry else { continue };
        let tokens = object.get("tokens").cloned().unwrap_or(Value::Null);
        let token_number = |keys: &[&str]| -> i64 {
            for key in keys {
                if let Some(value) = tokens.get(key).and_then(Value::as_i64) {
                    return value;
                }
            }
            0
        };
        connection.run(
            "INSERT INTO usageHistory(timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, status, tokens, meta) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            &[
                Value::from(text_field(object, "timestamp").unwrap_or_else(now_iso8601)),
                opt_text(object, "provider"),
                opt_text(object, "model"),
                opt_text(object, "connectionId"),
                opt_text(object, "apiKey"),
                opt_text(object, "endpoint"),
                Value::from(token_number(&["prompt_tokens", "input_tokens"])),
                Value::from(token_number(&["completion_tokens", "output_tokens"])),
                Value::from(object.get("cost").and_then(Value::as_f64).unwrap_or(0.0)),
                Value::from(text_field(object, "status").unwrap_or_else(|| "ok".into())),
                Value::from(stringify_json(&tokens)),
                Value::from(stringify_json(&Value::Object(Default::default()))),
            ],
        )?;
    }

    for (date_key, day) in object_entries(data.get("dailySummary")) {
        connection.run(
            "INSERT OR REPLACE INTO usageDaily(dateKey, data) VALUES(?, ?)",
            &[Value::from(date_key), Value::from(stringify_json(&day))],
        )?;
    }

    if let Some(total) = data.get("totalRequestsLifetime").and_then(Value::as_i64) {
        connection.set_meta("totalRequestsLifetime", total)?;
    }

    Ok(())
}

fn import_legacy_disabled(connection: &Connection, data: Option<&Value>) -> Result<()> {
    let Some(Value::Object(data)) = data else {
        return Ok(());
    };
    let Some(Value::Object(disabled)) = data.get("disabled") else {
        return Ok(());
    };
    for (provider, ids) in disabled {
        let ids = if ids.is_null() { Value::Array(vec![]) } else { ids.clone() };
        connection.run(
            "INSERT OR REPLACE INTO kv(scope, key, value) VALUES('disabledModels', ?, ?)",
            &[Value::from(provider.clone()), Value::from(stringify_json(&ids))],
        )?;
    }
    Ok(())
}

fn import_legacy_details(connection: &Connection, data: Option<&Value>) -> Result<()> {
    let Some(Value::Object(data)) = data else {
        return Ok(());
    };
    for record in as_array(data.get("records")) {
        let Value::Object(object) = record else { continue };
        connection.run(
            "INSERT OR REPLACE INTO requestDetails(id, timestamp, provider, model, connectionId, status, data) VALUES(?, ?, ?, ?, ?, ?, ?)",
            &[
                Value::from(text_field(object, "id").unwrap_or_default()),
                Value::from(text_field(object, "timestamp").unwrap_or_else(now_iso8601)),
                opt_text(object, "provider"),
                opt_text(object, "model"),
                opt_text(object, "connectionId"),
                opt_text(object, "status"),
                Value::from(stringify_json(record)),
            ],
        )?;
    }
    Ok(())
}

fn opt_text(object: &serde_json::Map<String, Value>, key: &str) -> Value {
    match object.get(key) {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(text)) => Value::from(text.clone()),
        Some(other) => Value::from(other.to_string()),
    }
}

fn without_keys(object: &serde_json::Map<String, Value>, keys: &[&str]) -> serde_json::Map<String, Value> {
    object
        .iter()
        .filter(|(key, _)| !keys.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn object_entries(value: Option<&Value>) -> Vec<(String, Value)> {
    match value {
        Some(Value::Object(map)) => map.iter().map(|(key, value)| (key.clone(), value.clone())).collect(),
        _ => Vec::new(),
    }
}

/// `new Date().toISOString()` — `YYYY-MM-DDTHH:MM:SS.sssZ`.
pub fn now_iso8601() -> String {
    crate::backup::now_iso8601()
}

struct Migration {
    version: i64,
    name: &'static str,
    up: fn(&Connection) -> Result<()>,
}

/// Registry migrasi berversi; entri baru ditambahkan dengan versi naik.
const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "initial",
    up: initial_schema,
}];

fn initial_schema(connection: &Connection) -> Result<()> {
    for def in TABLES {
        connection.exec(&def.create_sql())?;
        for index in def.indexes {
            connection.exec(index)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_constraints_invalid_for_alter_table() {
        assert_eq!(strip_create_only_constraints("TEXT PRIMARY KEY"), "TEXT");
        assert_eq!(strip_create_only_constraints("INTEGER PRIMARY KEY AUTOINCREMENT"), "INTEGER");
        assert_eq!(strip_create_only_constraints("TEXT UNIQUE NOT NULL"), "TEXT NOT NULL");
        assert_eq!(strip_create_only_constraints("INTEGER DEFAULT 0"), "INTEGER DEFAULT 0");
    }

    #[test]
    fn iso_timestamp_has_millisecond_precision() {
        let stamp = now_iso8601();
        assert_eq!(stamp.len(), 24, "tak terduga: {stamp}");
        assert!(stamp.ends_with('Z'));
        assert_eq!(&stamp[10..11], "T");
    }

    #[test]
    fn fresh_database_runs_all_migrations() {
        let connection = Connection::in_memory().expect("db");
        let outcome = run_migration(&connection).expect("migrasi");
        assert!(outcome.fresh);
        assert_eq!(outcome.to_version, SCHEMA_VERSION);
        assert_eq!(
            connection.get_meta("schemaVersion").unwrap().as_deref(),
            Some("2")
        );
        assert_eq!(
            connection.get_meta("backupSchemaVersion").unwrap().as_deref(),
            Some("2")
        );
    }

    #[test]
    fn second_run_is_idempotent() {
        let connection = Connection::in_memory().expect("db");
        run_migration(&connection).expect("run pertama");
        let outcome = run_migration(&connection).expect("run kedua");
        assert!(!outcome.fresh);
        assert_eq!(outcome.applied, 0);
    }

    #[test]
    fn sync_adds_missing_column_but_never_drops() {
        let connection = Connection::in_memory().expect("db");
        connection
            .exec("CREATE TABLE kv (scope TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL)")
            .unwrap();
        run_migration(&connection).expect("migrasi");
        let columns = existing_columns(&connection, "kv").unwrap();
        assert_eq!(columns.len(), 3, "kolom tak terduga: {columns:?}");
        assert!(columns.iter().any(|name| name == "scope"));
    }
}
