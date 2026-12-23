use ambis_router::admin_api;
use ambis_router::config_store::JsonConfigStore;
use ambis_router::Components;
use ambis_router::Snapshot;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

fn temp_path(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ambis-parity-{tag}-{}-{nanos}.json",
        std::process::id()
    ))
}

async fn spawn(snap: Snapshot) -> String {
    let config_path = temp_path("config");
    std::fs::write(&config_path, serde_json::to_string(&snap).unwrap()).unwrap();

    let store = Arc::new(JsonConfigStore::new(config_path, PathBuf::new()));
    let components = Components::with_config(store, temp_path("usage"));
    let app = admin_api::router().with_state(Arc::new(components));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

fn base_snapshot() -> Snapshot {
    let mut snap = Snapshot::default();
    snap.settings.apply(&json!({
        "password": "hash-dari-db",
        "oidcIssuer": "https://id.example.com",
        "requireLogin": false,
        "tunnelDashboardAccess": true,
        "tunnelUrl": "https://t.example.com",
        "tailscaleUrl": "https://ts.example.com",
    }));
    snap
}

#[tokio::test]
async fn settings_get_patch_and_require_login() {
    let base = spawn(base_snapshot()).await;
    let client = reqwest::Client::new();

    let res = client.get(format!("{base}/settings")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("cache-control")
            .unwrap()
            .to_str()
            .unwrap(),
        "no-store"
    );
    let view: Value = res.json().await.unwrap();
    assert_eq!(view["enableRequestLogs"], json!(true));
    assert_eq!(view["enableTranslator"], json!(false));
    assert_eq!(view["hasPassword"], json!(true));
    assert_eq!(view["oidcConfigured"], json!(true));
    assert!(view.get("requireApiKey").is_some());

    let patched: Value = client
        .patch(format!("{base}/settings"))
        .json(&json!({
            "requireApiKey": false,
            "password": "should-be-discarded",
            "mitmSudoEncrypted": "also-discarded",
            "currentPassword": "hash-dari-db",
            "newPassword": "new-secret",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["requireApiKey"], json!(false));
    assert_eq!(patched["hasPassword"], json!(true));
    // Password tersimpan sebagai hash dan tidak pernah ikut di respons.
    assert!(patched.get("password").is_none());
    let wrong = client
        .patch(format!("{base}/settings"))
        .json(&json!({ "currentPassword": "salah", "newPassword": "x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    assert!(patched.get("mitmSudoEncrypted").is_none());

    let require: Value = client
        .get(format!("{base}/settings/require-login"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        require,
        json!({
            "requireLogin": false,
            "tunnelDashboardAccess": true,
            "tunnelUrl": "https://t.example.com",
            "tailscaleUrl": "https://ts.example.com",
        })
    );
}

#[tokio::test]
async fn database_export_then_import() {
    let snap: Snapshot = serde_json::from_value(json!({
        "settings": { "require_api_key": true },
        "connections": [{
            "id": "c1", "provider": "openai", "authType": "apiKey",
            "data": { "apiKey": "sk-test" }
        }],
        "nodes": [{ "id": "openai", "name": "OpenAI" }],
        "api_keys": [{ "id": "k1", "key": "abc", "isActive": true }],
        "combos": [{ "id": "cb1", "name": "fast", "models": ["gpt-4o-mini"] }],
        "aliases": { "fast": "gpt-4o-mini" },
        "pricing": { "gpt-4o-mini": 0.15 },
        "custom_models": [{ "id": "custom1" }],
        "mitm_alias": { "a": "b" },
        "proxy_pools": [{ "id": "p1" }],
        "usageHistory": [{ "id": "u1" }],
        "requestDetails": [{ "id": "r1" }],
    }))
    .unwrap();
    let base = spawn(snap).await;
    let client = reqwest::Client::new();

    let exported: Value = client
        .get(format!("{base}/settings/database"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut keys: Vec<&str> = exported
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "apiKeys",
            "combos",
            "customModels",
            "mitmAlias",
            "modelAliases",
            "pricing",
            "providerConnections",
            "providerNodes",
            "proxyPools",
            "settings",
        ]
    );
    assert_eq!(exported["providerConnections"][0]["id"], json!("c1"));
    assert_eq!(exported["modelAliases"]["fast"], json!("gpt-4o-mini"));
    assert_eq!(exported["apiKeys"][0]["key"], json!("abc"));

    let mut replacement = exported.clone();
    replacement["providerConnections"] = json!([]);
    replacement["modelAliases"] = json!({ "fast": "gpt-4o" });
    replacement["settings"]["requireApiKey"] = json!(false);
    let res = client
        .post(format!("{base}/settings/database"))
        .json(&replacement)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.json::<Value>().await.unwrap(),
        json!({ "success": true })
    );

    let again: Value = client
        .get(format!("{base}/settings/database"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(again["providerConnections"], json!([]));
    assert_eq!(again["modelAliases"]["fast"], json!("gpt-4o"));
    assert_eq!(again["settings"]["requireApiKey"], json!(false));
}

#[tokio::test]
async fn usage_stats_chart_logs_and_request_details() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let snap: Snapshot = serde_json::from_value(json!({
        "settings": {},
        "usageHistory": [
            {
                "id": "u1", "timestamp": now, "provider": "openai", "model": "gpt-4o",
                "connectionId": "c1", "apiKey": "k1", "endpoint": "/v1/chat/completions",
                "promptTokens": 100, "completionTokens": 50, "cachedTokens": 10,
                "cost": 0.01, "status": 200
            },
            {
                "id": "u2", "timestamp": now - 1000, "provider": "anthropic", "model": "claude",
                "connectionId": "c2", "apiKey": "k2", "endpoint": "/v1/messages",
                "promptTokens": 20, "completionTokens": 5, "cost": 0.02, "status": 500
            },
            {
                "id": "u3", "timestamp": now - 3 * 86_400_000, "provider": "openai",
                "model": "gpt-4o-mini", "connectionId": "c1", "apiKey": "k1",
                "endpoint": "/v1/chat/completions", "promptTokens": 30,
                "completionTokens": 5, "cost": 0.03, "status": 200
            }
        ],
        "nodes": [{ "id": "openai", "name": "OpenAI" }],
        "requestDetails": [
            {
                "id": "d1", "timestamp": now, "provider": "openai", "model": "gpt-4o",
                "connectionId": "c1", "status": 200,
                "request": { "secret": "x" }, "providerRequest": { "secret": "y" },
                "providerResponse": { "secret": "z" }, "response": { "secret": "w" }
            },
            {
                "id": "d2", "timestamp": now - 1000, "provider": "anthropic", "model": "claude",
                "connectionId": "c2", "status": 500, "request": { "secret": "x" }
            }
        ],
    }))
    .unwrap();
    let base = spawn(snap).await;
    let client = reqwest::Client::new();

    let stats: Value = client
        .get(format!("{base}/usage/stats?period=all"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stats["totalRequests"], json!(3));
    assert_eq!(stats["totalPromptTokens"], json!(150));
    assert_eq!(stats["totalCompletionTokens"], json!(60));
    assert_eq!(stats["totalCachedTokens"], json!(10));
    assert!((stats["totalCost"].as_f64().unwrap() - 0.06).abs() < 1e-9);
    assert_eq!(stats["byProvider"]["openai"]["requests"], json!(2));
    assert_eq!(stats["errorProvider"]["anthropic"], json!(1));
    assert!(stats["last10Minutes"].as_u64().unwrap() >= 2);
    assert_eq!(stats["pending"], json!(0));
    assert_eq!(stats["activeRequests"], json!(0));
    assert_eq!(stats["recentRequests"].as_array().unwrap().len(), 3);

    let chart: Value = client
        .get(format!("{base}/usage/chart?period=all"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let chart = chart.as_array().unwrap();
    assert!(!chart.is_empty());
    let requests: u64 = chart
        .iter()
        .map(|bucket| bucket["requests"].as_u64().unwrap())
        .sum();
    assert_eq!(requests, 3);
    assert!(chart[0].get("label").is_some());
    assert!(chart[0].get("tokens").is_some());
    assert!(chart[0].get("cost").is_some());

    let logs: Vec<String> = client
        .get(format!("{base}/usage/logs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(logs.len(), 3);
    assert!(logs
        .iter()
        .any(|line| line.contains("gpt-4o | OPENAI | c1 | 100 | 50 | 200")));
    let request_logs: Vec<String> = client
        .get(format!("{base}/usage/request-logs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(request_logs, logs);

    let providers: Value = client
        .get(format!("{base}/usage/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(providers["providers"]
        .as_array()
        .unwrap()
        .contains(&json!({ "id": "openai", "name": "OpenAI" })));

    let details: Value = client
        .get(format!(
            "{base}/usage/request-details?page=1&pageSize=1&provider=openai"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(details["details"].as_array().unwrap().len(), 1);
    assert_eq!(
        details["details"][0]["request"],
        json!({ "redacted": true })
    );
    assert_eq!(
        details["details"][0]["providerResponse"],
        json!({ "redacted": true })
    );
    assert_eq!(
        details["pagination"],
        json!({
            "page": 1, "pageSize": 1, "totalItems": 1, "totalPages": 1,
            "hasNext": false, "hasPrev": false,
        })
    );

    let history: Value = client
        .get(format!("{base}/usage/history?period=all"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(history["totalRequests"], stats["totalRequests"]);
}

#[tokio::test]
async fn tags_health_version_init_shutdown_and_cors() {
    let base = spawn(Snapshot::default()).await;
    let client = reqwest::Client::new();

    let tags_res = client.get(format!("{base}/tags")).send().await.unwrap();
    assert_eq!(tags_res.status(), StatusCode::OK);
    assert_eq!(
        tags_res
            .headers()
            .get("access-control-allow-origin")
            .unwrap()
            .to_str()
            .unwrap(),
        "*"
    );
    assert_eq!(
        tags_res.json::<Value>().await.unwrap(),
        json!([{ "name": "codellama", "model": "codellama" }])
    );
    let tag_options = client
        .request(reqwest::Method::OPTIONS, format!("{base}/tags"))
        .send()
        .await
        .unwrap();
    assert_eq!(tag_options.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        tag_options
            .headers()
            .get("access-control-allow-origin")
            .unwrap()
            .to_str()
            .unwrap(),
        "*"
    );

    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(health.json::<Value>().await.unwrap(), json!({ "ok": true }));
    let health_options = client
        .request(reqwest::Method::OPTIONS, format!("{base}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health_options.status(), StatusCode::NO_CONTENT);

    assert_eq!(
        client
            .get(format!("{base}/version"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!({
            "currentVersion": "0.1.0",
            "latestVersion": "0.1.0",
            "hasUpdate": false,
        })
    );
    assert_eq!(
        client
            .get(format!("{base}/init"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "Initialized"
    );
    let shutdown = client
        .post(format!("{base}/shutdown"))
        .send()
        .await
        .unwrap();
    assert_eq!(shutdown.status(), StatusCode::OK);
    assert_eq!(
        shutdown.json::<Value>().await.unwrap(),
        json!({ "success": true, "message": "Shutting down..." })
    );
    // Shutdown parity tidak boleh menghentikan server.
    assert_eq!(
        client
            .get(format!("{base}/version"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
}
