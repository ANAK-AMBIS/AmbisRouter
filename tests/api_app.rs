//! Pembaruan lewat API, terhadap tempat rilis tiruan.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ambis_release::{generate_key, sign, Asset, Manifest};
use ambis_router::database::Database;
use ambis_router::update::{Source, Updater, VERSION};
use ambis_router::{admin_api, Components};
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use axum::Router;
use serde_json::{json, Value};

type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

const TARGET: &str = "uji-x86_64";
const NAME: &str = "ambis-router-uji-x86_64";

struct App {
    base: String,
    files: Files,
    key: String,
    dir: PathBuf,
    stops: tokio::sync::mpsc::UnboundedReceiver<ambis_router::update::Stop>,
}

async fn listen(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    base
}

async fn app(name: &str, from_release: bool) -> App {
    let files = Files::default();
    let serve = |State(files): State<Files>, uri: Uri| async move {
        match files.lock().unwrap().get(uri.path()) {
            Some(bytes) => bytes.clone().into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    };
    let releases = listen(Router::new().fallback(serve).with_state(files.clone())).await;
    let (secret, public) = generate_key().unwrap();
    let dir = std::env::temp_dir().join(format!("ambis-app-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = from_release.then(|| Source { releases, key: public, target: TARGET.into() });
    let (stop, stops) = tokio::sync::mpsc::unbounded_channel();
    let mut components = Components::with_config(Arc::new(Database::in_memory()));
    components.updater = Some(Arc::new(Updater::new(source, dir.join("ambis-router.exe"), stop, None)));
    let base = listen(admin_api::router().with_state(Arc::new(components))).await;
    App { base, files, key: secret, dir, stops }
}

impl App {
    /// Terbitkan rilis bertanda tangan yang filenya berisi `body`.
    fn publish(&self, version: &str, body: &[u8]) {
        let files = [(TARGET.to_owned(), Asset::of(NAME, body))].into();
        let bytes = serde_json::to_vec(&Manifest { version: version.into(), notes: "catatan".into(), files }).unwrap();
        self.put("/latest/download/update.json.sig", sign(&bytes, &self.key).unwrap().as_bytes());
        self.put("/latest/download/update.json", &bytes);
        self.put(&format!("/download/v{version}/{NAME}"), body);
    }

    fn put(&self, path: &str, bytes: &[u8]) {
        self.files.lock().unwrap().insert(path.into(), bytes.to_vec());
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let response = reqwest::Client::new().post(format!("{}{path}", self.base)).json(&body).send().await.unwrap();
        (response.status(), response.json().await.unwrap())
    }

    async fn check(&self) -> (StatusCode, Value) {
        self.post("/app/update/check", json!({})).await
    }

    fn leftovers(&self) -> usize {
        std::fs::read_dir(&self.dir).unwrap().count()
    }
}

#[tokio::test]
async fn only_newer_signed_releases_are_offered() {
    let app = app("cek", true).await;
    let (status, body) = app.check().await;
    assert_eq!((status, &body["update"]["latest"]), (StatusCode::OK, &Value::Null), "belum ada rilis");

    for old in ["0.0.1", VERSION] {
        app.publish(old, b"isi");
        assert_eq!(app.check().await.1["update"]["latest"], Value::Null, "{old}");
    }

    app.publish("99.0.0", b"isi");
    let body = app.check().await.1;
    assert_eq!(body["update"]["latest"], json!({ "version": "99.0.0", "notes": "catatan", "size": 3 }));
    assert_eq!(body["update"]["current"], VERSION);
    let version: Value = reqwest::get(format!("{}/version", app.base)).await.unwrap().json().await.unwrap();
    assert_eq!((&version["latestVersion"], &version["hasUpdate"]), (&json!("99.0.0"), &json!(true)));

    // Isi diganti tanpa tanda tangan baru.
    app.publish("99.1.0", b"isi");
    let signature = app.files.lock().unwrap()["/latest/download/update.json.sig"].clone();
    app.publish("99.2.0", b"isi");
    app.put("/latest/download/update.json.sig", &signature);
    let (status, body) = app.check().await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("tidak cocok"), "{body}");

    app.files.lock().unwrap().remove("/latest/download/update.json.sig");
    assert!(app.check().await.1["error"].as_str().unwrap().contains("tidak bertanda tangan"));
}

#[tokio::test]
async fn a_bad_download_never_reaches_the_installed_exe() {
    let mut app = app("unduh", true).await;
    app.publish("99.0.0", b"isi yang benar");
    app.check().await;

    let (status, body) = app.post("/app/update/install", json!({ "version": "98.0.0" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "versi yang tidak disetujui: {body}");

    for wrong in [&b"isi yang salah"[..], b"pendek", b"isi yang benar, lalu ditambah"] {
        app.put(&format!("/download/v99.0.0/{NAME}"), wrong);
        let (status, body) = app.post("/app/update/install", json!({ "version": "99.0.0" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].as_str().unwrap().contains("dibuang"), "{body}");
        assert_eq!(app.leftovers(), 0);
    }

    // Sidik jarinya cocok, tetapi bukan program.
    app.put(&format!("/download/v99.0.0/{NAME}"), b"isi yang benar");
    let (status, body) = app.post("/app/update/install", json!({ "version": "99.0.0" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("tidak bisa dijalankan"), "{body}");
    assert_eq!(app.leftovers(), 0);
    assert!(app.stops.try_recv().is_err(), "server tidak boleh diminta berhenti");
}

#[tokio::test]
async fn an_exe_built_from_source_does_not_update_itself() {
    let app = app("sumber", false).await;
    app.publish("99.0.0", b"isi");
    let body: Value = reqwest::get(format!("{}/app", app.base)).await.unwrap().json().await.unwrap();
    assert_eq!((&body["update"]["supported"], &body["autostart"]), (&json!(false), &Value::Null));
    assert_eq!(app.check().await.0, StatusCode::BAD_REQUEST);
}
