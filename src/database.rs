//! Penyimpanan AmbisRouter: satu file SQLite berisi config dan riwayat pemakaian.
//!
//! Tabelnya sama dengan 9router, tetapi filenya sendiri (`ambis-router.sqlite`). Riwayat
//! pemakaian dibaca lewat `usage.rs`; pemindahan dari file JSON versi lama ada di `legacy.rs`.

use crate::live_models::{List, Lists};
use crate::contracts::{
    ApiKey, BridgeError, Combo, ConfigStore, Connection, KeyLimit, ProviderNode, Settings,
    Snapshot, WritableConfigStore,
};
use ambis_db::{backup, Connection as Db, Paths};
use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter, Connection as Sqlite, Transaction};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub struct Database {
    writer: Mutex<Db>,
    /// Statistik dari riwayat panjang tidak boleh menahan pencatatan: WAL mengizinkan membaca
    /// sambil menulis, asalkan koneksinya berbeda. `None` untuk database di memori.
    reader: Option<Mutex<Db>>,
}

fn lock(db: &Mutex<Db>) -> MutexGuard<'_, Db> {
    db.lock().unwrap_or_else(|e| e.into_inner())
}

impl Database {
    pub fn file(dir: &Path) -> PathBuf {
        Paths::own(dir).data_file()
    }

    /// Buka database di folder data. Data dari file JSON versi lama dipindahkan sekali.
    pub fn open(dir: &Path) -> Result<Self, BridgeError> {
        let mut writer = Db::open(Paths::own(dir))?;
        crate::legacy::migrate_json(&mut writer, dir)?;
        let reader = Db::open_read_only(&writer.paths().data_file())?;
        Ok(Self { writer: Mutex::new(writer), reader: Some(Mutex::new(reader)) })
    }

    /// Database kosong yang hilang saat dibuang; untuk test.
    pub fn in_memory() -> Self {
        let db = Db::in_memory().expect("SQLite di memori");
        ambis_db::migrate::run_migration_once(&db).expect("skema");
        Self { writer: Mutex::new(db), reader: None }
    }

    pub(crate) fn read<T>(
        &self,
        body: impl FnOnce(&Sqlite) -> ambis_db::Result<T>,
    ) -> Result<T, BridgeError> {
        Ok(body(lock(self.reader.as_ref().unwrap_or(&self.writer)).raw())?)
    }

    pub(crate) fn write<T>(
        &self,
        body: impl FnOnce(&Transaction<'_>) -> ambis_db::Result<T>,
    ) -> Result<T, BridgeError> {
        Ok(lock(&self.writer).transaction(body)?)
    }

    pub fn request_details(&self, filter: &Value) -> Result<Value, BridgeError> {
        let db = lock(self.reader.as_ref().unwrap_or(&self.writer));
        Ok(ambis_db::repos::usage::get_request_details(&db, filter)?)
    }

    pub(crate) fn model_lists(&self) -> Result<Lists, BridgeError> {
        self.read(|db| {
            let sql = "SELECT key, value FROM kv WHERE scope = 'modelLists'";
            let lists = rows(db, sql, |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            lists.into_iter().map(|(provider, list)| Ok((provider, parse(&list)?))).collect()
        })
    }

    pub(crate) fn save_model_list(&self, provider: &str, list: &List) -> Result<(), BridgeError> {
        self.write(|tx| {
            let sql = "INSERT OR REPLACE INTO kv (scope, key, value) VALUES ('modelLists', ?1, ?2)";
            tx.execute(sql, [provider, &json_text(list)?])?;
            Ok(())
        })
    }

    pub(crate) fn forget_model_list(&self, provider: &str) -> Result<(), BridgeError> {
        self.write(|tx| {
            tx.execute("DELETE FROM kv WHERE scope = 'modelLists' AND key = ?1", [provider])?;
            Ok(())
        })
    }

    /// Salinan pengaman sebelum perubahan besar. Hanya tiga yang terbaru yang disimpan.
    pub fn backup(&self, label: &str) -> Result<Option<PathBuf>, BridgeError> {
        if self.reader.is_none() {
            return Ok(None);
        }
        let db = lock(&self.writer);
        let dir = backup::make_backup_dir(db.paths(), label, env!("CARGO_PKG_VERSION"))?;
        let file = backup::backup_db_lite(&db, &dir)?;
        backup::prune_old_backups(db.paths());
        Ok(Some(file))
    }
}

impl ConfigStore for Database {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        // Dari penulis, supaya perubahan yang baru disimpan pasti terlihat.
        Ok(read_config(lock(&self.writer).raw())?)
    }
}

impl WritableConfigStore for Database {
    fn save(&self, snap: &Snapshot) -> Result<(), BridgeError> {
        self.write(|tx| write_config(tx, snap))
    }
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> ambis_db::Result<T> {
    Ok(serde_json::from_str(text)?)
}

fn read_config(db: &Sqlite) -> ambis_db::Result<Snapshot> {
    let mut snap = Snapshot::default();

    for row in rows(db, "SELECT data FROM settings", |r| r.get::<_, String>(0))? {
        snap.settings = parse::<Settings>(&row)?;
    }

    let sql = "SELECT id, provider, authType, name, email, priority, isActive, data
               FROM providerConnections ORDER BY rowid";
    let connections = rows(db, sql, |r| {
        let connection = Connection {
            id: r.get(0)?,
            provider: r.get(1)?,
            auth_type: r.get(2)?,
            name: r.get(3)?,
            email: r.get(4)?,
            priority: r.get::<_, Option<i32>>(5)?.unwrap_or(0),
            is_active: r.get(6)?,
            data: Value::Null,
        };
        Ok((connection, r.get::<_, String>(7)?))
    })?;
    for (mut connection, data) in connections {
        connection.data = parse(&data)?;
        snap.connections.push(connection);
    }

    for data in rows(db, "SELECT data FROM providerNodes ORDER BY rowid", |r| r.get::<_, String>(0))? {
        snap.nodes.push(parse::<ProviderNode>(&data)?);
    }
    for data in rows(db, "SELECT data FROM proxyPools ORDER BY rowid", |r| r.get::<_, String>(0))? {
        snap.proxy_pools.push(parse(&data)?);
    }

    let sql = "SELECT id, key, name, machineId, isActive, accessRestricted, accessAllow,
                 note, limitType, limitValue, limitReset, expiresAt
               FROM apiKeys ORDER BY rowid";
    let keys = rows(db, sql, |r| {
        let key = ApiKey {
            id: r.get(0)?,
            key: r.get(1)?,
            name: r.get(2)?,
            machine_id: r.get(3)?,
            is_active: r.get(4)?,
            access_restricted: r.get(5)?,
            access_allow: Vec::new(),
            note: r.get(7)?,
            limit: KeyLimit::from_columns(
                r.get::<_, Option<String>>(8)?.as_deref(),
                r.get(9)?,
                r.get::<_, Option<String>>(10)?.as_deref(),
            ),
            expires_at: r.get(11)?,
        };
        Ok((key, r.get::<_, String>(6)?))
    })?;
    for (mut key, allow) in keys {
        key.access_allow = parse(&allow)?;
        snap.api_keys.push(key);
    }

    let combos = rows(db, "SELECT id, name, kind, models FROM combos ORDER BY rowid", |r| {
        let combo = Combo { id: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, models: Vec::new() };
        Ok((combo, r.get::<_, String>(3)?))
    })?;
    for (mut combo, models) in combos {
        combo.models = parse(&models)?;
        snap.combos.push(combo);
    }

    let mut pricing = Map::new();
    let entries = rows(db, "SELECT scope, key, value FROM kv WHERE scope <> 'modelLists' ORDER BY rowid", |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })?;
    for (scope, key, value) in entries {
        match scope.as_str() {
            "modelAliases" => drop(snap.aliases.insert(key, parse(&value)?)),
            "mitmAlias" => drop(snap.mitm_alias.insert(key, parse(&value)?)),
            "disabledModels" => drop(snap.disabled_models.insert(key, parse(&value)?)),
            "customModels" => snap.custom_models.push(parse(&value)?),
            "pricing" => drop(pricing.insert(key, parse(&value)?)),
            _ => {}
        }
    }
    if !pricing.is_empty() {
        snap.pricing = Value::Object(pricing);
    }
    Ok(snap)
}

/// Simpan seluruh config dalam satu transaksi. Hanya tabel yang isinya berubah yang ditulis.
pub(crate) fn write_config(tx: &Transaction<'_>, snap: &Snapshot) -> ambis_db::Result<()> {
    tx.execute(
        "INSERT INTO settings(id, data) VALUES(1, ?1)
         ON CONFLICT(id) DO UPDATE SET data = excluded.data WHERE data <> excluded.data",
        [json_text(&snap.settings.to_value())?],
    )?;

    let rows = snap.connections.iter().map(|c| {
        Ok(vec![
            c.id.clone().into(),
            c.provider.clone().into(),
            c.auth_type.clone().into(),
            c.name.clone().into(),
            c.email.clone().into(),
            c.priority.into(),
            c.is_active.into(),
            json_text(&c.data)?.into(),
        ])
    });
    let columns = ["id", "provider", "authType", "name", "email", "priority", "isActive", "data"];
    sync_table(tx, "providerConnections", &columns, true, rows)?;

    let rows = snap.nodes.iter().map(|n| {
        Ok(vec![n.id.clone().into(), n.node_type.clone().into(), n.name.clone().into(), json_text(n)?.into()])
    });
    sync_table(tx, "providerNodes", &["id", "type", "name", "data"], true, rows)?;

    let rows = snap.proxy_pools.iter().map(|p| {
        Ok(vec![
            p["id"].as_str().map(str::to_owned).into(),
            (p["isActive"].as_bool() != Some(false)).into(),
            p["testStatus"].as_str().map(str::to_owned).into(),
            json_text(p)?.into(),
        ])
    });
    sync_table(tx, "proxyPools", &["id", "isActive", "testStatus", "data"], true, rows)?;

    let rows = snap.api_keys.iter().map(|k| {
        Ok(vec![
            k.id.clone().into(),
            k.key.clone().into(),
            k.name.clone().into(),
            k.machine_id.clone().into(),
            k.is_active.into(),
            k.access_restricted.into(),
            json_text(&k.access_allow)?.into(),
            k.note.clone().into(),
            k.limit.map(|l| l.kind.as_str().to_owned()).into(),
            k.limit.map(|l| l.value).into(),
            k.limit.map(|l| l.reset.as_str().to_owned()).into(),
            k.expires_at.clone().into(),
        ])
    });
    let columns = [
        "id", "key", "name", "machineId", "isActive", "accessRestricted", "accessAllow", "note",
        "limitType", "limitValue", "limitReset", "expiresAt",
    ];
    sync_table(tx, "apiKeys", &columns, false, rows)?;

    let rows = snap.combos.iter().map(|c| {
        Ok(vec![c.id.clone().into(), c.name.clone().into(), c.kind.clone().into(), json_text(&c.models)?.into()])
    });
    sync_table(tx, "combos", &["id", "name", "kind", "models"], true, rows)?;

    sync_scope(tx, "modelAliases", sorted(&snap.aliases)?)?;
    sync_scope(tx, "mitmAlias", sorted(&snap.mitm_alias)?)?;
    sync_scope(tx, "disabledModels", sorted(&snap.disabled_models)?)?;
    let pricing = snap.pricing.as_object().cloned().unwrap_or_default();
    sync_scope(tx, "pricing", sorted(&pricing.into_iter().collect())?)?;
    sync_scope(tx, "customModels", custom_models(&snap.custom_models)?)
}

/// Kuncinya sama dengan 9router (`provider|id|type`); urutan di daftar tetap.
fn custom_models(models: &[Value]) -> ambis_db::Result<Vec<(String, String)>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (index, model) in models.iter().enumerate() {
        let part = |key: &str| model[key].as_str().unwrap_or("").to_owned();
        let mut key = format!("{}|{}|{}", part("providerAlias"), part("id"), part("type"));
        if !seen.insert(key.clone()) {
            key = format!("{key}#{index}");
        }
        out.push((key, json_text(model)?));
    }
    Ok(out)
}

fn sorted<T: Serialize>(map: &HashMap<String, T>) -> ambis_db::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for (key, value) in map {
        out.push((key.clone(), json_text(value)?));
    }
    out.sort();
    Ok(out)
}

fn json_text(value: &impl Serialize) -> ambis_db::Result<String> {
    Ok(serde_json::to_string(value)?)
}

pub(crate) fn rows<T>(
    db: &Sqlite,
    sql: &str,
    read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> ambis_db::Result<Vec<T>> {
    Ok(db.prepare(sql)?.query_map([], read)?.collect::<Result<_, _>>()?)
}

/// Samakan isi tabel dengan `wanted`, termasuk urutannya. Kolom pertama adalah id; `createdAt`
/// baris yang sudah ada dipertahankan, dan `updatedAt` hanya berubah kalau isinya berubah.
fn sync_table(
    tx: &Transaction<'_>,
    table: &str,
    columns: &[&str],
    has_updated: bool,
    wanted: impl Iterator<Item = ambis_db::Result<Vec<Sql>>>,
) -> ambis_db::Result<()> {
    let wanted: Vec<Vec<Sql>> = wanted.collect::<Result<_, _>>()?;
    let mut all = columns.to_vec();
    all.push("createdAt");
    if has_updated {
        all.push("updatedAt");
    }
    // ponytail: `table` dan `columns` konstanta di file ini, bukan input pengguna.
    let list = all.join(", ");
    let old: Vec<Vec<Sql>> = rows(tx, &format!("SELECT {list} FROM {table} ORDER BY rowid"), |r| {
        (0..all.len()).map(|i| r.get(i)).collect()
    })?;
    let width = columns.len();
    if old.len() == wanted.len() && old.iter().zip(&wanted).all(|(a, b)| a[..width] == b[..]) {
        return Ok(());
    }

    let now = Sql::from(ambis_db::backup::now_iso8601());
    let marks = (1..=all.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    tx.execute(&format!("DELETE FROM {table}"), [])?;
    let mut insert = tx.prepare(&format!("INSERT INTO {table}({list}) VALUES({marks})"))?;
    for mut row in wanted {
        let before = old.iter().find(|old| old[0] == row[0]);
        let same = before.is_some_and(|old| old[..width] == row[..]);
        row.push(before.map_or_else(|| now.clone(), |old| old[width].clone()));
        if has_updated {
            row.push(before.filter(|_| same).map_or_else(|| now.clone(), |old| old[width + 1].clone()));
        }
        insert.execute(params_from_iter(row))?;
    }
    Ok(())
}

fn sync_scope(tx: &Transaction<'_>, scope: &str, wanted: Vec<(String, String)>) -> ambis_db::Result<()> {
    let old: Vec<(String, String)> = tx
        .prepare("SELECT key, value FROM kv WHERE scope = ?1 ORDER BY rowid")?
        .query_map([scope], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if old == wanted {
        return Ok(());
    }
    tx.execute("DELETE FROM kv WHERE scope = ?1", [scope])?;
    let mut insert = tx.prepare("INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)")?;
    for (key, value) in wanted {
        insert.execute(params![scope, key, value])?;
    }
    Ok(())
}

/// Aturan unik di tabel tidak ada di file JSON lama: id, nama combo, dan API key bisa ganda.
/// Yang pertama menang (itu juga yang dipakai router selama ini); sisanya diberi nama baru.
pub(crate) fn make_unique(snap: &mut Snapshot) {
    fn rename(seen: &mut HashSet<String>, name: &mut String, what: &str) {
        let base = name.clone();
        let mut n = 2;
        while !seen.insert(name.clone()) {
            *name = format!("{base}-{n}");
            n += 1;
        }
        if *name != base {
            tracing::warn!("{what} ganda di config lama: yang kedua dinamai {name}");
        }
    }
    let mut seen = HashSet::new();
    snap.connections.iter_mut().for_each(|c| rename(&mut seen, &mut c.id, "id koneksi"));
    seen.clear();
    snap.nodes.iter_mut().for_each(|n| rename(&mut seen, &mut n.id, "id node"));
    seen.clear();
    snap.combos.iter_mut().for_each(|c| rename(&mut seen, &mut c.id, "id combo"));
    seen.clear();
    snap.combos.iter_mut().for_each(|c| rename(&mut seen, &mut c.name, "nama combo"));
    seen.clear();
    snap.api_keys.retain(|k| seen.insert(k.key.clone()));
    seen.clear();
    snap.api_keys.iter_mut().for_each(|k| rename(&mut seen, &mut k.id, "id API key"));
    seen.clear();
    for pool in &mut snap.proxy_pools {
        let mut id = pool["id"].as_str().unwrap_or("pool").to_owned();
        rename(&mut seen, &mut id, "id proxy pool");
        if pool.is_object() {
            pool["id"] = json!(id);
        }
    }
}
