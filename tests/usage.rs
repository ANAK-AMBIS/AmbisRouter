//! Riwayat pemakaian di SQLite.

use ambis_router::{database::Database, UsageEvent};
use serde_json::json;

fn event(n: u64) -> UsageEvent {
    UsageEvent {
        ts_ms: 1_700_000_000_000 + n as u128,
        model: format!("model-{n}"),
        provider: "openai".into(),
        connection_id: (n == 0).then(|| "conn-a".into()),
        status: if n % 2 == 0 { 200 } else { 429 },
        latency_ms: 12 + n,
        prompt_tokens: 100 + n,
        completion_tokens: 20 + n,
        cached_tokens: 5 + n,
        saved_tokens: 0,
        cost: 0.5,
        api_key: None,
    }
}

#[test]
fn an_event_is_stored_whole() {
    let db = Database::in_memory();
    db.record(&event(0)).unwrap();
    let row = &db.recent_usage(10).unwrap()[0];
    assert_eq!(row["timestamp"], "2023-11-14T22:13:20.000Z");
    let want = json!({
        "provider": "openai", "model": "model-0", "connectionId": "conn-a", "status": 200,
        "latencyMs": 12, "promptTokens": 100, "completionTokens": 20, "cachedTokens": 5, "savedTokens": 0,
    });
    for (key, value) in want.as_object().unwrap() {
        assert_eq!(&row[key], value, "{key}");
    }
}

#[test]
fn newest_rows_come_first_even_when_older_history_arrives_later() {
    let db = Database::in_memory();
    db.record(&event(5)).unwrap();
    db.record(&event(1)).unwrap();
    let models: Vec<_> = db.recent_usage(10).unwrap().iter().map(|r| r["model"].clone()).collect();
    assert_eq!(models, ["model-5", "model-1"]);
}

#[test]
fn concurrent_records_are_all_kept_while_reading() {
    let dir = tempdir("bersamaan");
    let db = Database::open(&dir).unwrap();
    std::thread::scope(|scope| {
        for t in 0..8 {
            let db = &db;
            scope.spawn(move || (0..50).for_each(|n| db.record(&event(t * 50 + n)).unwrap()));
        }
        scope.spawn(|| (0..20).for_each(|_| drop(db.usage_stats(None, None).unwrap())));
    });
    let stats = db.usage_stats(None, None).unwrap();
    assert_eq!(stats["totalRequests"], 400);
    assert_eq!(stats["totalErrors"], 200);
    assert_eq!(stats["averageLatencyMs"], 212);
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn importing_the_same_history_twice_adds_nothing() {
    let db = Database::in_memory();
    db.record(&event(0)).unwrap();
    // Bentuk baris 9router: status teks, API key ikut, dan dua request yang memang kembar.
    let row = json!({
        "timestamp": "2026-01-02T03:04:05.678Z", "provider": "claude", "model": "m", "apiKey": "sk-rahasia-12345678",
        "promptTokens": 7, "completionTokens": 3, "cost": 0.5, "status": "ok",
        "tokens": { "prompt_tokens": 7, "cache_read_input_tokens": 4 },
    });
    let rows = [row.clone(), row];
    assert_eq!(db.import_usage(&rows, true).unwrap(), 2);
    assert_eq!(db.usage_stats(None, None).unwrap()["totalRequests"], 1, "pratinjau tidak menulis");
    assert_eq!(db.import_usage(&rows, false).unwrap(), 2);
    assert_eq!(db.import_usage(&rows, false).unwrap(), 0);

    let stats = db.usage_stats(Some("2026-01-01"), None).unwrap();
    assert_eq!(stats["totalRequests"], 2);
    assert_eq!(stats["totalCachedTokens"], 8);
    assert_eq!(stats["totalErrors"], 0);
    assert_eq!(stats["byProvider"], json!({ "claude": { "requests": 2, "tokens": 20, "cost": 1.0 } }));
    assert!(!stats.to_string().contains("sk-rahasia-12345678"));
    assert!(!json!(db.recent_usage(10).unwrap()).to_string().contains("sk-rahasia"));
}

fn tempdir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ambis-usage-{tag}-{}", ambis_router::secrets::random_text(10)))
}
