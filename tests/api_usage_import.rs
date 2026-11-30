use ambis_router::admin_api::{import, usage};
use ambis_router::config_store::JsonConfigStore;
use ambis_router::{Components, Snapshot, StaticStore};
use axum::extract::State;
use rusqlite::{params, Connection};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_root(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-api-usage-import-{label}-{}-{nanos}",
        std::process::id()
    ))
}

#[tokio::test]
async fn usage_list_missing_file_is_empty_array() {
    let root = temp_root("usage-missing");
    let path = root.join("usage.jsonl");
    assert!(!path.exists());

    let components = Components::from_store(
        Arc::new(StaticStore(Snapshot::default())),
        path.clone(),
    );
    let value = usage::list(State(Arc::new(components)))
        .await
        .unwrap()
        .0;

    assert_eq!(value, json!([]));
}

#[tokio::test]
async fn import_reads_sqlite_fixture_and_invalidates_loader() {
    let root = temp_root("import");
    let db_path = root.join("db").join("data.sqlite");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE providerConnections (id TEXT, provider TEXT, authType TEXT, data TEXT);
             CREATE TABLE combos (id TEXT, name TEXT, kind TEXT, models TEXT);
             CREATE TABLE kv (scope TEXT, key TEXT, value TEXT);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO providerConnections VALUES (?1,?2,?3,?4)",
            params!["c1", "openai", "apiKey", r#"{"apiKey":"sk-test"}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO combos VALUES (?1,?2,?3,?4)",
            params!["cb1", "cepat", "round-robin", r#"["gpt-4o-mini"]"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kv VALUES (?1,?2,?3)",
            params!["modelAliases", "fast", r#""gpt-4o-mini""#],
        )
        .unwrap();
    }

    let prev_data_dir = std::env::var("DATA_DIR").ok();
    // ponytail: handler mengambil path dari data_dir(); satu-satunya injeksi adalah env var.
    std::env::set_var("DATA_DIR", &root);

    let config = Arc::new(JsonConfigStore::new(
        root.join("ambis-config.json"),
        PathBuf::new(),
    ));
    let components = Arc::new(Components::with_config(
        config.clone(),
        root.join("usage.jsonl"),
    ));
    let value = import::import_9router(State(components.clone()))
        .await
        .unwrap()
        .0;

    assert_eq!(
        value,
        json!({ "connections": 1, "combos": 1, "aliases": 1 })
    );
    assert!(root.join("ambis-config.json").is_file());

    let snap = components.loader.snapshot();
    assert_eq!(snap.connections.len(), 1);
    assert_eq!(snap.combos.len(), 1);
    assert_eq!(snap.aliases.get("fast").map(String::as_str), Some("gpt-4o-mini"));

    match prev_data_dir {
        Some(dir) => std::env::set_var("DATA_DIR", dir),
        None => std::env::remove_var("DATA_DIR"),
    }
    let _ = std::fs::remove_dir_all(&root);
}
