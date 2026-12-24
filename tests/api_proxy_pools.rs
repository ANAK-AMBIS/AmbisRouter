use ambis_router::{
    admin_api::proxy_pools, BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore,
};
use axum::http::StatusCode;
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
}

async fn spawn_with(snap: Snapshot) -> (String, Arc<MemStore>) {
    let store = Arc::new(MemStore(Mutex::new(snap)));
    let components = Components::with_config(store.clone());
    let app = proxy_pools::router().with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, store)
}

async fn spawn() -> (String, Arc<MemStore>) {
    spawn_with(Snapshot::default()).await
}

fn seed(pools: Vec<Value>, connections: Vec<Value>) -> Snapshot {
    serde_json::from_value(json!({
        "proxyPools": pools,
        "connections": connections,
    }))
    .unwrap()
}

fn pool(id: &str, name: &str, active: bool) -> Value {
    json!({
        "id": id,
        "name": name,
        "proxyUrl": "http://127.0.0.1:8080",
        "noProxy": "",
        "type": "http",
        "isActive": active,
        "strictProxy": false,
        "testStatus": "unknown",
        "createdAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-01T00:00:00Z",
    })
}

fn bound_connection(id: &str) -> Value {
    json!({
        "id": "conn-1",
        "provider": "openai",
        "isActive": true,
        "data": { "providerSpecificData": { "proxyPoolId": id } },
    })
}

#[tokio::test]
async fn list_filters_by_is_active() {
    let (base, _) = spawn_with(seed(
        vec![pool("pool-a", "a", true), pool("pool-b", "b", false)],
        vec![],
    ))
    .await;
    let client = reqwest::Client::new();

    let all: Value = client
        .get(format!("{base}/proxy-pools"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pools = all["proxyPools"].as_array().unwrap();
    assert_eq!(pools.len(), 2);
    assert!(pools[0].get("boundConnectionCount").is_none());

    let active: Value = client
        .get(format!("{base}/proxy-pools?isActive=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pools = active["proxyPools"].as_array().unwrap();
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0]["id"], "pool-a");

    let inactive: Value = client
        .get(format!("{base}/proxy-pools?isActive=false"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pools = inactive["proxyPools"].as_array().unwrap();
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0]["id"], "pool-b");
}

#[tokio::test]
async fn create_applies_defaults_and_rejects_invalid_without_leaking_secret() {
    let (base, store) = spawn().await;
    let client = reqwest::Client::new();

    let created = client
        .post(format!("{base}/proxy-pools"))
        .json(&json!({
            "name": "  primary  ",
            "proxyUrl": " http://user:pass@proxy.example:8080 ",
            "type": "bogus",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.unwrap();
    let entry = &created["proxyPool"];
    assert_eq!(entry["name"], "primary");
    // Respons tersamar, yang tersimpan utuh, dan nilai tersamar yang dikirim balik diabaikan.
    assert_eq!(entry["proxyUrl"], "http://••••@proxy.example:8080");
    client
        .put(format!("{base}/proxy-pools/{}", entry["id"].as_str().unwrap()))
        .json(&json!({ "proxyUrl": entry["proxyUrl"] }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        store.load().unwrap().proxy_pools[0]["proxyUrl"],
        "http://user:pass@proxy.example:8080"
    );
    assert_eq!(entry["type"], "http");
    assert_eq!(entry["noProxy"], "");
    assert_eq!(entry["isActive"], true);
    assert_eq!(entry["strictProxy"], false);
    assert_eq!(entry["testStatus"], "unknown");
    assert!(entry["id"].as_str().unwrap().starts_with("pool-"));
    assert!(entry["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(entry["createdAt"], entry["updatedAt"]);
    assert_eq!(store.load().unwrap().proxy_pools.len(), 1);

    let missing_name = client
        .post(format!("{base}/proxy-pools"))
        .json(&json!({ "proxyUrl": "http://user:pass@proxy.example:8080" }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_name.status(), StatusCode::BAD_REQUEST);
    let body = missing_name.text().await.unwrap();
    assert_eq!(body, r#"{"error":"Name is required"}"#);
    assert!(!body.contains("pass"));

    let missing_url = client
        .post(format!("{base}/proxy-pools"))
        .json(&json!({ "name": "x", "proxyUrl": "  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_url.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_url.json::<Value>().await.unwrap()["error"],
        "Proxy URL is required"
    );
    assert_eq!(store.load().unwrap().proxy_pools.len(), 1);
}

/// Proxy tiruan: menjawab semua request sendiri dan mencatat alamat yang diminta.
async fn fake_proxy(status: StatusCode) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| async move {
        log.lock().unwrap().push(request.uri().to_string());
        status
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

#[tokio::test]
async fn a_pool_is_tested_through_the_proxy_itself() {
    let (good, seen) = fake_proxy(StatusCode::NO_CONTENT).await;
    let (refusing, _) = fake_proxy(StatusCode::PROXY_AUTHENTICATION_REQUIRED).await;
    let with_url = |id: &str, url: &str| {
        let mut pool = pool(id, id, true);
        pool["proxyUrl"] = json!(url);
        pool
    };
    let (base, store) = spawn_with(seed(
        vec![
            with_url("baik", &good),
            with_url("tolak", &refusing),
            // Tidak ada yang mendengar di sini, dan sandinya tidak boleh muncul di jawaban.
            with_url("mati", "http://user:rahasia@127.0.0.1:1"),
        ],
        vec![],
    ))
    .await;
    let test = |id: &'static str| {
        let request = reqwest::Client::new()
            .post(format!("{base}/proxy-pools/{id}/test"))
            .json(&json!({ "testUrl": "http://example.com/cek" }));
        async move { request.send().await.unwrap().text().await.unwrap() }
    };
    let answer: Value = serde_json::from_str(&test("baik").await).unwrap();
    assert_eq!((&answer["ok"], &answer["error"]), (&json!(true), &Value::Null), "{answer}");
    assert_eq!(*seen.lock().unwrap(), ["http://example.com/cek"]);
    let answer: Value = serde_json::from_str(&test("tolak").await).unwrap();
    assert_eq!((&answer["ok"], &answer["error"]), (&json!(false), &json!("Proxy menjawab HTTP 407.")));
    let answer = test("mati").await;
    assert!(answer.contains(r#""ok":false"#) && !answer.contains("rahasia"), "{answer}");

    let pools = store.load().unwrap().proxy_pools;
    let states: Vec<_> = pools.iter().map(|p| p["testStatus"].as_str().unwrap()).collect();
    assert_eq!(states, ["active", "error", "error"]);
    // Gagal dites tidak mematikan pool: akunnya akan diam-diam memakai IP asli.
    assert!(pools.iter().all(|p| p["isActive"] == true && p["lastTestedAt"].is_string()));
}
