use ambis_router::{config_store::JsonConfigStore, oauth, Components, Snapshot};
use axum::{http::StatusCode, routing::get, Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-oauth-web-{tag}-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

async fn listen(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn spawn(tag: &str) -> (String, PathBuf) {
    let config_path = temp_path(tag);
    std::fs::write(&config_path, serde_json::to_string(&Snapshot::default()).unwrap()).unwrap();
    let store = Arc::new(JsonConfigStore::new(config_path.clone(), PathBuf::new()));
    let components = Components::with_config(store, temp_path("usage"));
    // Lead wiring: mod.rs `merge(web::router())`; test ini pasang route langsung.
    let app: Router = oauth::web::router().with_state(Arc::new(components));
    (listen(app).await, config_path)
}

fn persisted(path: &PathBuf) -> Snapshot {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn jwt(email: &str) -> String {
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = enc.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = enc.encode(serde_json::to_vec(&json!({ "email": email })).unwrap());
    format!("{header}.{payload}.SIGNATURE_SECRET_SHOULD_NOT_ECHO")
}

#[tokio::test]
async fn chatgpt_web_import_verifies_mock_and_hides_cookie() {
    let mock = listen(Router::new().route(
        "/api/auth/session",
        get(|| async { Json(json!({ "user": { "email": "chatgpt@example.com" } })) }),
    ))
    .await;
    std::env::set_var("OAUTH_CHATGPT_WEB_BASE_URL", &mock);

    let (base, path) = spawn("chatgpt").await;
    let secret = "SUPER_SECRET_SESSION";
    let res = reqwest::Client::new()
        .post(format!("{base}/chatgpt-web/import"))
        .json(&json!({
            "cookie": format!("__Secure-next-auth.session-token={secret}; other=x")
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "cookie bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], json!(true));
    assert_eq!(body["verified"], json!(true));
    assert_eq!(body["connection"]["email"], json!("chatgpt@example.com"));
    assert_eq!(body["connection"]["authType"], json!("cookie"));
    assert!(body["connection"]["data"].get("cookie").is_none());
    assert!(body["connection"]["data"]["providerSpecificData"]
        .get("cookie")
        .is_none());

    let snap = persisted(&path);
    let conn = snap
        .connections
        .iter()
        .find(|c| c.provider == "chatgpt-web")
        .unwrap();
    assert_eq!(
        conn.data["cookie"],
        json!(format!("__Secure-next-auth.session-token={secret};"))
    );
    assert_eq!(
        conn.data["providerSpecificData"]["cookieName"],
        json!("__Secure-next-auth.session-token")
    );
}

#[tokio::test]
async fn chatgpt_web_import_rejects_cookie_without_session_token() {
    let (base, _) = spawn("chatgpt-bad").await;
    let res = reqwest::Client::new()
        .post(format!("{base}/chatgpt-web/import"))
        .json(&json!({ "cookie": "foo=bar" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert!(body["error"].is_string());
}

#[tokio::test]
async fn gemini_web_import_verifies_mock_and_hides_cookie() {
    let mock = listen(Router::new().route(
        "/app",
        get(|| async { r#"<html>"SNlM0e":"NONEMPTY"</html>"# }),
    ))
    .await;
    std::env::set_var("OAUTH_GEMINI_WEB_BASE_URL", &mock);

    let (base, path) = spawn("gemini").await;
    let secret = "SECRET_PSID";
    let res = reqwest::Client::new()
        .post(format!("{base}/gemini-web/import"))
        .json(&json!({
            "cookie": format!("__Secure-1PSID={secret}; __Secure-1PSIDTS=rotate;")
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(secret), "PSID bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], json!(true));
    assert_eq!(body["verified"], json!(true));
    assert_eq!(body["connection"]["name"], json!("Gemini Web"));
    assert_eq!(body["connection"]["authType"], json!("cookie"));
    assert!(body["connection"]["data"].get("cookie").is_none());

    let snap = persisted(&path);
    let conn = snap
        .connections
        .iter()
        .find(|c| c.provider == "gemini-web")
        .unwrap();
    assert_eq!(
        conn.data["cookie"],
        json!("__Secure-1PSID=SECRET_PSID; __Secure-1PSIDTS=rotate;")
    );
    assert_eq!(
        conn.data["providerSpecificData"]["cookieName"],
        json!("__Secure-1PSID")
    );
}

#[tokio::test]
async fn gemini_web_import_rejects_missing_psid() {
    let (base, _) = spawn("gemini-bad").await;
    let res = reqwest::Client::new()
        .post(format!("{base}/gemini-web/import"))
        .json(&json!({ "cookie": "__Secure-1PSIDTS=only-ts" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert!(body["error"].is_string());
}

#[tokio::test]
async fn antigravity_import_verifies_mock_and_hides_tokens() {
    let mock = listen(Router::new().route(
        "/oauth2/v1/userinfo",
        get(|| async { Json(json!({ "email": "gravity@example.com" })) }),
    ))
    .await;
    std::env::set_var("OAUTH_ANTIGRAVITY_BASE_URL", &mock);

    let (base, path) = spawn("antigravity").await;
    let access = "ANTIGRAVITY_ACCESS_SECRET";
    let refresh = "ANTIGRAVITY_REFRESH_SECRET";
    let id_token = jwt("claim@example.com");
    let res = reqwest::Client::new()
        .post(format!("{base}/antigravity/import"))
        .json(&json!({
            "accessToken": access,
            "refreshToken": refresh,
            "idToken": id_token,
            "projectId": "proj-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw = res.text().await.unwrap();
    assert!(!raw.contains(access), "accessToken bocor: {raw}");
    assert!(!raw.contains(refresh), "refreshToken bocor: {raw}");
    assert!(!raw.contains("SIGNATURE_SECRET_SHOULD_NOT_ECHO"), "idToken bocor: {raw}");
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["success"], json!(true));
    assert_eq!(body["verified"], json!(true));
    assert_eq!(body["connection"]["email"], json!("gravity@example.com"));
    assert_eq!(body["connection"]["authType"], json!("oauth"));
    assert!(body["connection"]["data"].get("accessToken").is_none());
    assert!(body["connection"]["data"].get("refreshToken").is_none());
    assert!(body["connection"]["data"]["providerSpecificData"]
        .get("idToken")
        .is_none());

    let snap = persisted(&path);
    let conn = snap
        .connections
        .iter()
        .find(|c| c.provider == "antigravity")
        .unwrap();
    assert_eq!(conn.data["accessToken"], json!(access));
    assert_eq!(conn.data["refreshToken"], json!(refresh));
    assert_eq!(
        conn.data["providerSpecificData"]["projectId"],
        json!("proj-1")
    );
    assert_eq!(
        conn.data["providerSpecificData"]["idToken"],
        json!(id_token)
    );
}

#[tokio::test]
async fn antigravity_import_rejects_missing_access_token() {
    let (base, _) = spawn("antigravity-bad").await;
    let res = reqwest::Client::new()
        .post(format!("{base}/antigravity/import"))
        .json(&json!({ "refreshToken": "only-refresh" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert!(body["error"].is_string());
}
