// Repository koneksi terhadap DATA NYATA: pastikan bentuk baris asli 9router terbaca
// sebagai koneksi yang utuh, dan menulis balik tidak mengubah apa pun yang tak seharusnya.
//
//   AMBIS_REAL_DB="C:/.../9router/db/data.sqlite" cargo test -p ambis-db --test real_connections

use std::path::PathBuf;

use ambis_db::repos::connections;
use ambis_db::{Connection, Paths};
use serde_json::Value;

fn real_db_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var("AMBIS_REAL_DB").ok()?);
    path.exists().then_some(path)
}

#[test]
fn real_connections_read_and_roundtrip_without_loss() {
    let Some(source) = real_db_path() else {
        eprintln!("dilewati: set AMBIS_REAL_DB untuk menguji repo koneksi pada data nyata");
        return;
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let paths = Paths::at(temp.path());
    std::fs::create_dir_all(paths.db_dir()).expect("dir db");
    std::fs::copy(&source, paths.data_file()).expect("salin database");

    let mut connection = Connection::open(paths).expect("migrasi salinan");

    let all = connections::get_all(&connection, &connections::Filter::new()).expect("baca semua");
    assert!(
        !all.is_empty(),
        "database pengguna punya koneksi provider; kosong berarti port salah baca"
    );

    // Setiap koneksi harus punya kolom wajib yang terisi, bukan null.
    for record in &all {
        for field in ["id", "provider", "authType"] {
            let value = record.get(field).and_then(Value::as_str);
            assert!(
                value.map(|text| !text.is_empty()).unwrap_or(false),
                "koneksi tanpa {field} valid: {record:?}"
            );
        }
        assert!(
            matches!(record.get("isActive"), Some(Value::Bool(_))),
            "isActive harus dikonversi ke boolean, bukan {}",
            record.get("isActive").map(|v| v.to_string()).unwrap_or_default()
        );
    }

    // `createdAt`/`updatedAt` asli harus terbaca sebagai teks ISO.
    for record in &all {
        let created = record.get("createdAt").and_then(Value::as_str).unwrap_or_default();
        assert!(
            created.len() == 24 && created.ends_with('Z'),
            "createdAt tidak berbentuk ISO: {created}"
        );
    }

    // Field khas 9router di kolom `data` harus muncul di permukaan koneksi.
    let with_token = all
        .iter()
        .filter(|record| record.get("accessToken").is_some() || record.get("apiKey").is_some())
        .count();
    eprintln!(
        "koneksi: {}, dengan kredensial terbaca: {with_token}",
        all.len()
    );
    assert!(
        with_token > 0,
        "minimal satu koneksi nyata harus punya accessToken/apiKey terbaca"
    );

    // Filter per provider cocok dengan hitungan manual.
    let provider = all[0]
        .get("provider")
        .and_then(Value::as_str)
        .expect("provider")
        .to_string();
    let by_provider = connections::get_all(&connection, &connections::Filter::new().provider(provider.clone()))
        .expect("filter provider");
    let expected = all
        .iter()
        .filter(|record| record.get("provider").and_then(Value::as_str) == Some(provider.as_str()))
        .count();
    assert_eq!(by_provider.len(), expected, "filter provider {provider} tidak konsisten");

    // Baca → tulis balik tanpa perubahan harus mempertahankan seluruh field.
    let target = by_provider[0]
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    let before = connections::get_by_id(&connection, &target)
        .expect("get")
        .expect("ada");

    // Patch kosong: hanya `updatedAt` yang boleh berubah.
    let patch = serde_json::Map::new();
    let after = connections::update(&mut connection, &target, patch)
        .expect("update")
        .expect("masih ada");

    for (key, value) in &before {
        if key == "updatedAt" {
            continue;
        }
        assert_eq!(
            after.get(key),
            Some(value),
            "field {key} berubah setelah patch kosong"
        );
    }

    // Prioritas tetap unik dan berurutan 1..N per provider setelah normalisasi.
    for provider in all
        .iter()
        .filter_map(|record| record.get("provider").and_then(Value::as_str))
        .collect::<std::collections::BTreeSet<_>>()
    {
        let list = connections::get_all(&connection, &connections::Filter::new().provider(provider))
            .expect("urutan");
        let priorities: Vec<i64> = list
            .iter()
            .map(|record| record.get("priority").and_then(Value::as_i64).unwrap_or(-1))
            .collect();
        let mut sorted = priorities.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            priorities.len(),
            "prioritas ganda pada provider {provider}: {priorities:?}"
        );
    }
}
