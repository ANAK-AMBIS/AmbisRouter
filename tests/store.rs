use ambis_router::store::SqliteStore;
use ambis_router::ConfigStore;
use rusqlite::{params, Connection};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_db(label: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-router-store-{label}-{}-{ts}-{n}.sqlite",
        std::process::id()
    ))
}

#[test]
fn reads_nine_router_schema() {
    let path = temp_db("full");
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE settings (id INTEGER, data TEXT);
             CREATE TABLE providerConnections (id TEXT, provider TEXT, authType TEXT, name TEXT, email TEXT, priority INTEGER, isActive INTEGER, data TEXT);
             CREATE TABLE providerNodes (id TEXT, \"type\" TEXT, name TEXT, data TEXT);
             CREATE TABLE apiKeys (id TEXT, key TEXT, name TEXT, machineId TEXT, isActive INTEGER, accessRestricted INTEGER, accessAllow TEXT);
             CREATE TABLE combos (id TEXT, name TEXT, kind TEXT, models TEXT);
             CREATE TABLE kv (scope TEXT, key TEXT, value TEXT);",
        )
        .unwrap();

        db.execute(
            "INSERT INTO settings VALUES (?1, ?2)",
            params![
                1,
                r#"{"requireApiKey":true,"comboStrategy":"sticky","comboStickyRoundRobinLimit":3}"#
            ],
        )
        .unwrap();

        db.execute(
            "INSERT INTO providerConnections VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                "c1",
                "openai",
                "apiKey",
                "akun utama",
                "a@example.com",
                5,
                1,
                r#"{"apiKey":"sk-test","baseUrl":"https://api.openai.com"}"#
            ],
        )
        .unwrap();

        db.execute(
            "INSERT INTO providerNodes VALUES (?1,?2,?3,?4)",
            params![
                "n1",
                "openai",
                "node utama",
                r#"{"baseUrl":"https://node.example","apiType":"chat"}"#
            ],
        )
        .unwrap();

        db.execute(
            "INSERT INTO apiKeys VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params!["k1", "local-secret", "laptop", "machine-1", 1, 0, "[]"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO apiKeys VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params!["k2", "old-secret", "laptop lama", "machine-2", 0, 0, "[]"],
        )
        .unwrap();

        db.execute(
            "INSERT INTO combos VALUES (?1,?2,?3,?4)",
            params!["cb1", "cepat", "round-robin", r#"["gpt-4o-mini","gpt-4o"]"#],
        )
        .unwrap();

        db.execute(
            "INSERT INTO kv VALUES (?1,?2,?3)",
            params!["modelAliases", "fast", r#""gpt-4o-mini""#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kv VALUES (?1,?2,?3)",
            params!["pricing", "gpt-4o-mini", r#"{"prompt":0.15,"completion":0.6}"#],
        )
        .unwrap();
    }

    let snap = SqliteStore::new(&path).load().unwrap();

    assert!(snap.settings.require_api_key);
    assert_eq!(snap.settings.combo_strategy, "sticky");
    assert_eq!(snap.settings.combo_sticky_round_robin_limit, 3);

    assert_eq!(snap.connections.len(), 1);
    let conn = &snap.connections[0];
    assert_eq!(conn.id, "c1");
    assert_eq!(conn.provider, "openai");
    assert_eq!(conn.auth_type, "apiKey");
    assert_eq!(conn.name.as_deref(), Some("akun utama"));
    assert_eq!(conn.email.as_deref(), Some("a@example.com"));
    assert_eq!(conn.priority, 5);
    assert!(conn.is_active);
    assert_eq!(conn.string("apiKey").as_deref(), Some("sk-test"));

    assert_eq!(snap.nodes.len(), 1);
    assert_eq!(snap.nodes[0].id, "n1");
    assert_eq!(snap.nodes[0].node_type.as_deref(), Some("openai"));
    assert_eq!(
        snap.nodes[0].base_url.as_deref(),
        Some("https://node.example")
    );
    assert_eq!(snap.nodes[0].api_type.as_deref(), Some("chat"));

    assert_eq!(snap.api_keys.len(), 2);
    assert_eq!(snap.api_keys[0].key, "local-secret");
    assert_eq!(snap.api_keys[0].machine_id.as_deref(), Some("machine-1"));
    assert!(snap.api_keys[0].is_active);
    assert!(!snap.api_keys[1].is_active);

    assert_eq!(snap.combos.len(), 1);
    assert_eq!(snap.combos[0].name, "cepat");
    assert_eq!(snap.combos[0].kind.as_deref(), Some("round-robin"));
    assert_eq!(snap.combos[0].models, ["gpt-4o-mini", "gpt-4o"]);

    assert_eq!(
        snap.aliases.get("fast").map(String::as_str),
        Some("gpt-4o-mini")
    );
    assert_eq!(
        snap.pricing,
        serde_json::json!({"gpt-4o-mini": {"prompt": 0.15, "completion": 0.6}})
    );

    drop(snap);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn missing_file_gives_default_snapshot() {
    let path = temp_db("missing");
    assert!(!path.exists());

    let snap = SqliteStore::new(&path).load().unwrap();

    assert!(snap.connections.is_empty());
    assert!(snap.nodes.is_empty());
    assert!(snap.api_keys.is_empty());
    assert!(snap.combos.is_empty());
    assert!(snap.aliases.is_empty());
    assert_eq!(snap.pricing, Value::Null);
    // Pengaturan yang tidak ada berarti tertutup.
    assert!(snap.settings.require_api_key);
    assert!(snap.settings.combo_strategy.is_empty());
    assert_eq!(snap.settings.combo_sticky_round_robin_limit, 0);
    assert!(!path.exists());
}
