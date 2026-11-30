use ambis_router::oauth::device;
use ambis_router::{BridgeError, Components, ConfigStore, Snapshot, WritableConfigStore};
use axum::{routing::post, Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

static ENV_LOCK: Mutex<()> = Mutex::new(());
static NEXT: AtomicU64 = AtomicU64::new(0);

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

fn unique(prefix: &str) -> String {
    format!(
        "{prefix}-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn temp_usage_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "ambis-oauth-device-{tag}-{}-{}.jsonl",
        std::process::id(),
        unique("t")
    ))
}

fn jwt_with_email(email: &str) -> String {
    let payload = json!({ "email": email, "sub": "u-1" }).to_string();
    format!(
        "h.{}.s",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload)
    )
}

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn spawn_oauth(store: Arc<MemStore>) -> String {
    let components = Components::with_config(store, temp_usage_path("api"));
    let app = Router::new()
        .nest("/api/oauth", device::router())
        .with_state(Arc::new(components));
    serve(app).await
}

struct GrokMock {
    base: String,
    calls: Arc<AtomicUsize>,
}

async fn spawn_grok(token_reply: Value, expires_in: u64) -> GrokMock {
    let device_code = unique("grok-dev");
    let dev = json!({
        "device_code": device_code,
        "user_code": "GROK-123",
        "verification_uri": "https://x.ai/verify",
        "interval": 1,
        "expires_in": expires_in,
    });
    let calls = Arc::new(AtomicUsize::new(0));

    let device_handler = {
        let dev = dev.clone();
        move || {
            let dev = dev.clone();
            async move { Json(dev) }
        }
    };
    let token_handler = {
        let calls = calls.clone();
        let reply = token_reply.clone();
        move || {
            let calls = calls.clone();
            let reply = reply.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Json(reply)
            }
        }
    };
    let app = Router::new()
        .route("/oauth2/device/code", post(device_handler))
        .route("/oauth2/token", post(token_handler));
    let base = serve(app).await;
    GrokMock { base, calls }
}

struct KiroMock {
    base: String,
    token_calls: Arc<AtomicUsize>,
}

async fn spawn_kiro(token_reply: Value) -> KiroMock {
    let device_code = unique("kiro-dev");
    let token_calls = Arc::new(AtomicUsize::new(0));

    let register_handler = || async {
        Json(json!({
            "clientId": "cid-test",
            "clientSecret": "secret-test",
        }))
    };
    let device_handler = {
        let device_code = device_code.clone();
        move || {
            let device_code = device_code.clone();
            async move {
                Json(json!({
                    "deviceCode": device_code,
                    "userCode": "KIRO-456",
                    "verificationUri": "https://verify.example.com",
                    "verificationUriComplete": "https://verify.example.com/?code=KIRO-456",
                    "interval": 5,
                    "expiresIn": 600,
                }))
            }
        }
    };
    let token_handler = {
        let token_calls = token_calls.clone();
        let reply = token_reply.clone();
        move || {
            let token_calls = token_calls.clone();
            let reply = reply.clone();
            async move {
                token_calls.fetch_add(1, Ordering::SeqCst);
                Json(reply)
            }
        }
    };
    let app = Router::new()
        .route("/client/register", post(register_handler))
        .route("/device_authorization", post(device_handler))
        .route("/token", post(token_handler));
    let base = serve(app).await;
    KiroMock {
        base,
        token_calls,
    }
}

#[tokio::test]
async fn grok_device_code_and_poll_success() {
    let _guard = ENV_LOCK.lock().unwrap();
    let mock = spawn_grok(
        json!({
            "access_token": "gtok-test",
            "refresh_token": "grtok-test",
            "id_token": jwt_with_email("grok@example.com"),
            "expires_in": 3600,
            "scope": "openid grok-cli:access",
        }),
        600,
    )
    .await;
    std::env::set_var("OAUTH_GROK_BASE_URL", &mock.base);
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let dev: Value = client
        .post(format!("{base}/api/oauth/grok-cli/device-code"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dev["verificationUri"], "https://x.ai/verify");
    assert_eq!(dev["userCode"], "GROK-123");
    assert_eq!(dev["interval"], 1);
    assert_eq!(dev["expiresIn"], 600);
    let device_code = dev["deviceCode"].as_str().unwrap().to_owned();

    let poll: Value = client
        .post(format!("{base}/api/oauth/grok-cli/poll"))
        .json(&json!({ "deviceCode": device_code }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(poll["status"], "success");
    let conn = &poll["connection"];
    assert_eq!(conn["provider"], "grok-cli");
    assert_eq!(conn["auth_type"], "oauth");
    assert_eq!(conn["email"], "grok@example.com");
    assert!(conn.get("accessToken").is_none());
    assert!(conn["data"].get("accessToken").is_none());
    assert!(conn["data"]["providerSpecificData"].get("idToken").is_none());

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    assert_eq!(
        snap.connections[0].string("accessToken").as_deref(),
        Some("gtok-test")
    );
    assert!(snap.connections[0].string("expiresAt").is_some());
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    std::env::remove_var("OAUTH_GROK_BASE_URL");
}

#[tokio::test]
async fn grok_poll_pending_then_expired() {
    let _guard = ENV_LOCK.lock().unwrap();
    let mock = spawn_grok(json!({ "error": "authorization_pending" }), 1).await;
    std::env::set_var("OAUTH_GROK_BASE_URL", &mock.base);
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let dev: Value = client
        .get(format!("{base}/api/oauth/grok-cli/device-code"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let device_code = dev["deviceCode"].as_str().unwrap().to_owned();

    let pending: Value = client
        .post(format!("{base}/api/oauth/grok-cli/poll"))
        .json(&json!({ "deviceCode": device_code }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pending, json!({ "status": "pending", "interval": 1 }));

    tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
    let expired = client
        .post(format!("{base}/api/oauth/grok-cli/poll"))
        .json(&json!({ "deviceCode": device_code }))
        .send()
        .await
        .unwrap();
    assert_eq!(expired.status(), 400);
    assert_eq!(
        expired.json::<Value>().await.unwrap(),
        json!({ "error": "device code expired" })
    );

    let gone = client
        .post(format!("{base}/api/oauth/grok-cli/poll"))
        .json(&json!({ "deviceCode": device_code }))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), 400);
    assert_eq!(
        gone.json::<Value>().await.unwrap(),
        json!({ "error": "no pending device code" })
    );
    // Poll yang expired/hilang tidak boleh memanggil upstream.
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    assert!(store.load().unwrap().connections.is_empty());
    std::env::remove_var("OAUTH_GROK_BASE_URL");
}

#[tokio::test]
async fn kiro_device_code_and_poll_success() {
    let _guard = ENV_LOCK.lock().unwrap();
    let mock = spawn_kiro(json!({
        "accessToken": "ktok-test",
        "refreshToken": "krtok-test",
        "expiresIn": 3600,
        "profileArn": "arn:aws:sso:::profile/ssoins-123/profile-9",
    }))
    .await;
    std::env::set_var("OAUTH_KIRO_BASE_URL", &mock.base);
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let client = reqwest::Client::new();

    let dev: Value = client
        .get(format!(
            "{base}/api/oauth/kiro/device-code?region=us-east-1&auth_method=idc"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dev["userCode"], "KIRO-456");
    assert_eq!(dev["verificationUri"], "https://verify.example.com");
    assert_eq!(dev["interval"], 5);
    assert_eq!(dev["expiresIn"], 600);
    let device_code = dev["deviceCode"].as_str().unwrap().to_owned();

    let poll: Value = client
        .post(format!("{base}/api/oauth/kiro/poll"))
        .json(&json!({ "deviceCode": device_code }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(poll["status"], "success");
    let conn = &poll["connection"];
    assert_eq!(conn["provider"], "kiro");
    assert_eq!(conn["auth_type"], "oauth");
    let psd = &conn["data"]["providerSpecificData"];
    assert_eq!(
        psd["profileArn"],
        "arn:aws:sso:::profile/ssoins-123/profile-9"
    );
    assert_eq!(psd["region"], "us-east-1");
    assert_eq!(psd["authMethod"], "idc");
    assert!(psd.get("clientSecret").is_none());
    assert!(conn["data"].get("accessToken").is_none());

    let snap = store.load().unwrap();
    assert_eq!(snap.connections.len(), 1);
    assert_eq!(
        snap.connections[0].string("accessToken").as_deref(),
        Some("ktok-test")
    );
    let stored_psd = snap.connections[0]
        .object("providerSpecificData")
        .and_then(|psd| psd.get("clientSecret"))
        .and_then(Value::as_str);
    assert_eq!(stored_psd, Some("secret-test"));
    assert_eq!(mock.token_calls.load(Ordering::SeqCst), 1);
    std::env::remove_var("OAUTH_KIRO_BASE_URL");
}

#[tokio::test]
async fn poll_without_pending_device_code_is_400() {
    let _guard = ENV_LOCK.lock().unwrap();
    let store = Arc::new(MemStore(Mutex::new(Snapshot::default())));
    let base = spawn_oauth(store.clone()).await;
    let res = reqwest::Client::new()
        .post(format!("{base}/api/oauth/grok-cli/poll"))
        .json(&json!({ "deviceCode": "never-issued" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    assert_eq!(
        res.json::<Value>().await.unwrap(),
        json!({ "error": "no pending device code" })
    );
    assert!(store.load().unwrap().connections.is_empty());
}
