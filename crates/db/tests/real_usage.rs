// Repository usage terhadap DATA NYATA: pastikan rollup harian 9router asli terbaca dan
// statistik/grafik tidak gagal menghitung dari 3113 baris riwayat pengguna.
//
//   AMBIS_REAL_DB="C:/.../9router/db/data.sqlite" cargo test -p ambis-db --test real_usage

use std::path::PathBuf;

use ambis_db::repos::{connections, usage};
use ambis_db::{Connection, Paths};
use serde_json::{json, Value};

fn real_db_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var("AMBIS_REAL_DB").ok()?);
    path.exists().then_some(path)
}

#[test]
fn real_usage_stats_and_chart_compute_from_real_history() {
    let Some(source) = real_db_path() else {
        eprintln!("dilewati: set AMBIS_REAL_DB untuk menguji repo usage pada data nyata");
        return;
    };

    // Salinan (bukan asli) supaya fungsi tulis boleh dijalankan tanpa menyentuh data pengguna.
    let temp = tempfile::tempdir().expect("tempdir");
    let paths = Paths::at(temp.path());
    std::fs::create_dir_all(paths.db_dir()).expect("dir db");
    std::fs::copy(&source, paths.data_file()).expect("salin database");
    let mut connection = Connection::open(paths).expect("migrasi salinan");

    let history_rows = connection.count("usageHistory").expect("hitung riwayat");
    let day_rows = connection.count("usageDaily").expect("hitung harian");
    assert!(history_rows > 0, "database pengguna punya riwayat");
    eprintln!("riwayat: {history_rows} baris, harian: {day_rows} baris");

    // Riwayat terbaca dengan mask API key.
    let history = usage::get_usage_history(&connection, None, None, None, None).expect("riwayat");
    assert_eq!(history.len() as i64, history_rows);
    for row in history.iter().take(5) {
        assert!(row.get("timestamp").and_then(Value::as_str).is_some(), "timestamp hilang");
        if let Some(masked) = row.get("apiKeyMasked").and_then(Value::as_str) {
            assert!(masked.contains("***"), "mask salah bentuk: {masked}");
        }
    }

    // Peta nama koneksi untuk label akun.
    let all_connections = connections::get_all(&connection, &connections::Filter::new()).expect("koneksi");
    let mut connection_map = serde_json::Map::new();
    for record in &all_connections {
        if let Some(id) = record.get("id").and_then(Value::as_str) {
            let name = record
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| record.get("email").and_then(Value::as_str))
                .unwrap_or(id);
            connection_map.insert(id.to_string(), json!(name));
        }
    }
    let connection_map = Value::Object(connection_map);

    // Statistik semua periode tidak panik dan konsisten antar varian.
    for period in ["all", "24h", "today", "7d", "30d", "60d"] {
        let stats = usage::get_usage_stats(&connection, period, &connection_map, &json!({}), &[])
            .unwrap_or_else(|error| panic!("statistik {period} gagal: {error}"));
        assert!(stats.get("totalRequests").is_some(), "{period}: totalRequests hilang");
        assert!(stats.get("recentRequests").and_then(Value::as_array).is_some());
        assert_eq!(
            stats.get("last10Minutes").and_then(Value::as_array).map(Vec::len),
            Some(10),
            "{period}: last10Minutes bukan 10 bucket"
        );
    }

    let all_stats = usage::get_usage_stats(&connection, "all", &connection_map, &json!({}), &[]).expect("statistik all");
    eprintln!(
        "statistik all: {} permintaan, biaya {}",
        all_stats["totalRequests"], all_stats["totalCost"]
    );
    assert!(
        all_stats["totalRequests"].as_f64().unwrap_or(0.0) > 0.0,
        "3113 baris riwayat harus menghasilkan totalRequests > 0"
    );

    // Grafik semua periode menghasilkan bucket.
    for period in ["today", "24h", "7d", "30d", "60d", "all"] {
        let chart = usage::get_chart_data(&connection, period)
            .unwrap_or_else(|error| panic!("grafik {period} gagal: {error}"));
        assert!(!chart.is_empty(), "{period}: grafik kosong");
        for bucket in chart.iter().take(3) {
            assert!(bucket.get("label").and_then(Value::as_str).is_some(), "{period}: label hilang");
        }
    }

    // Log terbaru berformat `ts | model | PROVIDER | akun | terkirim | diterima | status`.
    let logs = usage::get_recent_logs(&connection, &connection_map, 10).expect("log");
    for line in logs.iter().take(3) {
        assert_eq!(line.matches(" | ").count(), 6, "baris log salah bentuk: {line}");
    }

    // Detail permintaan nyata terbaca per ID dan terpaginasi.
    let total_details = connection.count("requestDetails").expect("hitung detail");
    eprintln!("detail permintaan: {total_details}");
    if total_details > 0 {
        let page = usage::get_request_details(&connection, &json!({ "pageSize": 10 }))
            .expect("halaman detail");
        assert_eq!(page["pagination"]["totalItems"], json!(total_details));
        let details = page["details"].as_array().expect("details");
        assert!(!details.is_empty());
        let id = details[0]
            .get("id")
            .and_then(Value::as_str)
            .expect("id detail")
            .to_string();
        let single = usage::get_request_detail_by_id(&connection, &id)
            .expect("baca satu")
            .unwrap_or_else(|| panic!("detail {id} hilang"));
        assert_eq!(single.get("id"), Some(&json!(id)));
    }

    // Tulis entri baru pada salinan: penghitung lifetime naik dan rollup hari ini bertambah.
    let lifetime_before: i64 = connection
        .get_meta("totalRequestsLifetime")
        .expect("meta")
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    let mut entry = json!({
        "provider": "gate-test",
        "model": "model-uji",
        "connectionId": Value::Null,
        "apiKey": Value::Null,
        "endpoint": "uji",
        "tokens": { "prompt_tokens": 11, "completion_tokens": 7 },
        "cost": 0,
        "status": "ok"
    });
    let inserted = usage::save_request_usage(&mut connection, &mut entry).expect("simpan");
    assert!(inserted, "entri baru harus tersimpan");
    let lifetime_after: i64 = connection
        .get_meta("totalRequestsLifetime")
        .expect("meta")
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    assert_eq!(lifetime_after, lifetime_before + 1);
    assert_eq!(entry["timestamp"].as_str().map(str::len), Some(24), "timestamp ISO diisi otomatis");
}
