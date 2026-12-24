pub mod account;
pub mod admin_api;
pub mod admin_auth;
pub mod app;
pub mod chat;
pub mod cli_tools;
pub mod combo;
pub mod config;
pub mod console_log;
pub mod contracts;
pub mod dashboard;
pub mod dashboard_auth;
pub mod database;
pub mod desktop;
mod ensemble;
mod legacy;
pub mod local_guard;
pub mod media;
pub mod media_extra;
pub mod media_video;
pub mod model;
pub mod oauth;
pub mod outbound;
pub mod quota;
pub mod secrets;
pub mod setup;
pub mod store;
pub mod token_saver;
pub mod update;
pub mod usage;

pub use contracts::*;

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{header::AUTHORIZATION, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use account::Accounts;
use combo::Combos;
use config::ConfigLoader;
use database::Database;
use model::ComboModelResolver;

/// Config source statis. Dipakai test dan mode tanpa DB 9router.
pub struct StaticStore(pub Snapshot);

impl ConfigStore for StaticStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        Ok(self.0.clone())
    }
}

/// Semua komponen gateway. Field publik supaya test bisa injected.
pub struct Components {
    pub loader: Arc<ConfigLoader>,
    pub config: Arc<dyn WritableConfigStore>,
    pub resolver: Arc<dyn ModelResolver>,
    pub picker: Accounts,
    pub combo: Combos,
    pub tokens: oauth::refresh::Tokens,
    pub db: Arc<Database>,
    /// Config alat coding di komputer ini. Kosong di test, supaya config asli tidak tersentuh.
    pub machine: Option<cli_tools::Machine>,
    /// Kosong di test, supaya tidak ada yang menghubungi tempat rilis atau menghentikan proses.
    pub updater: Option<Arc<update::Updater>>,
}

impl Components {
    /// Aplikasi sungguhan: config dan riwayat pemakaian di satu database di folder data.
    pub fn open(dir: &Path) -> Result<Self, BridgeError> {
        let db = Arc::new(Database::open(dir)?);
        let mut components = Self::build(db.clone(), db.clone(), db);
        components.machine = cli_tools::Machine::from_env();
        Ok(components)
    }

    /// Test gateway: baca config dari store yang diinject, sisanya di memori.
    pub fn from_store(store: Arc<dyn ConfigStore>) -> Self {
        let db = Arc::new(Database::in_memory());
        Self::build(store, db.clone(), db)
    }

    /// Test CRUD API: loader dan writer memakai source yang sama.
    pub fn with_config(config: Arc<dyn WritableConfigStore>) -> Self {
        Self::build(config.clone(), config, Arc::new(Database::in_memory()))
    }

    fn build(
        store: Arc<dyn ConfigStore>,
        config: Arc<dyn WritableConfigStore>,
        db: Arc<Database>,
    ) -> Self {
        Self {
            loader: Arc::new(ConfigLoader::new(store, Duration::from_secs(5))),
            config,
            resolver: Arc::new(ComboModelResolver::new()),
            picker: Accounts::default(),
            combo: Combos::default(),
            tokens: oauth::refresh::Tokens::default(),
            db,
            machine: None,
            updater: None,
        }
    }
}

pub fn router(components: impl Into<Arc<Components>>) -> Router {
    let state = components.into();

    // Default axum 2 MB terlalu kecil: chat dengan konteks panjang, gambar/
    // attachment base64, dan batch embedding gampang lewat batas itu (413).
    // Bisa diatur lewat MAX_BODY_BYTES kalau perlu lebih ketat/longgar.
    let max_body_bytes = std::env::var("MAX_BODY_BYTES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(128 * 1024 * 1024);

    let v1 = Router::new()
        .route("/models", get(models))
        .merge(chat::router())
        .merge(media::router())
        .merge(media_extra::router())
        .merge(media_video::router())
        .layer(DefaultBodyLimit::max(max_body_bytes))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    let require_login =
        middleware::from_fn_with_state(state.clone(), dashboard_auth::require_dashboard_auth);
    let api = admin_api::router()
        .layer(DefaultBodyLimit::max(max_body_bytes))
        .layer(middleware::from_fn(admin_auth::require_admin))
        .layer(require_login.clone());

    let router = Router::new()
        .route("/health", get(health))
        .route("/stats", get(stats).layer(require_login))
        .nest("/v1", v1)
        .nest("/api", api);

    // `Host`/`Origin` diperiksa paling awal, sebelum login maupun API key.
    let allowed = Arc::new(local_guard::AllowedHosts::from_env());
    dashboard::with_dashboard(router)
        .layer(middleware::from_fn_with_state(allowed, local_guard::require_local))
        .with_state(state)
}

async fn require_auth(
    State(state): State<Arc<Components>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    // SDK OpenAI mengirim Bearer; SDK Anthropic dan Gemini memakai header sendiri.
    let headers = req.headers();
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let provided = header(AUTHORIZATION.as_str())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| header("x-api-key"))
        .or_else(|| header("x-goog-api-key"));

    let allowed = if let Ok(env_key) = std::env::var("LOCAL_API_KEY") {
        if !env_key.is_empty() {
            provided == Some(env_key.as_str())
        } else {
            check_db_key(&state.loader.snapshot(), provided)
        }
    } else {
        check_db_key(&state.loader.snapshot(), provided)
    };

    if !allowed {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid api key" })),
        )
            .into_response();
    }
    next.run(req).await
}

fn check_db_key(snap: &Snapshot, provided: Option<&str>) -> bool {
    if !snap.settings.require_api_key {
        return true;
    }
    let Some(provided) = provided else {
        return false;
    };
    snap.api_keys
        .iter()
        .any(|k| k.is_active && k.key == provided)
}

async fn health(State(state): State<Arc<Components>>) -> Json<serde_json::Value> {
    let snap = state.loader.snapshot();
    Json(json!({
        "status": "ok",
        "connections": snap.connections.len(),
        "combos": snap.combos.len(),
    }))
}

async fn stats(State(state): State<Arc<Components>>) -> ApiResult {
    let stats = state.db.usage_stats(None)?;
    Ok(Json(json!({
        "requests": stats["totalRequests"],
        "prompt_tokens": stats["totalPromptTokens"],
        "completion_tokens": stats["totalCompletionTokens"],
    })))
}

/// URL katalog model untuk provider dengan endpoint /models publik.
/// Hanya URL allowlisted (preset/env), bukan baseUrl bebas dari klien.
fn models_catalog_url(provider: &str) -> Option<String> {
    (provider == "openrouter").then(|| {
        std::env::var("OPENROUTER_MODELS_URL")
            .unwrap_or_else(|_| "https://openrouter.ai/api/v1/models".to_owned())
    })
}

async fn upstream_model_ids(url: &str, api_key: Option<&str>) -> Vec<String> {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return vec![];
    };
    let mut request = client.get(url);
    if let Some(key) = api_key {
        request = request.bearer_auth(key);
    }
    let Ok(response) = request.send().await else {
        return vec![];
    };
    if !response.status().is_success() {
        return vec![];
    }
    let Ok(value) = response.json::<serde_json::Value>().await else {
        return vec![];
    };
    value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
                .map(|id| format!("openrouter/{id}"))
                .collect()
        })
        .unwrap_or_default()
}

async fn models(State(state): State<Arc<Components>>) -> Json<serde_json::Value> {
    let snap = state.loader.snapshot();
    let mut ids: Vec<String> = snap
        .aliases
        .keys()
        .cloned()
        .chain(snap.combos.iter().map(|c| c.name.clone()))
        .collect();
    for conn in &snap.connections {
        if !conn.is_active {
            continue;
        }
        if let Some(model) = conn.string("model") {
            ids.push(format!("{}/{}", conn.provider, model));
        }
        if let Some(list) = conn.object("models").and_then(serde_json::Value::as_array) {
            for model in list.iter().filter_map(serde_json::Value::as_str) {
                ids.push(format!("{}/{}", conn.provider, model));
            }
        }
        // Katalog bawaan provider: koneksi yang cuma berisi apiKey/oauth (tanpa
        // field model/models) tetap menampilkan model dari registry.
        for preset in ambis_shared::providers::models_for(&conn.provider) {
            ids.push(format!("{}/{}", conn.provider, preset.id));
        }
        if let Some(url) = models_catalog_url(&conn.provider) {
            ids.extend(
                upstream_model_ids(&url, conn.string("apiKey").as_deref()).await,
            );
        }
    }
    ids.sort();
    ids.dedup();
    let data: Vec<_> = ids
        .iter()
        .map(|id| json!({ "id": id, "object": "model", "owned_by": "ambis-router" }))
        .collect();
    Json(json!({ "object": "list", "data": data }))
}

pub(crate) fn target_format(provider: &str, conn: &Connection) -> Format {
    if let Some(format) = conn.string("format") {
        match format.as_str() {
            "claude" | "anthropic" => return Format::Claude,
            "gemini" => return Format::Gemini,
            "openai-responses" => return Format::OpenAiResponses,
            "openai" => return Format::OpenAI,
            _ => {}
        }
    }
    if provider.starts_with("anthropic-compatible-") || provider.contains("anthropic") {
        Format::Claude
    } else if provider.contains("responses") {
        Format::OpenAiResponses
    } else if provider.contains("gemini") {
        Format::Gemini
    } else {
        Format::OpenAI
    }
}

/// Node "OpenAI/Anthropic compatible" yang memiliki provider ini.
pub(crate) fn provider_node<'a>(snap: &'a Snapshot, provider: &str) -> Option<&'a ProviderNode> {
    snap.nodes.iter().find(|n| !n.id.is_empty() && provider.contains(&n.id))
}

/// Alamat dari pengguna: koneksi, node, lalu `UPSTREAM_BASE_URL`.
pub(crate) fn custom_base(snap: &Snapshot, provider: &str, conn: &Connection) -> Option<String> {
    conn.string("baseUrl")
        .or_else(|| conn.string("base_url"))
        .or_else(|| provider_node(snap, provider).and_then(|n| n.base_url.clone()))
        .or_else(|| std::env::var("UPSTREAM_BASE_URL").ok())
        .filter(|url| !url.trim().is_empty())
}

/// Alamat dasar tanpa akhiran endpoint, untuk endpoint selain chat.
pub(crate) fn upstream_base(snap: &Snapshot, provider: &str, conn: &Connection) -> String {
    let raw = custom_base(snap, provider, conn)
        .or_else(|| ambis_shared::providers::get(provider).map(|p| p.base_url.to_owned()))
        .unwrap_or_default();
    let raw = raw.trim().trim_end_matches('/');
    ["/chat/completions", "/responses", "/messages"]
        .iter()
        .find_map(|suffix| raw.strip_suffix(suffix))
        .unwrap_or(raw)
        .trim_end_matches('/')
        .to_owned()
}

pub(crate) fn credentials(conn: &Connection) -> Credentials {
    Credentials {
        api_key: conn.string("apiKey").or_else(|| conn.string("api_key")),
        access_token: conn.string("accessToken"),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upstream_base_strips_endpoint_suffix() {
        let snap = Snapshot::default();
        let conn = Connection {
            id: "c".into(),
            provider: "openrouter".into(),
            auth_type: "apikey".into(),
            name: None,
            email: None,
            priority: 0,
            is_active: true,
            data: json!({
                "baseUrl": "https://openrouter.ai/api/v1/chat/completions"
            }),
        };
        assert_eq!(
            upstream_base(&snap, &conn.provider, &conn),
            "https://openrouter.ai/api/v1"
        );
    }
}
