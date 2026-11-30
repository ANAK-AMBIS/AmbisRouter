use ambis_router::{
    admin_api::{provider_nodes, providers},
    BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::routing::{get, put};
use axum::{http::StatusCode, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

struct MemStore(Mutex<Snapshot>);

impl ConfigStore for MemStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

impl WritableConfigStore for MemStore {
    fn save(&self, snap: &Snapshot) -> Result<(), BridgeError> {
        *self.0.lock().unwrap() = snap.clone();
        Ok(())
    }

    fn import_from(&self, other: &dyn ConfigStore) -> Result<Snapshot, BridgeError> {
        let snap = other.load()?;
        self.save(&snap)?;
        Ok(snap)
    }
}

fn temp_usage_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-providers-{tag}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn() -> (String, Arc<MemStore>) {
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let components = Components::with_config(store.clone(), temp_usage_path("api"));
    let app = Router::new()
        .route("/api/providers", get(providers::list).post(providers::create))
        .route("/api/providers/client", get(providers::client))
        .route(
            "/api/providers/{id}",
            get(providers::get)
                .put(providers::update)
                .delete(providers::delete),
        )
        .route(
            "/api/providers/{id}/overrides",
            get(providers::get_overrides).put(providers::put_overrides),
        )
        .route(
            "/api/provider-nodes",
            get(provider_nodes::list).post(provider_nodes::create),
        )
        .route(
            "/api/provider-nodes/{id}",
            put(provider_nodes::update).delete(provider_nodes::delete),
        )
        .with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, store)
}

#[tokio::test]
async fn provider_crud_merges_data_and_never_leaks_secrets() {
    let (base, store) = spawn().await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/providers"))
        .json(&json!({
            "provider": "openai",
            "name": "primary",
            "apiKey": "sk-secret",
            "accessToken": "tok-secret",
            "cookie": "cookie-secret",
            "defaultModel": "gpt-4o",
            "testStatus": "success",
            "providerSpecificData": {
                "nodeName": "node-a",
                "apiKey": "psd-secret",
                "cookie": "psd-cookie"
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["connection"]["name"], "primary");
    assert_eq!(created["connection"]["provider"], "openai");
    assert_eq!(created["connection"]["defaultModel"], "gpt-4o");
    assert_eq!(created["connection"]["testStatus"], "success");
    assert_eq!(created["connection"]["providerSpecificData"]["nodeName"], "node-a");
    for secret in [
        "sk-secret",
        "tok-secret",
        "cookie-secret",
        "psd-secret",
        "psd-cookie",
    ] {
        assert!(!created.to_string().contains(secret), "leaked {secret}");
    }
    let id = created["connection"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        store.load().unwrap().connections[0]
            .string("apiKey")
            .as_deref(),
        Some("sk-secret")
    );

    let listed: Value = client
        .get(format!("{base}/api/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["connections"].as_array().unwrap().len(), 1);
    assert!(!listed.to_string().contains("sk-secret"));

    let got: Value = client
        .get(format!("{base}/api/providers/{id}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["connection"]["id"], id);

    let updated: Value = client
        .put(format!("{base}/api/providers/{id}"))
        .json(&json!({
            "isActive": false,
            "priority": 7,
            "defaultModel": "gpt-4.1",
            "testStatus": "failed",
            "lastError": "boom",
            "providerSpecificData": { "extra": "kept" }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated["connection"]["isActive"], false);
    assert_eq!(updated["connection"]["priority"], 7);
    assert_eq!(updated["connection"]["defaultModel"], "gpt-4.1");
    assert_eq!(updated["connection"]["testStatus"], "failed");
    assert_eq!(updated["connection"]["lastError"], "boom");
    assert_eq!(
        updated["connection"]["providerSpecificData"]["nodeName"],
        "node-a"
    );
    assert_eq!(
        updated["connection"]["providerSpecificData"]["extra"],
        "kept"
    );
    let snap = store.load().unwrap();
    assert_eq!(snap.connections[0].string("apiKey").as_deref(), Some("sk-secret"));
    assert!(!snap.connections[0].is_active);

    let deleted = client
        .delete(format!("{base}/api/providers/{id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(
        deleted.json::<Value>().await.unwrap()["message"],
        "Connection deleted successfully"
    );
    assert!(store.load().unwrap().connections.is_empty());

    let gone = client
        .get(format!("{base}/api/providers/{id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn duplicate_name_conflicts_and_overwrite_replaces() {
    let (base, store) = spawn().await;
    let client = reqwest::Client::new();
    let body = json!({ "provider": "openai", "displayName": "dup" });

    let first: Value = client
        .post(format!("{base}/api/providers"))
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = first["connection"]["id"].as_str().unwrap().to_owned();

    let conflict = client
        .post(format!("{base}/api/providers"))
        .json(&json!({ "provider": "anthropic", "displayName": "DUP" }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let body: Value = conflict.json().await.unwrap();
    assert_eq!(body["code"], "PROVIDER_NAME_CONFLICT");
    assert_eq!(body["existingId"], id);
    assert_eq!(body["existingName"], "dup");
    assert_eq!(store.load().unwrap().connections.len(), 1);

    let overwritten: Value = client
        .post(format!("{base}/api/providers"))
        .json(&json!({
            "provider": "anthropic",
            "name": "dup",
            "overwrite": true
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(overwritten["connection"]["id"], id);
    assert_eq!(overwritten["connection"]["provider"], "anthropic");
    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    assert_eq!(snap.connections[0].provider, "anthropic");
}

#[tokio::test]
async fn client_filters_sorts_and_paginates() {
    let (base, _) = spawn().await;
    let client = reqwest::Client::new();
    for (name, provider, priority) in [
        ("a", "openai", 5),
        ("b", "openai", 9),
        ("c", "anthropic", 1),
    ] {
        let res = client
            .post(format!("{base}/api/providers"))
            .json(&json!({
                "provider": provider,
                "name": name,
                "priority": priority,
                "apiKey": "secret"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
    }

    let page: Value = client
        .get(format!(
            "{base}/api/providers/client?provider=openai&sort=-priority&page=2&pageSize=1"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["pagination"], json!({
        "page": 2, "pageSize": 1, "total": 2, "totalPages": 2
    }));
    assert_eq!(page["totals"]["eligibleConnections"], 3);
    assert_eq!(page["totals"]["providerFilteredConnections"], 2);
    assert_eq!(page["connections"].as_array().unwrap().len(), 1);
    assert_eq!(page["connections"][0]["name"], "a");
    let options = page["providerOptions"].as_array().unwrap();
    assert_eq!(options, &vec![json!("anthropic"), json!("openai")]);
    assert!(!page.to_string().contains("secret"));

    let default_page: Value = client
        .get(format!("{base}/api/providers/client"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(default_page["pagination"]["pageSize"], 50);
    assert_eq!(default_page["pagination"]["total"], 3);
}

#[tokio::test]
async fn overrides_use_provider_alias_and_empty_headers_clear_entry() {
    let (base, store) = spawn().await;
    let client = reqwest::Client::new();
    let created: Value = client
        .post(format!("{base}/api/providers"))
        .json(&json!({ "provider": "antigravity", "name": "ag-main" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created["connection"]["id"].as_str().unwrap();

    let before: Value = client
        .get(format!("{base}/api/providers/{id}/overrides"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before, json!({ "headers": {} }));

    let saved: Value = client
        .put(format!("{base}/api/providers/{id}/overrides"))
        .json(&json!({ "headers": { "X-Test": "1" } }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["headers"]["X-Test"], "1");
    assert_eq!(
        store.load().unwrap().settings.extra["providerOverrides"]["ag"]["headers"]["X-Test"],
        "1"
    );

    let after: Value = client
        .get(format!("{base}/api/providers/{id}/overrides"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after, saved);

    let cleared: Value = client
        .put(format!("{base}/api/providers/{id}/overrides"))
        .json(&json!({ "headers": {} }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared, json!({ "headers": {} }));
    assert!(
        store.load().unwrap().settings.extra["providerOverrides"]
            .get("ag")
            .is_none()
    );
}

#[tokio::test]
async fn node_crud_cascades_rename_and_delete_removes_connections() {
    let (base, store) = spawn().await;
    let client = reqwest::Client::new();

    let node: Value = client
        .post(format!("{base}/api/provider-nodes"))
        .json(&json!({
            "name": "node-a",
            "prefix": "custom-a",
            "baseUrl": "http://a",
            "apiType": "openai",
            "type": "custom"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(node["node"]["id"], "custom-a");
    assert_eq!(node["node"]["type"], "custom");
    assert_eq!(node["node"]["baseUrl"], "http://a");

    let listed: Value = client
        .get(format!("{base}/api/provider-nodes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["nodes"].as_array().unwrap().len(), 1);

    let created: Value = client
        .post(format!("{base}/api/providers"))
        .json(&json!({
            "provider": "custom-a",
            "name": "on-node",
            "data": {
                "nodeName": "node-a",
                "providerSpecificData": { "nodeName": "node-a", "apiKey": "secret" }
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created["connection"]["id"].as_str().unwrap().to_owned();

    let renamed: Value = client
        .put(format!("{base}/api/provider-nodes/custom-a"))
        .json(&json!({ "name": "node-b", "baseUrl": "http://b" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(renamed["node"]["name"], "node-b");
    assert_eq!(renamed["node"]["baseUrl"], "http://b");

    let conn: Value = client
        .get(format!("{base}/api/providers/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(conn["connection"]["providerSpecificData"]["nodeName"], "node-b");
    assert!(!conn.to_string().contains("secret"));
    let snap = store.load().unwrap();
    assert_eq!(snap.connections[0].data["nodeName"], "node-b");
    assert_eq!(
        snap.connections[0].data["providerSpecificData"]["nodeName"],
        "node-b"
    );

    let deleted = client
        .delete(format!("{base}/api/provider-nodes/custom-a"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(deleted.json::<Value>().await.unwrap(), json!({ "success": true }));
    let snap = store.load().unwrap();
    assert!(snap.nodes.is_empty());
    assert!(snap.connections.is_empty());
}
