//! Penyimpanan SQLite: simpan-baca config dan pemindahan sekali dari file JSON lama.

use ambis_router::{database::Database, setup, Components, ConfigStore, Snapshot, WritableConfigStore};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn tempdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ambis-db-{tag}-{}", ambis_router::secrets::random_text(10)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn full_config() -> Snapshot {
    serde_json::from_value(json!({
        "settings": {
            "requireApiKey": true, "comboStrategy": "sticky", "comboStickyRoundRobinLimit": 3,
            "password": "$2b$hash", "requireLogin": true, "mcpPlugins": { "a": [1, 2] },
        },
        "connections": [
            { "id": "z", "provider": "openai", "authType": "apikey", "name": "utama", "email": "a@b.c",
              "priority": 5, "isActive": true, "data": { "apiKey": "sk-1", "name": "beda", "nested": { "x": null } } },
            { "id": "a", "provider": "claude", "authType": "oauth", "isActive": false, "data": { "accessToken": "t" } },
        ],
        "nodes": [{ "id": "n1", "type": "openai-compatible", "name": "Lokal", "baseUrl": "http://x/v1", "prefix": "lok" }],
        "api_keys": [{ "id": "k1", "key": "sk-lokal", "name": "laptop", "machineId": "m", "isActive": true,
                       "accessRestricted": true, "accessAllow": ["openai/a"] }],
        "combos": [
            { "id": "c2", "name": "b", "kind": "round-robin", "models": ["openai/a", "claude/b"] },
            { "id": "c1", "name": "a", "models": [] },
        ],
        "aliases": { "cepat": "openai/a", "teliti": "claude/b" },
        "pricing": { "openai": { "a": { "input": 0.15 } } },
        "customModels": [
            { "providerAlias": "openai", "id": "z", "type": "llm" },
            { "providerAlias": "openai", "id": "a", "type": "llm", "name": "A" },
        ],
        "disabledModels": { "openai": ["x", "y"], "claude": [] },
        "mitmAlias": { "k": "v" },
        "proxyPools": [{ "id": "p1", "name": "kantor", "proxyUrl": "http://u:p@h:1", "isActive": true, "testStatus": "unknown" }],
    }))
    .unwrap()
}

fn same(a: &Snapshot, b: &Snapshot) {
    let (a, b): (Value, Value) = (json!(a), json!(b));
    for key in a.as_object().unwrap().keys() {
        assert_eq!(a[key], b[key], "{key}");
    }
}

#[test]
fn config_survives_a_restart_unchanged() {
    let dir = tempdir("simpan");
    let config = full_config();
    let db = Database::open(&dir).unwrap();
    db.save(&config).unwrap();
    same(&db.load().unwrap(), &config);
    drop(db);

    let db = Database::open(&dir).unwrap();
    same(&db.load().unwrap(), &config);

    // Hapus, ubah urutan, dan ubah isi.
    let mut next = config;
    next.connections.reverse();
    next.connections[0].name = Some("baru".into());
    next.combos.remove(0);
    next.aliases.remove("cepat");
    next.pricing = Value::Null;
    next.custom_models.swap(0, 1);
    next.api_keys.clear();
    db.save(&next).unwrap();
    same(&db.load().unwrap(), &next);
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_rejected_save_changes_nothing() {
    let db = Database::in_memory();
    let config = full_config();
    db.save(&config).unwrap();
    let mut broken = config.clone();
    broken.connections.clear();
    broken.combos.push(broken.combos[0].clone());
    assert!(db.save(&broken).is_err());
    same(&db.load().unwrap(), &config);
}

const EVENTS: &str = concat!(
    r#"{"ts_ms":1700000000000,"model":"m","provider":"openai","connection_id":"z","status":200,"latency_ms":9,"prompt_tokens":10,"completion_tokens":2}"#,
    "\n",
    r#"{"ts_ms":1{"ts_ms":2}"#,
    "\n\n",
    r#"{"ts_ms":1700000001000,"model":"m","provider":"openai","connection_id":null,"status":429,"latency_ms":1,"prompt_tokens":0,"completion_tokens":0}"#,
    "\n",
);

fn old_install(dir: &Path) -> Snapshot {
    let config = full_config();
    let mut old = json!(config);
    old["usage_history"] = json!([{
        "id": 1, "timestamp": "2025-01-01T00:00:00.000Z", "provider": "claude", "model": "lama",
        "promptTokens": 5, "completionTokens": 1, "cost": 0.1, "status": "ok", "tokens": {}, "meta": null,
    }]);
    old["request_details"] = json!([{
        "id": "d1", "timestamp": "2025-01-01T00:00:00.000Z", "provider": "claude", "status": "success",
        "data": { "request": { "messages": "rahasia" } },
    }]);
    std::fs::write(dir.join("ambis-config.json"), old.to_string()).unwrap();
    std::fs::write(dir.join("usage.jsonl"), EVENTS).unwrap();
    config
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir.join("ambis-router-backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    found.sort();
    found
}

#[test]
fn json_data_moves_once_and_the_originals_are_kept() {
    let dir = tempdir("pindah");
    let config = old_install(&dir);
    let original = std::fs::read(dir.join("ambis-config.json")).unwrap();

    for start in 1..=2 {
        let db = Database::open(&dir).unwrap();
        same(&db.load().unwrap(), &config);
        let stats = db.usage_stats(None, None).unwrap();
        assert_eq!(stats["totalRequests"], 3, "start ke-{start}");
        assert_eq!(stats["totalPromptTokens"], 15);
        assert_eq!(stats["totalErrors"], 1);
        assert_eq!(db.request_details(&json!({})).unwrap()["pagination"]["totalItems"], 1);
    }

    assert!(!dir.join("ambis-config.json").exists() && !dir.join("usage.jsonl").exists());
    let kept = backups(&dir);
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), original);
    assert_eq!(std::fs::read_to_string(&kept[1]).unwrap(), EVENTS);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn broken_json_stops_the_start_and_is_not_touched() {
    let dir = tempdir("rusak");
    std::fs::write(dir.join("ambis-config.json"), "{ rusak").unwrap();
    std::fs::write(dir.join("usage.jsonl"), EVENTS).unwrap();
    assert!(Database::open(&dir).is_err());
    assert_eq!(std::fs::read_to_string(dir.join("ambis-config.json")).unwrap(), "{ rusak");
    assert!(dir.join("usage.jsonl").exists());

    // Setelah diperbaiki, pemindahan tetap jalan.
    let config = old_install(&dir);
    let db = Database::open(&dir).unwrap();
    same(&db.load().unwrap(), &config);
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn duplicates_that_json_allowed_do_not_block_the_move() {
    let dir = tempdir("ganda");
    let old = json!({
        "connections": [{ "id": "x", "provider": "openai" }, { "id": "x", "provider": "claude" }],
        "combos": [{ "id": "c", "name": "cepat", "models": ["a/1"] }, { "id": "c", "name": "cepat", "models": ["a/2"] }],
        "api_keys": [{ "id": "k", "key": "sk-1", "isActive": true }, { "id": "k", "key": "sk-1", "isActive": true }],
        "customModels": [{ "id": "m" }, { "id": "m" }],
    });
    std::fs::write(dir.join("ambis-config.json"), old.to_string()).unwrap();
    let db = Database::open(&dir).unwrap();
    let snap = db.load().unwrap();
    let ids: Vec<_> = snap.connections.iter().map(|c| (c.id.as_str(), c.provider.as_str())).collect();
    assert_eq!(ids, [("x", "openai"), ("x-2", "claude")]);
    let names: Vec<_> = snap.combos.iter().map(|c| (c.name.as_str(), c.models[0].as_str())).collect();
    assert_eq!(names, [("cepat", "a/1"), ("cepat-2", "a/2")]);
    assert_eq!((snap.api_keys.len(), snap.custom_models.len()), (1, 2));
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Folder data versi lama bisa sama dengan milik 9router.
#[test]
fn a_9router_database_in_the_same_folder_is_left_alone() {
    let dir = tempdir("bersama");
    std::fs::create_dir_all(dir.join("db/backups/lama")).unwrap();
    std::fs::write(dir.join("db/data.sqlite"), "milik 9router").unwrap();
    std::fs::write(dir.join("db.json"), r#"{"settings":{"comboStrategy":"asing"}}"#).unwrap();
    let components = Components::open(&dir).unwrap();
    setup::ensure_access(&*components.config).unwrap();
    for _ in 0..5 {
        components.db.backup("uji").unwrap();
    }
    assert_eq!(std::fs::read_to_string(dir.join("db/data.sqlite")).unwrap(), "milik 9router");
    assert!(dir.join("db.json").exists() && dir.join("db/backups/lama").exists());
    assert_ne!(components.config.load().unwrap().settings.combo_strategy, "asing");
    drop(components);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_backup_holds_the_config_and_history() {
    let dir = tempdir("cadangan");
    let config = old_install(&dir);
    let db = Database::open(&dir).unwrap();
    let file = db.backup("uji").unwrap().unwrap();

    let restored = tempdir("pulih");
    std::fs::copy(&file, Database::file(&restored)).unwrap();
    let copy = Database::open(&restored).unwrap();
    same(&copy.load().unwrap(), &config);
    assert_eq!(copy.usage_stats(None, None).unwrap()["totalRequests"], 3);
    drop((db, copy));
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&restored).unwrap();
}
