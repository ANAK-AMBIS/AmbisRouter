//! Pemindahan sekali dari penyimpanan lama (`ambis-config.json` dan `usage.jsonl`) ke SQLite.

use crate::contracts::{BridgeError, Snapshot, UsageEvent};
use crate::{database, usage};
use ambis_db::Connection as Db;
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::Path;

const CONFIG: &str = "ambis-config.json";
const USAGE: &str = "usage.jsonl";
const DONE: &str = "jsonMigratedAt";

/// Semua atau tidak sama sekali: kalau gagal, database tetap kosong dan file lama tidak disentuh.
/// Setelah berhasil, file lama dipindah ke folder backup supaya tidak ada dua sumber data.
pub(crate) fn migrate_json(db: &mut Db, dir: &Path) -> Result<(), BridgeError> {
    if db.get_meta(DONE)?.is_some() {
        if dir.join(CONFIG).is_file() {
            tracing::warn!("{CONFIG} diabaikan: data sudah ada di SQLite");
        }
        return Ok(());
    }

    let mut old: Option<Value> = match fs::read_to_string(dir.join(CONFIG)) {
        Ok(text) => Some(serde_json::from_str(text.trim_start_matches('\u{feff}'))?),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut take = |names: [&str; 2]| -> Vec<Value> {
        let map = old.as_mut().and_then(Value::as_object_mut);
        let found = map.and_then(|m| names.iter().find_map(|name| m.remove(*name)));
        found.and_then(|v| v.as_array().cloned()).unwrap_or_default()
    };
    let mut history = take(["usage_history", "usageHistory"]);
    let details = take(["request_details", "requestDetails"]);
    history.extend(read_events(&dir.join(USAGE))?.iter().map(usage::event_row));
    let snap = match old {
        Some(value) => {
            let mut snap: Snapshot = serde_json::from_value(value)?;
            database::make_unique(&mut snap);
            Some(snap)
        }
        None => None,
    };

    let migrated = db.transaction(|tx| {
        // `reset-password` bisa jalan bersamaan dengan server; hanya satu yang memindahkan.
        let marked = tx.execute(
            "INSERT INTO _meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO NOTHING",
            [DONE, &ambis_db::backup::now_iso8601()],
        )?;
        if marked == 0 {
            return Ok(false);
        }
        if let Some(snap) = &snap {
            database::write_config(tx, snap)?;
        }
        usage::insert_rows(tx, &history)?;
        usage::insert_details(tx, &details)?;
        Ok(true)
    })?;
    if !migrated {
        return Ok(());
    }

    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let backups = db.paths().backups_dir();
    let mut moved = false;
    for (file, stem, ext) in [(CONFIG, "ambis-config", "json"), (USAGE, "usage", "jsonl")] {
        let from = dir.join(file);
        if !from.is_file() {
            continue;
        }
        match fs::rename(&from, backups.join(format!("{stem}-{stamp}.{ext}"))) {
            Ok(()) => moved = true,
            Err(error) => tracing::warn!(%error, "{file} sudah disalin ke SQLite tetapi gagal dipindah ke backup"),
        }
    }
    if moved {
        tracing::info!(
            "data lama dipindah ke SQLite ({} catatan pemakaian); file aslinya ada di {}",
            history.len(),
            backups.display()
        );
    }
    Ok(())
}

fn read_events(path: &Path) -> Result<Vec<UsageEvent>, BridgeError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut events = Vec::new();
    for line in BufReader::new(file).split(b'\n') {
        let line = line?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim().trim_start_matches('\u{feff}');
        // Satu baris rusak (mati listrik, versi lama) tidak boleh menghilangkan seluruh riwayat.
        match serde_json::from_str(text) {
            Ok(event) => events.push(event),
            Err(_) if text.is_empty() => {}
            Err(error) => tracing::warn!(%error, "baris catatan pemakaian lama dilewati"),
        }
    }
    Ok(events)
}
