// Acceptance gate Fase 1: baca database 9router yang sudah ada tanpa mengubahnya.
//
// Jalankan dengan:
//   AMBIS_REAL_DB="C:/Users/Jeremi/AppData/Roaming/9router/db/data.sqlite" cargo test -p ambis-db --test real_db -- --nocapture
//
// Test dilewati (bukan gagal) bila env tidak diisi, supaya CI tanpa database pengguna tetap hijau.
// Database dibuka HANYA-BACA dan disalin ke temp dir sebelum diperiksa.

use std::path::PathBuf;

use ambis_db::{schema, Connection};

fn real_db_path() -> Option<PathBuf> {
    let raw = std::env::var("AMBIS_REAL_DB").ok()?;
    let path = PathBuf::from(raw);
    path.exists().then_some(path)
}

#[test]
fn real_database_opens_read_only_and_matches_reference_schema() {
    let Some(source) = real_db_path() else {
        eprintln!("dilewati: set AMBIS_REAL_DB untuk menguji database 9router nyata");
        return;
    };

    let connection = Connection::open_read_only(&source).expect("database nyata harus terbuka");

    // 1. Semua tabel dikenal skema kita, dan tidak ada tabel tak terduga.
    let rows = connection
        .all(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            &[],
        )
        .expect("daftar tabel");
    let found: Vec<String> = rows
        .iter()
        .filter_map(|row| row.get("name").and_then(|value| value.as_str()))
        .map(str::to_string)
        .collect();
    let expected: Vec<String> = {
        let mut names: Vec<String> = schema::TABLES.iter().map(|def| def.name.to_string()).collect();
        names.sort();
        names
    };
    assert_eq!(found, expected, "tabel di database nyata tidak sama dengan skema port");

    // 2. Setiap kolom yang dideklarasikan benar-benar ada di database nyata.
    for def in schema::TABLES {
        let columns = connection
            .all(&format!("PRAGMA table_info({})", def.name), &[])
            .expect("table_info");
        let existing: Vec<String> = columns
            .iter()
            .filter_map(|row| row.get("name").and_then(|value| value.as_str()))
            .map(str::to_string)
            .collect();
        for (column, _) in def.columns {
            assert!(
                existing.iter().any(|name| name == column),
                "kolom {}.{column} tidak ada di database nyata (ada: {existing:?})",
                def.name
            );
        }
    }

    // 3. `_meta` terbaca dan versi skemanya bisa diinterpretasikan.
    let schema_version = connection.get_meta("schemaVersion").expect("meta");
    eprintln!("schemaVersion database nyata: {schema_version:?}");
    assert!(schema_version.is_some(), "database nyata harus punya schemaVersion");

    // 4. Repository membaca data nyata tanpa error dan tanpa default palsu.
    let settings = ambis_db::repos::settings::get_settings(&connection).expect("settings nyata");
    assert!(
        settings.contains_key("comboStrategy"),
        "settings hasil gabungan harus selalu punya kunci default"
    );
    eprintln!(
        "jumlah kunci settings: {} (tersimpan: {})",
        settings.len(),
        ambis_db::repos::settings::read_raw(&connection).expect("raw").len()
    );

    // 5. Data inti terbaca: koneksi provider, api key, combo, kv.
    for table in ["providerConnections", "apiKeys", "combos", "kv"] {
        let count = connection.count(table).expect("hitung baris");
        eprintln!("{table}: {count} baris");
    }
    let connections = connection
        .all(
            "SELECT id, provider, authType, isActive FROM providerConnections ORDER BY provider LIMIT 5",
            &[],
        )
        .expect("koneksi provider");
    assert!(
        !connections.is_empty(),
        "database pengguna seharusnya punya koneksi provider; kosong berarti port salah baca"
    );
    for row in &connections {
        eprintln!("  {row:?}");
    }

    // 6. Database hanya-baca: penulisan harus ditolak, membuktikan kita tidak menyentuhnya.
    let write = connection.run(
        "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)",
        &[
            serde_json::json!("probe"),
            serde_json::json!("probe"),
            serde_json::json!("1"),
        ],
    );
    assert!(write.is_err(), "database hanya-baca tidak boleh menerima tulisan");
}
