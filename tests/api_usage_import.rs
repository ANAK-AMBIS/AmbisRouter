use ambis_router::admin_api::{import, usage, usage_extra};
use ambis_router::{Components, Snapshot, StaticStore, UsageEvent};
use axum::extract::{Query, State};
use axum::Json;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

#[tokio::test]
async fn usage_list_is_empty_on_a_new_install() {
    let components = Components::from_store(Arc::new(StaticStore(Snapshot::default())));
    assert_eq!(usage::list(State(Arc::new(components))).await.unwrap().0, json!([]));
}

fn nine_router(path: &Path) -> Connection {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE providerConnections (id TEXT, provider TEXT, authType TEXT, data TEXT);
         CREATE TABLE providerNodes (id TEXT, type TEXT, name TEXT, data TEXT);
         CREATE TABLE proxyPools (id TEXT, isActive INTEGER, testStatus TEXT, data TEXT);
         CREATE TABLE combos (id TEXT, name TEXT, kind TEXT, models TEXT);
         CREATE TABLE kv (scope TEXT, key TEXT, value TEXT);
         CREATE TABLE usageHistory (id INTEGER, timestamp TEXT, provider TEXT, model TEXT,
           promptTokens INTEGER, completionTokens INTEGER, cost REAL, status TEXT, tokens TEXT);
         CREATE TABLE requestDetails (id TEXT, timestamp TEXT, provider TEXT, model TEXT,
           connectionId TEXT, status TEXT, data TEXT);
         INSERT INTO requestDetails VALUES ('d1', '2026-01-01T00:00:00.000Z', 'openai', 'm', 'c1', 'success',
           '{\"latency\":{\"total\":9},\"request\":{\"messages\":\"isi percakapan\"}}');
         INSERT INTO kv VALUES ('modelAliases', 'fast', '\"gpt-4o-mini\"');
         INSERT INTO usageHistory VALUES (1, '2026-01-01T00:00:00.000Z', 'openai', 'm', 4, 2, 0.5, 'ok', '{}');",
    )
    .unwrap();
    let row = params!["c1", "node-uuid", "apiKey", r#"{"apiKey":"sk-test"}"#];
    db.execute("INSERT INTO providerConnections VALUES (?1,?2,?3,?4)", row).unwrap();
    let row = params!["node-uuid", "openai-compatible", "Kantor", r#"{"prefix":"ktr","baseUrl":"http://x/v1"}"#];
    db.execute("INSERT INTO providerNodes VALUES (?1,?2,?3,?4)", row).unwrap();
    let row = params!["p1", 1, "ok", r#"{"name":"Rumah","proxyUrl":"http://h:1","strictProxy":true}"#];
    db.execute("INSERT INTO proxyPools VALUES (?1,?2,?3,?4)", row).unwrap();
    let row = params!["cb1", "cepat", "round-robin", r#"["ktr/gpt-4o-mini"]"#];
    db.execute("INSERT INTO combos VALUES (?1,?2,?3,?4)", row).unwrap();
    db
}

#[tokio::test]
async fn import_shows_a_preview_and_can_be_repeated() {
    let root = std::env::temp_dir().join(format!("ambis-impor-{}", ambis_router::secrets::random_text(10)));
    let source = root.join("db").join("data.sqlite");
    let nine = nine_router(&source);
    // ponytail: handler mengambil path dari data_dir(); satu-satunya injeksi adalah env var.
    // Hanya test ini di file ini yang membacanya.
    std::env::set_var("DATA_DIR", &root);
    let state = Arc::new(Components::open(&root).unwrap());
    let run = |overwrite: bool| {
        let options = serde_json::from_value(json!({ "overwrite": overwrite })).unwrap();
        import::import_9router(State(state.clone()), Some(Json(options)))
    };

    let preview = import::preview(State(state.clone())).await.unwrap().0;
    assert_eq!(preview["found"], true);
    assert_eq!(preview["items"]["connections"]["added"], 1);
    assert_eq!(preview["usage"], json!({ "added": 1, "same": 0 }));
    assert!(state.loader.snapshot().connections.is_empty(), "pratinjau tidak menulis");

    let done = run(false).await.unwrap().0;
    assert_eq!(done["items"], preview["items"]);
    assert!(Path::new(done["backup"].as_str().unwrap()).is_file());
    let snap = state.loader.snapshot();
    assert_eq!(snap.aliases["fast"], "gpt-4o-mini");
    assert_eq!((&snap.proxy_pools[0]["proxyUrl"], &snap.proxy_pools[0]["isActive"]), (&json!("http://h:1"), &json!(true)));
    let detail = state.db.request_details(&json!({})).unwrap()["details"][0].clone();
    assert_eq!((&detail["id"], &detail["latency"]["total"]), (&json!("d1"), &json!(9)));
    assert!(!detail.to_string().contains("isi percakapan"));
    // Prefix node 9router tetap bisa dipakai di nama model, juga di dalam combo.
    let routes = state.resolver.resolve(&snap, "cepat").unwrap();
    assert_eq!((routes[0].provider.as_str(), routes[0].model.as_str()), ("node-uuid", "gpt-4o-mini"));

    let again = run(false).await.unwrap().0;
    assert!(again["items"].as_object().unwrap().values().all(|item| item["added"] == 0), "{again}");
    assert_eq!(again["usage"], json!({ "added": 0, "same": 1 }));
    assert_eq!(state.db.usage_stats(None, None).unwrap()["totalRequests"], 1);
    assert_eq!(serde_json::to_value(&*state.loader.snapshot()).unwrap(), serde_json::to_value(&*snap).unwrap());

    nine.execute("UPDATE combos SET models = '[\"ktr/lain\"]'", []).unwrap();
    let kept = run(false).await.unwrap().0;
    assert_eq!(kept["items"]["combos"]["names"], json!(["cepat"]));
    assert_eq!(state.loader.snapshot().combos[0].models, ["ktr/gpt-4o-mini"]);
    let _ = run(true).await.unwrap();
    assert_eq!(state.loader.snapshot().combos[0].models, ["ktr/lain"]);

    std::env::remove_var("DATA_DIR");
    drop((state, nine));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn stats_count_recorded_requests() {
    let components = Components::from_store(Arc::new(StaticStore(Snapshot::default())));
    let event: UsageEvent = serde_json::from_value(json!({
        "ts_ms": 1_700_000_000_000u64, "model": "openai/gpt-4o-mini", "provider": "openrouter",
        "connection_id": "conn-1", "status": 200, "latency_ms": 42,
        "prompt_tokens": 10, "completion_tokens": 2,
    }))
    .unwrap();
    components.db.record(&event).unwrap();
    let components = Arc::new(components);

    let stats: Value = usage_extra::stats(State(components.clone()), Query(HashMap::new())).await.unwrap().0;
    assert_eq!(stats["totalRequests"], json!(1));
    assert_eq!(stats["totalPromptTokens"], json!(10));
    assert_eq!(stats["totalCompletionTokens"], json!(2));
    assert_eq!(stats["byModel"]["openai/gpt-4o-mini"]["requests"], json!(1));

    let list = usage::list(State(components)).await.unwrap().0;
    assert_eq!(list, json!([event]));
}
