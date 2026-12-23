// Backup pra-skema: jalur yang hanya aktif bila database lama tertinggal versi skema.
//
// Kasus nyata: pengguna naik dari rilis yang belum punya `backupSchemaVersion`, atau database
// dengan skema lebih tua. Di sinilah salinan pengaman dibuat — kalau jalur ini tidak pernah
// diuji, kerusakannya baru terasa saat migrasi pengguna gagal dan tidak ada backup.

use ambis_db::{Connection, Paths};
use serde_json::json;
use std::path::{Path, PathBuf};

// Helper temp dir di workspace target (proses cargo-test tak bisa tulis %TEMP% di sandbox).
struct TestDir(PathBuf);
impl TestDir {
    fn new(name: &str) -> Self {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-tmp");
        std::fs::create_dir_all(&base).expect("base");
        let dir = base.join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        TestDir(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn seed_database(paths: &Paths, backup_schema_version: Option<&str>) {
    std::fs::create_dir_all(paths.db_dir()).expect("dir db");
    let connection = Connection::open_file(&paths.data_file()).expect("buka file");
    connection
        .exec("CREATE TABLE IF NOT EXISTS _meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .expect("tabel _meta");
    connection.set_meta("schemaVersion", 1).expect("stamp versi");
    if let Some(version) = backup_schema_version {
        connection.set_meta("backupSchemaVersion", version).expect("stamp backup");
    }
}

#[test]
fn stale_backup_version_triggers_schema_backup() {
    let temp = TestDir::new("stale_backup");
    let paths = Paths::at(temp.path());
    seed_database(&paths, Some("1"));

    // Migrasi penuh dulu supaya tabel lengkap, lalu turunkan versi backup untuk meniru
    // database rilis lama yang belum menstempel versi skema terbaru.
    let first = Connection::open(paths.clone()).expect("migrasi awal");
    first
        .run(
            "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)",
            &[json!("scope"), json!("kunci"), json!("\"nilai\"")],
        )
        .expect("isi kv");
    first.set_meta("backupSchemaVersion", 1).expect("turunkan versi");
    drop(first);
    std::fs::remove_dir_all(paths.backups_dir()).expect("bersihkan backup");

    let connection = Connection::open(paths.clone()).expect("migrasi ulang");
    let backups: Vec<String> = std::fs::read_dir(paths.backups_dir())
        .expect("direktori backup")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(backups.len(), 1, "harus ada tepat satu backup (ada: {backups:?})");
    assert!(
        backups[0].starts_with("schema-1-to-2"),
        "nama backup tidak sesuai pola: {}",
        backups[0]
    );

    // Backup berisi data, tanpa requestDetails (tabelnya memang tidak ada di file backup).
    let backup_file = paths.backups_dir().join(&backups[0]).join("data.sqlite");
    let backup = Connection::open_read_only(&backup_file).expect("buka backup");
    assert_eq!(backup.count("kv").expect("hitung kv"), 1);
    assert!(
        backup.count("requestDetails").is_err(),
        "tabel requestDetails seharusnya tidak disalin ke backup"
    );

    // Versi tercatat sehingga backup tidak diulang.
    assert_eq!(
        connection.get_meta("backupSchemaVersion").unwrap().as_deref(),
        Some("2")
    );
    drop(connection);

    Connection::open(paths.clone()).expect("pembukaan ketiga");
    let after: usize = std::fs::read_dir(paths.backups_dir())
        .expect("direktori backup")
        .filter_map(|entry| entry.ok())
        .count();
    assert_eq!(after, 1, "backup tidak boleh dibuat berulang");
}

#[test]
fn missing_backup_version_on_populated_database_triggers_backup() {
    let temp = TestDir::new("missing_backup");
    let paths = Paths::at(temp.path());

    // Tiru database rilis lama: skema sudah ada, tidak ada `backupSchemaVersion`.
    std::fs::create_dir_all(paths.db_dir()).expect("dir db");
    let bootstrap = Connection::open_file(&paths.data_file()).expect("buka file");
    bootstrap
        .exec("CREATE TABLE IF NOT EXISTS _meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .expect("_meta");
    bootstrap.set_meta("schemaVersion", 1).expect("versi");
    bootstrap
        .exec("CREATE TABLE IF NOT EXISTS kv (scope TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (scope, key))")
        .expect("kv");
    bootstrap
        .run(
            "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)",
            &[json!("s"), json!("k"), json!("\"v\"")],
        )
        .expect("isi kv");
    drop(bootstrap);

    Connection::open(paths.clone()).expect("migrasi");
    let backups: Vec<String> = std::fs::read_dir(paths.backups_dir())
        .expect("direktori backup")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "database berisi tanpa backupSchemaVersion harus di-backup (ada: {backups:?})"
    );
    assert!(backups[0].starts_with("schema-0-to-2"), "nama: {}", backups[0]);
}

#[test]
fn fresh_database_gets_no_backup() {
    let temp = TestDir::new("fresh");
    let paths = Paths::at(temp.path());

    Connection::open(paths.clone()).expect("migrasi");
    let backups = std::fs::read_dir(paths.backups_dir())
        .expect("direktori backup")
        .filter_map(|entry| entry.ok())
        .count();
    assert_eq!(backups, 0, "database baru tidak perlu backup");
}
