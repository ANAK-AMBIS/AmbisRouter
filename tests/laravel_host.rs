//! Gateway yang jalan di dalam aplikasi Laravel Rust, persis seperti di `main`.

use ambis_router::{app, router, Components, ConfigStore, Snapshot, WritableConfigStore};
use ambis_router::{database::Database, setup};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

struct Server {
    base: String,
    config: Arc<Database>,
    password: String,
    dir: PathBuf,
}

/// Instalasi baru: folder data kosong, lalu jalur yang sama dengan `main`.
async fn fresh_install() -> Server {
    let dir = std::env::temp_dir().join(format!("ambis-host-{}", ambis_router::secrets::random_text(10)));
    std::env::set_var("JWT_SECRET", "rahasia-khusus-tes-laravel-host");
    let config = Arc::new(Database::in_memory());
    let password = setup::ensure_access(&*config).unwrap().password.unwrap();
    let gateway = router(Components::with_config(config.clone()));

    let app = app::application(gateway, &Database::file(&dir));
    app.boot().await.map_err(|e| format!("{e:?}")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let service = app.into_router();
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    Server { base, config, password, dir }
}

#[tokio::test]
async fn fresh_install_is_closed_until_login() {
    let server = fresh_install().await;
    let base = &server.base;
    let client = reqwest::Client::new();
    let status = |path: &str| {
        let request = client.get(format!("{base}{path}"));
        async move { request.send().await.unwrap().status() }
    };

    assert_eq!(status("/up").await, StatusCode::OK);
    assert_eq!(status("/api/health").await, StatusCode::OK);
    for closed in ["/api/connections", "/api/keys", "/api/settings", "/api/settings/database", "/stats", "/v1/models"] {
        assert_eq!(status(closed).await, StatusCode::UNAUTHORIZED, "{closed}");
    }

    for guess in ["123456", ""] {
        let res = client
            .post(format!("{base}/api/auth/login"))
            .json(&json!({ "password": guess }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let login = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({ "password": server.password }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = login.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_owned();

    // Parameter path harus sampai utuh ke handler meski lewat rute `{*path}` milik Laravel.
    let keys: Value = client
        .get(format!("{base}/api/keys"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = keys[0]["id"].as_str().unwrap();
    assert!(keys[0]["key"].as_str().unwrap().contains("••••"));
    let revealed: Value = client
        .get(format!("{base}/api/keys/{id}/reveal"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = revealed["key"].as_str().unwrap();
    assert_eq!(key, server.config.load().unwrap().api_keys[0].key);

    for (header, value) in [("authorization", format!("Bearer {key}")), ("x-api-key", key.to_owned())] {
        let res = client.get(format!("{base}/v1/models")).header(header, value).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{header}");
    }
    let _ = std::fs::remove_dir_all(&server.dir);
}

#[tokio::test]
async fn foreign_host_and_origin_are_rejected() {
    let server = fresh_install().await;
    let client = reqwest::Client::new();
    let get = |path: &str, header: &'static str, value: &str| {
        let request = client.get(format!("{}{path}", server.base)).header(header, value);
        async move { request.send().await.unwrap() }
    };

    assert_eq!(get("/api/health", "host", "evil.example").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(get("/", "host", "192.168.1.5:20128").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(get("/api/health", "origin", "https://evil.example").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(get("/api/health", "origin", &server.base).await.status(), StatusCode::OK);
    // CORS bawaan Laravel mati: tidak ada izin baca untuk origin lain di /api.
    let res = get("/api/auth/status", "origin", &server.base).await;
    assert!(res.headers().get("access-control-allow-origin").is_none());
    let _ = std::fs::remove_dir_all(&server.dir);
}

#[tokio::test]
async fn body_reaches_the_gateway_unchanged() {
    let server = fresh_install().await;
    // Spasi dan string kosong tidak boleh dirapikan middleware Laravel; body besar tidak ditolak.
    let mut snap: Snapshot = server.config.load().unwrap();
    snap.settings.extra["requireLogin"] = json!(false);
    server.config.save(&snap).unwrap();
    let padding = "x".repeat(3 * 1024 * 1024);
    let client = reqwest::Client::new();
    let res = client
        .post(format!("{}/api/connections", server.base))
        .json(&json!({ "provider": "openai", "name": "  berspasi  ", "data": { "note": "", "padding": padding } }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let saved = server.config.load().unwrap();
    assert_eq!(saved.connections[0].name.as_deref(), Some("  berspasi  "));
    assert_eq!(saved.connections[0].string("note").as_deref(), Some(""));
    assert_eq!(saved.connections[0].string("padding").unwrap().len(), padding.len());
    let _ = std::fs::remove_dir_all(&server.dir);
}

#[tokio::test]
async fn unknown_api_paths_are_404_not_html() {
    let server = fresh_install().await;
    let client = reqwest::Client::new();
    let res = client.get(format!("{}/api/tidak-ada", server.base)).send().await.unwrap();
    assert_ne!(res.status(), StatusCode::OK);
    let page = client.get(format!("{}/", server.base)).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
    assert_eq!(page.headers()["x-frame-options"], "SAMEORIGIN");
    let missing = client.get(format!("{}/assets/tidak-ada.js", server.base)).send().await.unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&server.dir);
}

#[tokio::test]
async fn laravel_queries_the_same_database() {
    // Folder rumah boleh berisi spasi, persen, dan pagar.
    let name = format!("ambis host 100%25 #1 {}", ambis_router::secrets::random_text(10));
    let dir = std::env::temp_dir().join(name);
    let components = Components::open(&dir).unwrap();
    setup::ensure_access(&*components.config).unwrap();
    let config = components.config.clone();
    let app = app::application(router(components), &Database::file(&dir));
    app.boot().await.map_err(|e| format!("{e:?}")).unwrap();

    let keys = app.scope(async || laravel::db::table("apiKeys").count().await).await;
    assert_eq!(keys.map_err(|e| format!("{e:?}")).unwrap(), 1);
    // Koneksi Laravel yang masih terbuka tidak mengunci gateway.
    let mut snap = config.load().unwrap();
    snap.api_keys.clear();
    config.save(&snap).unwrap();
    let keys = app.scope(async || laravel::db::table("apiKeys").count().await).await;
    assert_eq!(keys.map_err(|e| format!("{e:?}")).unwrap(), 0);
    drop((app, config));
    let _ = std::fs::remove_dir_all(&dir);
}
