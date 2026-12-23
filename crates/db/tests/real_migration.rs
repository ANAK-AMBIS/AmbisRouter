// Migrasi pada SALINAN database 9router nyata.
//
// Ini gerbang yang paling penting: pengguna yang beralih ke AmbisRouter harus bisa membuka
// database lamanya dan menjalankan seluruh pipeline migrasi tanpa kehilangan data. Database
// nyata disalin dulu ke direktori sementara, jadi file asli tidak pernah tersentuh.
//
//   AMBIS_REAL_DB="C:/.../9router/db/data.sqlite" cargo test -p ambis-db --test real_migration

use std::path::PathBuf;

use ambis_db::{Connection, Paths};
use serde_json::Value;

fn real_db_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var("AMBIS_REAL_DB").ok()?);
    path.exists().then_some(path)
}

fn table_counts(connection: &Connection) -> Vec<(&'static str, i64)> {
    ambis_db::schema::TABLES
        .iter()
        .map(|def| (def.name, connection.count(def.name).unwrap_or(-1)))
        .collect()
}

#[test]
fn copied_real_database_migrates_without_losing_rows() {
    let Some(source) = real_db_path() else {
        eprintln!("dilewati: set AMBIS_REAL_DB untuk menguji migrasi database nyata");
        return;
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let paths = Paths::at(temp.path());
    std::fs::create_dir_all(paths.db_dir()).expect("dir db");
    std::fs::copy(&source, paths.data_file()).expect("salin database nyata");

    // Baca jumlah baris sebelum migrasi dari salinan (tanpa membuka pipeline migrasi).
    let before = {
        let raw = Connection::open_read_only(&paths.data_file()).expect("baca salinan");
        table_counts(&raw)
    };

    // Apakah database sumber akan memicu backup pra-skema? Backup diambil hanya bila
    // `backupSchemaVersion` < `SCHEMA_VERSION` dan database tidak kosong.
    let real_db_needs_schema_backup = {
        let raw = Connection::open_read_only(&paths.data_file()).expect("baca salinan");
        let backup_version = raw
            .get_meta("backupSchemaVersion")
            .expect("meta")
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(0);
        backup_version < ambis_db::SCHEMA_VERSION
    };

    // Buka lewat jalur normal: PRAGMA + migrasi + auto-sync.
    let connection = Connection::open(paths.clone()).expect("migrasi salinan");

    let after = table_counts(&connection);

    for ((table, before_count), (_, after_count)) in before.iter().zip(after.iter()) {
        assert_eq!(
            before_count, after_count,
            "jumlah baris {table} berubah setelah migrasi ({before_count} → {after_count})"
        );
    }

    // Versi skema dinaikkan ke versi port yang didukung.
    assert_eq!(
        connection.get_meta("schemaVersion").unwrap().as_deref(),
        Some("2")
    );

    // Backup hanya diambil bila `backupSchemaVersion` di bawah versi skema port. Database
    // nyata bisa datang dengan `backupSchemaVersion = 2` walau `schemaVersion = 1` (kolomnya
    // sudah lengkap), jadi tidak ada perubahan skema yang perlu diamankan → tidak ada backup.
    let backups: Vec<String> = std::fs::read_dir(paths.backups_dir())
        .expect("direktori backup harus ada")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    let expected_backup = real_db_needs_schema_backup;
    assert_eq!(
        backups.iter().any(|name| name.starts_with("schema-")),
        expected_backup,
        "keberadaan backup pra-skema tidak sesuai isi _meta (backup: {backups:?})"
    );

    if expected_backup {
        // Backup tidak boleh menyertakan requestDetails (log besar, tidak kritis).
        let backup_name = backups
            .iter()
            .find(|name| name.starts_with("schema-"))
            .expect("nama backup");
        let backup_db =
            Connection::open_read_only(&paths.backups_dir().join(backup_name).join("data.sqlite"))
                .expect("buka backup");
        assert_eq!(
            backup_db.count("requestDetails").expect("hitung requestDetails"),
            0,
            "requestDetails tidak boleh ikut di-backup"
        );
        assert!(
            backup_db.count("providerConnections").expect("hitung koneksi") > 0,
            "backup harus berisi data nyata, bukan database kosong"
        );
    }

    // Settings asli tetap utuh setelah migrasi.
    let settings = ambis_db::repos::settings::get_settings(&connection).expect("settings");
    let stored = ambis_db::repos::settings::read_raw(&connection).expect("settings tersimpan");
    assert!(!stored.is_empty(), "settings tersimpan tidak boleh hilang");
    eprintln!(
        "settings: {} kunci gabungan dari {} tersimpan",
        settings.len(),
        stored.len()
    );

    // Isi sebuah koneksi provider tetap bisa dibaca setelah migrasi.
    let sample = connection
        .all(
            "SELECT id, provider, data FROM providerConnections ORDER BY id LIMIT 1",
            &[],
        )
        .expect("koneksi");
    let row = sample.first().expect("minimal satu koneksi");
    let data = row.get("data").and_then(Value::as_str).expect("kolom data");
    assert!(
        serde_json::from_str::<Value>(data).is_ok(),
        "kolom data harus JSON valid setelah migrasi"
    );

    // Mengulang migrasi tidak mengubah apa pun (idempoten).
    let second = Connection::open(paths.clone()).expect("migrasi ulang");
    assert_eq!(table_counts(&second), after, "migrasi ulang mengubah jumlah baris");
    let backups_after: usize = std::fs::read_dir(paths.backups_dir())
        .expect("direktori backup")
        .filter_map(|entry| entry.ok())
        .count();
    assert_eq!(
        backups_after, backups.len(),
        "migrasi ulang tidak boleh menambah backup"
    );
}
