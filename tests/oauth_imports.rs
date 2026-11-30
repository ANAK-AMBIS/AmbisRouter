use ambis_router::{config_store::JsonConfigStore, oauth, Components, Snapshot};
use axum::{http::StatusCode, Router};
use base64::Engine;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-oauth-{tag}-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn spawn(tag: &str) -> (String, PathBuf) {
    let config_path = temp_path(tag);
    std::fs::write(&config_path, serde_json::to_string(&Snapshot::default()).unwrap()).unwrap();
    let store = Arc::new(JsonConfigStore::new(config_path.clone(), PathBuf::new()));
    let components = Components::with_config(store, temp_path("usage"));
    // Lead wiring: mod.rs `merge(imports::router())`; test ini pasang route langsung.
    let app: Router = oauth::imports::router().with_state(Arc::new(components));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), config_path)
}

fn persisted(path: &PathBuf) -> Snapshot {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn jwt(email: &str) -> String {
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = enc.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = enc.encode(
        serde_json::to_vec(&json!({
            "email": email,
            "https://api.openai.com/profile": { "email": email },
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-123",
                "chatgpt_plan_type": "plus"
            },
            "exp": 4_102_444_800u64
        }))
        .unwrap(),
    );
    format!("{header}.{payload}.SIGNATURE_SECRET_SHOULD_NOT_ECHO")
}

#[tokio::test]
async fn codex_import_token_extracts_email_from_jwt_claims() {
    let (base, path) = spawn("codex-claims").await;
    let token = jwt("user@example.com");
    let res = reqwest::Client::new()
        .post(format!("{base}/codex/import-token"))
        .json(&json!({ "accessToken": token, "name": "My ChatGPT" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains("SIGNATURE_SECRET_SHOULD_NOT_ECHO"), "token bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["connection"]["email"], json!("user@example.com"));
    assert_eq!(body["connection"]["name"], json!("My ChatGPT"));
    assert_eq!(body["connection"]["workspace"], json!("acct-123"));
    assert_eq!(body["connection"]["plan"], json!("plus"));
    assert_eq!(body["connection"]["authType"], json!("access_token"));
    assert!(body["connection"]["data"].get("accessToken").is_none());

    let snap = persisted(&path);
    let conn = snap
        .connections
        .iter()
        .find(|c| c.provider == "codex")
        .unwrap();
    assert_eq!(conn.data["accessToken"], json!(token));
    assert_eq!(
        conn.data["providerSpecificData"]["chatgptAccountId"],
        json!("acct-123")
    );
    assert_eq!(
        conn.data["providerSpecificData"]["jwtExp"],
        json!(4_102_444_800u64)
    );
}

#[tokio::test]
async fn codex_bulk_import_counts_imported_and_skipped() {
    let (base, _) = spawn("codex-bulk").await;
    let token = jwt("bulk@example.com");
    let body: Value = reqwest::Client::new()
        .post(format!("{base}/codex/bulk-import"))
        .json(&json!([
            { "accessToken": token, "email": "bulk@example.com" },
            { "email": "no-token@example.com" }
        ]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["imported"], json!(1));
    assert_eq!(body["skipped"], json!(1));
    assert_eq!(body["success"], json!(1));
    assert_eq!(body["failed"], json!(1));
    assert_eq!(body["results"][0]["ok"], json!(true));
    assert_eq!(body["results"][1]["ok"], json!(false));
    let raw = body.to_string();
    assert!(!raw.contains("SIGNATURE_SECRET_SHOULD_NOT_ECHO"), "token bocor: {raw}");
}

#[tokio::test]
async fn cursor_import_stores_oauth_connection() {
    let (base, path) = spawn("cursor-import").await;
    let secret = "cursor-access-token-secret";
    let res = reqwest::Client::new()
        .post(format!("{base}/cursor/import"))
        .json(&json!({ "accessToken": secret, "machineId": "machine-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "token bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["connection"]["authType"], json!("oauth"));

    let snap = persisted(&path);
    let conn = snap.connections.iter().find(|c| c.provider == "cursor").unwrap();
    assert_eq!(conn.data["accessToken"], json!(secret));
    assert_eq!(conn.data["providerSpecificData"]["machineId"], json!("machine-1"));
    assert_eq!(conn.data["providerSpecificData"]["authMethod"], json!("imported"));

    let missing = reqwest::Client::new()
        .post(format!("{base}/cursor/import"))
        .json(&json!({ "machineId": "machine-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn kiro_api_key_stores_connection_without_echo() {
    let (base, path) = spawn("kiro-key").await;
    let secret = "kiro-api-key-secret";
    let res = reqwest::Client::new()
        .post(format!("{base}/kiro/api-key"))
        .json(&json!({ "apiKey": secret, "region": "ap-southeast-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "apiKey bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["connection"]["authType"], json!("api_key"));

    let snap = persisted(&path);
    let conn = snap.connections.iter().find(|c| c.provider == "kiro").unwrap();
    assert_eq!(conn.data["accessToken"], json!(secret));
    assert_eq!(
        conn.data["providerSpecificData"]["region"],
        json!("ap-southeast-1")
    );
    assert_eq!(conn.data["providerSpecificData"]["authMethod"], json!("api_key"));
}

#[tokio::test]
async fn gitlab_pat_without_network_still_imports() {
    let (base, path) = spawn("gitlab-pat").await;
    let secret = "glpat-secret-token";
    // Port 1 = connection refused langsung; verifikasi dilewati, import tetap sukses.
    let res = reqwest::Client::new()
        .post(format!("{base}/gitlab/pat"))
        .json(&json!({ "token": secret, "baseUrl": "http://127.0.0.1:1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "PAT bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["verified"], json!(false));

    let snap = persisted(&path);
    let conn = snap.connections.iter().find(|c| c.provider == "gitlab").unwrap();
    assert_eq!(conn.data["accessToken"], json!(secret));
    assert_eq!(
        conn.data["providerSpecificData"]["authKind"],
        json!("personal_access_token")
    );
    assert_eq!(
        conn.data["providerSpecificData"]["baseUrl"],
        json!("http://127.0.0.1:1")
    );
}

#[tokio::test]
async fn iflow_cookie_validates_bxauth_and_hides_secret() {
    let (base, path) = spawn("iflow-cookie").await;
    let client = reqwest::Client::new();
    let bad = client
        .post(format!("{base}/iflow/cookie"))
        .json(&json!({ "cookie": "foo=bar" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let secret = "iflow-cookie-secret-value";
    let res = client
        .post(format!("{base}/iflow/cookie"))
        .json(&json!({ "cookie": format!("BXAuth={secret}; other=x") }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "cookie bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["connection"]["authType"], json!("cookie"));

    let snap = persisted(&path);
    let conn = snap.connections.iter().find(|c| c.provider == "iflow").unwrap();
    assert_eq!(conn.data["cookie"], json!(format!("BXAuth={secret};")));
    assert_eq!(
        conn.data["providerSpecificData"]["cookie"],
        json!(format!("BXAuth={secret};"))
    );
}

#[tokio::test]
async fn xiaomi_api_key_stores_key_and_rejects_bad_format() {
    let (base, path) = spawn("xiaomi-key").await;
    let client = reqwest::Client::new();
    let bad = client
        .post(format!("{base}/xiaomi-mimo/api-key"))
        .json(&json!({ "apiKey": "not-a-key" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let secret = "sk-xiaomi-secret-value";
    let res = client
        .post(format!("{base}/xiaomi-mimo/api-key"))
        .json(&json!({ "apiKey": secret, "uid": "u1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "apiKey bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["validated"], json!(false));
    assert_eq!(body["modelCount"], json!(0));
    assert_eq!(body["connection"]["email"], json!("u1@xiaomi"));
    assert_eq!(body["connection"]["authType"], json!("api_key"));

    let snap = persisted(&path);
    let conn = snap
        .connections
        .iter()
        .find(|c| c.provider == "xiaomi-mimo")
        .unwrap();
    assert_eq!(conn.data["accessToken"], json!(secret));
    assert_eq!(conn.data["providerSpecificData"]["region"], json!("cn"));
    assert_eq!(conn.data["providerSpecificData"]["authMethod"], json!("api_key"));
}

#[tokio::test]
async fn auto_import_endpoints_never_fail_on_missing_local_files() {
    let (base, _) = spawn("auto-missing").await;
    let client = reqwest::Client::new();
    for path in ["cursor/auto-import", "xiaomi-mimo/auto-import"] {
        let res = client.get(format!("{base}/{path}")).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{path} gagal");
        let body: Value = res.json().await.unwrap();
        assert!(body["ok"].is_boolean(), "{path}: {body}");
        if body["ok"] == json!(false) {
            assert!(body["error"].is_string(), "{path}: {body}");
        }
        assert!(body.get("accessToken").is_none(), "{path} bocor token");
        assert!(body.get("apiKey").is_none(), "{path} bocor apiKey");
    }
}
