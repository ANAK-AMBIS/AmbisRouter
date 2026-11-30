use ambis_router::config_store::JsonConfigStore;
use ambis_router::router;
use ambis_router::Components;
use axum::http::StatusCode;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

#[tokio::test]
async fn admin_api_requires_basic_auth_but_gateway_does_not() {
    std::env::set_var("ADMIN_PASSWORD", "rahasia-test");

    let temp = std::env::temp_dir();
    let tag = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let config: Arc<_> = Arc::new(JsonConfigStore::new(
        temp.join(format!("ambis-auth-{tag}.json")),
        PathBuf::new(),
    ));
    let components = Components::with_config(config, temp.join(format!("ambis-auth-{tag}.jsonl")));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(components);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    let denied = client
        .get(format!("{base}/api/settings"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

    let allowed = client
        .get(format!("{base}/api/settings"))
        .basic_auth("admin", Some("rahasia-test"))
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);

    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    std::env::remove_var("ADMIN_PASSWORD");
}
