use ambis_router::admin_api;
use ambis_router::config_store::JsonConfigStore;
use ambis_router::dashboard_auth;
use ambis_router::{Components, Snapshot};
use axum::http::header::SET_COOKIE;
use axum::middleware;
use axum::routing::{get, post};
use axum::Router;
use base64::Engine;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

const TEST_SECRET: &str = "dashboard-auth-test-secret-not-for-production";

fn secret() {
    // Semua test pakai secret sama: aman walau test berjalan paralel.
    std::env::set_var("JWT_SECRET", TEST_SECRET);
}

fn claims(exp: i64) -> Value {
    json!({ "authenticated": true, "sub": "dashboard", "iat": exp - 60, "exp": exp })
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn jwt_secret_uses_env() {
    secret();
    assert_eq!(dashboard_auth::jwt_secret(), TEST_SECRET.as_bytes());
}

#[test]
fn sign_then_verify_round_trip() {
    secret();
    let expected = claims(now() + 3600);
    let token = dashboard_auth::sign_jwt(&expected).unwrap();
    assert_eq!(token.split('.').count(), 3);
    assert_eq!(dashboard_auth::verify_jwt(&token).unwrap(), expected);
}

#[test]
fn tampered_token_rejected() {
    secret();
    let token = dashboard_auth::sign_jwt(&claims(now() + 3600)).unwrap();
    let mut parts: Vec<String> = token.split('.').map(str::to_owned).collect();
    let last = parts[2].pop().unwrap();
    parts[2].push(if last == 'A' { 'B' } else { 'A' });
    assert!(dashboard_auth::verify_jwt(&parts.join(".")).is_err());

    // Payload diubah tanpa tanda tangan baru juga ditolak.
    let mut parts: Vec<String> = token.split('.').map(str::to_owned).collect();
    parts[1] = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(&claims(now() + 7200)).unwrap());
    assert!(dashboard_auth::verify_jwt(&parts.join(".")).is_err());
}

#[test]
fn expired_token_rejected() {
    secret();
    let token = dashboard_auth::sign_jwt(&claims(now() - 1)).unwrap();
    assert!(dashboard_auth::verify_jwt(&token).is_err());
}

#[test]
fn token_without_authenticated_claim_rejected() {
    secret();
    let token = dashboard_auth::sign_jwt(&json!({ "exp": now() + 3600 })).unwrap();
    assert!(dashboard_auth::verify_jwt(&token).is_err());
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ambis-dashboard-auth-{tag}-{}-{}",
        std::process::id(),
        now()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn token_cookie(response: &reqwest::Response) -> String {
    response
        .headers()
        .get(SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn dashboard_login_logout_reset_and_middleware() {
    secret();
    std::env::remove_var("INITIAL_PASSWORD");
    let dir = temp_dir("flow");
    let config_path = dir.join("ambis-config.json");
    let mut snap = Snapshot::default();
    snap.settings.apply(&json!({ "requireLogin": true }));
    std::fs::write(&config_path, serde_json::to_string(&snap).unwrap()).unwrap();
    // Middleware baca config lewat data_dir(); handler pakai store path yang sama.
    std::env::set_var("DATA_DIR", &dir);

    let store = Arc::new(JsonConfigStore::new(config_path.clone(), PathBuf::new()));
    let components = Arc::new(Components::with_config(store, dir.join("usage.jsonl")));
    // Spal dengan wiring produksi: router di-nest di `/api`, middleware ada di dalamnya.
    let api = Router::new()
        .route("/auth/status", get(dashboard_auth::status))
        .route("/auth/login", post(dashboard_auth::login))
        .route("/auth/logout", post(dashboard_auth::logout))
        .route(
            "/auth/reset-password",
            post(dashboard_auth::reset_password),
        )
        .route("/settings", get(admin_api::settings::get))
        .layer(middleware::from_fn(dashboard_auth::require_dashboard_auth));
    let app = Router::new().nest("/api", api).with_state(components);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();

    // Status publik; requireLogin aktif, password belum diset (default berlaku).
    let status: Value = client
        .get(format!("{base}/api/auth/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        status,
        json!({
            "authenticated": false,
            "requireLogin": true,
            "hasPassword": false,
            "authMode": "password",
            "oidcConfigured": false,
        })
    );

    // /api/settings ditutup tanpa token.
    let denied = client
        .get(format!("{base}/api/settings"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);
    assert_eq!(denied.json::<Value>().await.unwrap(), json!({ "error": "unauthorized" }));

    let wrong = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({ "password": "salah" }))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    assert_eq!(wrong.json::<Value>().await.unwrap(), json!({ "error": "Invalid password" }));

    let login = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({ "password": "123456" }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 200);
    let set_cookie = login
        .headers()
        .get(SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let cookie = token_cookie(&login);
    assert_eq!(login.json::<Value>().await.unwrap(), json!({ "success": true }));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Path=/"));
    assert!(set_cookie.contains("Max-Age=86400"));
    let token = cookie.trim_start_matches("auth_token=");

    let allowed = client
        .get(format!("{base}/api/settings"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), 200);

    // Bearer dan x-9r-cli-token diterima middleware.
    for (header, value) in [
        ("authorization", format!("Bearer {token}")),
        ("x-9r-cli-token", token.to_owned()),
    ] {
        let res = client
            .get(format!("{base}/api/settings"))
            .header(header, value)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }

    let status: Value = client
        .get(format!("{base}/api/auth/status"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["hasPassword"], false);

    let reset = client
        .post(format!("{base}/api/auth/reset-password"))
        .header("cookie", &cookie)
        .json(&json!({
            "currentPassword": "123456",
            "newPassword": "rahasia-baru-123",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reset.status(), 200);
    let reset_cookie = token_cookie(&reset);
    let reset_header = reset
        .headers()
        .get(SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(reset.json::<Value>().await.unwrap(), json!({ "success": true }));
    assert_eq!(reset_cookie, "auth_token=");
    assert!(reset_header.contains("Max-Age=0"));

    let persisted: Snapshot =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    let hash = persisted.settings.extra["password"].as_str().unwrap();
    assert!(hash.starts_with("$2"));
    assert!(bcrypt::verify("rahasia-baru-123", hash).unwrap());
    assert_eq!(persisted.settings.extra["requireLogin"], true);

    // Cookie lama mati setelah password berubah.
    let stale = client
        .get(format!("{base}/api/settings"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 401);

    let old_login = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({ "password": "123456" }))
        .send()
        .await
        .unwrap();
    assert_eq!(old_login.status(), 401);

    let new_login = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({ "password": "rahasia-baru-123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(new_login.status(), 200);
    let fresh_cookie = token_cookie(&new_login);

    let status: Value = client
        .get(format!("{base}/api/auth/status"))
        .header("cookie", &fresh_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["hasPassword"], true);

    let logout = client
        .post(format!("{base}/api/auth/logout"))
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), 200);
    let cleared = token_cookie(&logout);
    assert_eq!(cleared, "auth_token=");
    assert_eq!(logout.json::<Value>().await.unwrap(), json!({ "success": true }));

    let after_logout = client
        .get(format!("{base}/api/settings"))
        .header("cookie", &cleared)
        .send()
        .await
        .unwrap();
    assert_eq!(after_logout.status(), 401);
}
