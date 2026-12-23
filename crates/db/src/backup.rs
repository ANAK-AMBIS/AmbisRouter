//! Backup pengaman sebelum perubahan skema, salinan `src/lib/db/backup.js`.
//!
//! Backup sengaja **tidak** menyertakan `requestDetails` (log observability yang besar dan
//! tidak kritis) supaya database ratusan MB tetap ter-backup dalam hitungan MB.

use std::path::{Path, PathBuf};

use rusqlite::Connection as Sqlite;

use crate::connection::Connection;
use crate::error::Result;

/// Jumlah direktori backup yang disimpan; sisanya dipangkas.
const KEEP_BACKUPS: usize = 3;

const BACKUP_EXCLUDE_TABLES: &[&str] = &["requestDetails"];

/// Buat direktori backup baru dengan nama `<label>-<versi>-<timestamp>`.
pub fn make_backup_dir(paths: &crate::paths::Paths, label: &str, app_version: &str) -> Result<PathBuf> {
    paths.ensure_dirs()?;
    let dir = paths
        .backups_dir()
        .join(format!("{label}-{app_version}-{}", timestamp_slug()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Salin satu file ke direktori backup; `Ok(None)` bila sumbernya tidak ada.
pub fn backup_file(source: &Path, dest_dir: &Path) -> Result<Option<PathBuf>> {
    if !source.exists() {
        return Ok(None);
    }
    let name = source
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("backup"));
    let dest = dest_dir.join(name);
    std::fs::copy(source, &dest)?;
    Ok(Some(dest))
}

/// Backup ringan lewat `ATTACH`: buat file SQLite baru lalu salin semua tabel kecuali
/// tabel yang dikecualikan.
pub fn backup_db_lite(connection: &Connection, dest_dir: &Path) -> Result<PathBuf> {
    let dest = dest_dir.join("data.sqlite");
    let _ = std::fs::remove_file(&dest);
    std::fs::create_dir_all(dest_dir)?;

    let escaped = dest.to_string_lossy().replace('\'', "''");
    let inner = connection.raw();
    inner.execute_batch(&format!("ATTACH DATABASE '{escaped}' AS bak"))?;

    let result = copy_tables(inner);
    let _ = inner.execute_batch("DETACH DATABASE bak");
    result?;
    Ok(dest)
}

fn copy_tables(inner: &Sqlite) -> Result<()> {
    let tables = inner
        .prepare("SELECT name, sql FROM main.sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    inner.execute_batch("BEGIN IMMEDIATE")?;
    let copied = (|| -> Result<()> {
        for (name, create_sql) in tables {
            if BACKUP_EXCLUDE_TABLES.contains(&name.as_str()) {
                continue;
            }
            let Some(create_sql) = create_sql else { continue };
            let create_sql = replace_create_table(&create_sql);
            inner.execute_batch(&create_sql)?;
            inner.execute_batch(&format!("INSERT INTO bak.{name} SELECT * FROM main.{name}"))?;
        }
        Ok(())
    })();
    match copied {
        Ok(()) => inner.execute_batch("COMMIT")?,
        Err(error) => {
            let _ = inner.execute_batch("ROLLBACK");
            return Err(error);
        }
    }
    Ok(())
}

/// `CREATE TABLE x` → `CREATE TABLE bak.x` (hanya kemunculan pertama, seperti referensi).
fn replace_create_table(sql: &str) -> String {
    let lower = sql.to_ascii_lowercase();
    match lower.find("create table ") {
        Some(at) => {
            let insert_at = at + "create table ".len();
            let mut out = String::with_capacity(sql.len() + 4);
            out.push_str(&sql[..insert_at]);
            out.push_str("bak.");
            out.push_str(&sql[insert_at..]);
            out
        }
        None => sql.to_string(),
    }
}

/// Simpan hanya `KEEP_BACKUPS` direktori backup terbaru.
pub fn prune_old_backups(paths: &crate::paths::Paths) {
    let backups_dir = paths.backups_dir();
    let Ok(entries) = std::fs::read_dir(&backups_dir) else {
        return;
    };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .filter_map(|entry| {
            let modified = entry.metadata().and_then(|meta| meta.modified()).ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    dirs.sort_by(|left, right| right.0.cmp(&left.0));

    for (_, path) in dirs.into_iter().skip(KEEP_BACKUPS) {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// `YYYYMMDD-HHMMSS` seperti `timestampSlug()` referensi.
fn timestamp_slug() -> String {
    let (year, month, day, hour, minute, second) = unix_to_parts(now_seconds());
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// `YYYY-MM-DDTHH:MM:SS.sssZ` seperti `new Date().toISOString()`.
pub fn now_iso8601() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (year, month, day, hour, minute, second) = unix_to_parts(now.as_secs());
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        now.subsec_millis()
    )
}

/// Konversi detik epoch → komponen kalender UTC tanpa dependensi tambahan.
pub fn unix_to_parts(seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days_since_epoch = (seconds / 86_400) as i64;
    let seconds_of_day = (seconds % 86_400) as u32;
    let (year, month, day) = civil_from_days(days_since_epoch);
    (
        year,
        month,
        day,
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60,
    )
}

/// Algoritma Howard Hinnant: hari sejak 1970-01-01 → (tahun, bulan, hari).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_position = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_position + 2) / 5 + 1) as u32;
    let month = if month_position < 10 {
        month_position + 3
    } else {
        month_position - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_conversion_is_correct() {
        assert_eq!(unix_to_parts(0), (1970, 1, 1, 0, 0, 0));
        // 2026-12-02T07:00:00Z
        assert_eq!(unix_to_parts(1_796_194_800), (2026, 12, 2, 7, 0, 0));
    }

    #[test]
    fn create_table_replacement_only_touches_first_match() {
        assert_eq!(
            replace_create_table("CREATE TABLE kv (a TEXT)"),
            "CREATE TABLE bak.kv (a TEXT)"
        );
        assert_eq!(
            replace_create_table("CREATE TABLE IF NOT EXISTS kv (a TEXT)"),
            "CREATE TABLE bak.IF NOT EXISTS kv (a TEXT)"
        );
    }

    #[test]
    fn timestamp_slug_has_expected_shape() {
        let slug = timestamp_slug();
        assert_eq!(slug.len(), 15, "slug tak terduga: {slug}");
        assert_eq!(&slug[8..9], "-");
    }
}
