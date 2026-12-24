//! Data provider bertanda tangan: diunduh, dipakai, disimpan, dan dibaca lagi setelah restart.
//! Datanya berlaku untuk seluruh proses, jadi semuanya satu test berurutan.

use std::path::Path;
use std::sync::{Arc, Mutex};

use ambis_engine::{capabilities, pricing, Registry};
use ambis_release::{data_bundle, generate_key, seal_data, DATA_FILE};
use ambis_router::provider_data::{ProviderData, Source};
use ambis_shared::providers;
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Router};
use serde_json::{json, Value};

type Hosted = Arc<Mutex<Option<Vec<u8>>>>;

async fn host(file: Hosted) -> String {
    let serve = |State(file): State<Hosted>| async move {
        match file.lock().unwrap().clone() {
            Some(bytes) => bytes.into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    };
    let app = Router::new().route("/data", get(serve)).with_state(file);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/data")
}

fn bundle(revision: u64, change: impl Fn(&mut Value)) -> Vec<u8> {
    let mut data: Value = serde_json::from_slice(&data_bundle(Path::new(".")).unwrap()).unwrap();
    data["info"]["revision"] = json!(revision);
    change(&mut data);
    serde_json::to_vec(&data).unwrap()
}

fn new_provider(data: &mut Value) {
    let mut provider = data["registry"]["providers"][0].clone();
    for (key, value) in [("id", json!("baru-ai")), ("alias", json!("baru")), ("aliases", json!([])), ("uiAlias", json!("baru"))] {
        provider[key] = value;
    }
    data["registry"]["providers"].as_array_mut().unwrap().push(provider);
    data["models"]["baru"] = json!(["model-baru"]);
    data["pricing"]["models"]["model-baru"] = json!([1.0, 2.0, 0.5, 1.5]);
    data["capabilities"]["models"]["model-baru"] = json!({ "contextWindow": 123456 });
    let mut preset = data["catalog"]["presets"][0].clone();
    (preset["id"], preset["alias"]) = (json!("baru-ai"), json!("baru"));
    data["catalog"]["presets"].as_array_mut().unwrap().push(preset);
    data["catalog"]["models"]["baru"] = json!([{ "id": "model-baru", "name": "Model Baru" }]);
}

#[tokio::test]
async fn newer_signed_data_is_used_at_once_and_survives_a_restart() {
    let dir = std::env::temp_dir().join(format!("ambis-data-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let hosted = Hosted::default();
    let (secret, public) = generate_key().unwrap();
    let source = Source { url: host(hosted.clone()).await, key: public };
    let publish = |bytes: &[u8]| *hosted.lock().unwrap() = Some(seal_data(bytes, &secret).unwrap());
    let open = || ProviderData::open(Some(source.clone()), &dir);
    let revision = |data: &ProviderData| data.status()["revision"].as_u64().unwrap();

    let data = open();
    let built_in = revision(&data);
    assert!(!data.check().await.unwrap(), "belum ada yang diterbitkan");
    publish(&bundle(built_in, new_provider));
    assert!(!data.check().await.unwrap(), "revisi yang sama");
    publish(&bundle(built_in - 1, new_provider));
    assert!(!data.check().await.unwrap(), "revisi lama");

    // Yang tidak sah tidak mengubah apa pun.
    let next = built_in + 1;
    let mut forged = seal_data(&bundle(next, new_provider), &secret).unwrap();
    let last = forged.len() - 1;
    forged[last] = b' ';
    *hosted.lock().unwrap() = Some(forged);
    assert!(data.check().await.unwrap_err().contains("tanda tangan"));
    publish(&bundle(next, |data| {
        new_provider(data);
        data["info"]["minVersion"] = json!("999.0.0");
    }));
    assert!(data.check().await.unwrap_err().contains("butuh AmbisRouter 999.0.0"));
    publish(&bundle(next, |data| {
        new_provider(data);
        data["pricing"] = json!([]);
    }));
    assert!(data.check().await.is_err());
    assert!(data.status()["error"].is_string());
    assert_eq!(revision(&data), built_in);
    assert!(Registry::global().get("baru-ai").is_none() && providers::get("baru-ai").is_none());
    assert!(!dir.join(DATA_FILE).exists());

    publish(&bundle(next, new_provider));
    assert!(data.check().await.unwrap());
    assert_eq!((revision(&data), &data.status()["error"]), (next, &Value::Null));
    assert_eq!(Registry::global().model_ids("baru-ai"), ["model-baru"]);
    assert_eq!(providers::models_for("baru-ai")[0].name, "Model Baru");
    assert!(pricing::rates(&Value::Null, "baru-ai", "model-baru").is_some());
    assert_eq!(capabilities::get_capabilities_for_model("baru-ai", "model-baru").context_window, 123456);

    // Program dijalankan lagi: data tersimpan diperiksa ulang, dan yang diutak-atik tidak dipakai.
    assert_eq!(revision(&open()), next);
    let file = dir.join(DATA_FILE);
    let stored = std::fs::read(&file).unwrap();
    std::fs::write(&file, [stored.as_slice(), b" "].concat()).unwrap();
    assert_eq!(revision(&open()), built_in);
    // Program baru yang sudah membawa data lebih baru membuang file lama.
    std::fs::write(&file, seal_data(&bundle(built_in, |_| {}), &secret).unwrap()).unwrap();
    assert_eq!(revision(&open()), built_in);
    assert!(!file.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
