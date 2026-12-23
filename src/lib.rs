pub mod account;
pub mod admin_api;
pub mod admin_auth;
pub mod app;
pub mod combo;
pub mod config;
pub mod config_store;
pub mod contracts;
pub mod dashboard;
pub mod dashboard_auth;
pub mod local_guard;
pub mod media;
pub mod media_extra;
pub mod media_native;
pub mod media_video;
pub mod model;
pub mod oauth;
pub mod provider;
pub mod response;
pub mod secrets;
pub mod setup;
pub mod store;
pub mod translator;
pub mod usage;

pub use contracts::*;

use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        HeaderMap, Request, StatusCode,
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{stream, Stream, StreamExt};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use account::CooldownAccountPicker;
use combo::FallbackComboStrategy;
use config_store::JsonConfigStore;
use config::ConfigLoader;
use model::ComboModelResolver;
use provider::HttpExecutor;
use response::SseTranslator;
use translator::FormatTranslator;
use usage::{read_events, JsonlUsageWriter};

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
    pub executor: Arc<dyn Executor>,
    pub resolver: Arc<dyn ModelResolver>,
    pub picker: Arc<dyn AccountPicker>,
    pub combo: Arc<dyn ComboStrategy>,
    pub req_translator: Arc<dyn RequestTranslator>,
    pub res_translator: Arc<dyn ResponseTranslator>,
    pub usage: Arc<dyn UsageWriter>,
    pub usage_path: PathBuf,
}

impl Components {
    /// Test gateway: baca dari store yang diinject, config writer tidak dipakai.
    pub fn from_store(store: Arc<dyn ConfigStore>, usage_path: PathBuf) -> Self {
        let config: Arc<dyn WritableConfigStore> = Arc::new(JsonConfigStore::new(
            data_dir().join("ambis-config.json"),
            PathBuf::new(),
        ));
        Self::build(
            Arc::new(ConfigLoader::new(store, Duration::from_secs(5))),
            config,
            usage_path,
        )
    }

    /// Test CRUD API: loader dan writer memakai source yang sama.
    pub fn with_config(config: Arc<dyn WritableConfigStore>, usage_path: PathBuf) -> Self {
        Self::build(
            Arc::new(ConfigLoader::new(config.clone(), Duration::from_secs(5))),
            config,
            usage_path,
        )
    }

    pub fn from_env() -> Self {
        let dir = data_dir();
        let config: Arc<dyn WritableConfigStore> = Arc::new(JsonConfigStore::new(
            dir.join("ambis-config.json"),
            dir.join("db").join("data.sqlite"),
        ));
        Self::with_config(config, dir.join("usage.jsonl"))
    }

    fn build(
        loader: Arc<ConfigLoader>,
        config: Arc<dyn WritableConfigStore>,
        usage_path: PathBuf,
    ) -> Self {
        Self {
            loader,
            config,
            executor: Arc::new(HttpExecutor::new()),
            resolver: Arc::new(ComboModelResolver::new()),
            picker: Arc::new(CooldownAccountPicker::new()),
            combo: Arc::new(FallbackComboStrategy::new()),
            req_translator: Arc::new(FormatTranslator::new()),
            res_translator: Arc::new(SseTranslator::new()),
            usage: Arc::new(JsonlUsageWriter::new(usage_path.clone())),
            usage_path,
        }
    }
}

pub fn router(components: Components) -> Router {
    let state = Arc::new(components);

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
        .route("/chat/completions", post(chat))
        .merge(media::router())
        .merge(media_extra::router())
        .merge(media_native::router())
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

async fn stats(State(state): State<Arc<Components>>) -> Result<Json<serde_json::Value>, Response> {
    let events = match read_events(&state.usage_path) {
        Ok(events) => events,
        Err(e) => {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response())
        }
    };
    let total_prompt: u64 = events.iter().map(|e| e.prompt_tokens).sum();
    let total_completion: u64 = events.iter().map(|e| e.completion_tokens).sum();
    Ok(Json(json!({
        "requests": events.len(),
        "prompt_tokens": total_prompt,
        "completion_tokens": total_completion,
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

async fn chat(State(state): State<Arc<Components>>, _headers: HeaderMap, body: Bytes) -> Response {
    let started = Instant::now();
    let body: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("invalid JSON: {e}") })),
            )
                .into_response()
        }
    };
    let Some(requested) = body.get("model").and_then(|v| v.as_str()).map(str::to_owned) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "missing model" })),
        )
            .into_response();
    };

    let snap = state.loader.snapshot();
    let source = state.req_translator.detect(&body);
    let routes = match state.resolver.resolve(&snap, &requested) {
        Ok(routes) => state.combo.order(routes, &snap),
        Err(e) => return error_response(StatusCode::BAD_REQUEST, &e.to_string()),
    };

    let mut last_error = String::from("no available provider");
    let mut last_status = StatusCode::SERVICE_UNAVAILABLE;

    for route in &routes {
        let Some(conn) = state.picker.pick(&snap, &route.provider) else {
            last_error = format!("no active credentials for {}", route.provider);
            continue;
        };
        let target = target_format(&route.provider, &conn);
        let translated = match state.req_translator.translate(&body, source, target) {
            Ok(mut v) => {
                v["model"] = json!(route.model);
                v
            }
            Err(e) => {
                last_error = e.to_string();
                continue;
            }
        };
        let req = ProviderRequest {
            provider: route.provider.clone(),
            model: route.model.clone(),
            body: translated,
            base_url: upstream_base(&snap, &route.provider, &conn),
            credentials: Some(credentials(&conn)),
            target_format: target,
        };

        match state.executor.execute(req).await {
            Ok(res) => {
                let status = res.status;
                let content_type = res
                    .headers
                    .get(CONTENT_TYPE)
                    .cloned()
                    .unwrap_or_else(|| HeaderValue::from_static("text/event-stream"));
                let stream = translate_stream(res.stream, state.res_translator.clone(), target, source);
                if let Err(e) = state.usage.record(usage_event(
                    &route,
                    &conn,
                    status,
                    started.elapsed().as_millis() as u64,
                )) {
                    tracing::warn!(error = %e, "usage record failed");
                }
                return Response::builder()
                    .status(status)
                    .header(CONTENT_TYPE, content_type)
                    .body(Body::from_stream(stream))
                    .expect("valid response builder");
            }
            Err(e) => {
                last_error = e.to_string();
                last_status = StatusCode::BAD_GATEWAY;
                state.picker.mark_unavailable(&conn.id, Duration::from_secs(30));
            }
        }
    }

    if let Err(e) = state.usage.record(usage_event_without_conn(
        &requested,
        last_status,
        started.elapsed().as_millis() as u64,
    )) {
        tracing::warn!(error = %e, "usage record failed");
    }
    error_response(last_status, &last_error)
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({ "error": json!(message) })),
    )
        .into_response()
}

use axum::http::HeaderValue;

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

pub(crate) fn upstream_base(snap: &Snapshot, provider: &str, conn: &Connection) -> String {
    // HttpExecutor menambah `/chat/completions` (atau `/responses`) sendiri, jadi
    // base harus TANPA suffix endpoint — dari sumber 9router maupun katalog.
    let raw = conn
        .string("baseUrl")
        .or_else(|| conn.string("base_url"))
        .or_else(|| {
            snap.nodes
                .iter()
                .find(|n| provider.contains(&n.id))
                .and_then(|n| n.base_url.clone())
        })
        .or_else(|| std::env::var("UPSTREAM_BASE_URL").ok())
        .or_else(|| ambis_shared::providers::get(provider).map(|p| p.base_url.to_owned()))
        .unwrap_or_else(|| "http://127.0.0.1:20128".into());
    for suffix in ["/chat/completions", "/responses"] {
        if let Some(stripped) = raw.strip_suffix(suffix) {
            return stripped.trim_end_matches('/').to_owned();
        }
    }
    raw.trim_end_matches('/').to_owned()
}

pub(crate) fn credentials(conn: &Connection) -> Credentials {
    Credentials {
        api_key: conn.string("apiKey").or_else(|| conn.string("api_key")),
        access_token: conn.string("accessToken"),
        ..Default::default()
    }
}

fn usage_event(
    route: &Route,
    conn: &Connection,
    status: StatusCode,
    latency_ms: u64,
) -> UsageEvent {
    UsageEvent {
        ts_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        model: route.model.clone(),
        provider: route.provider.clone(),
        connection_id: Some(conn.id.clone()),
        status: status.as_u16(),
        latency_ms,
        prompt_tokens: 0,
        completion_tokens: 0,
        cached_tokens: 0,
        saved_tokens: 0,
    }
}

fn usage_event_without_conn(model: &str, status: StatusCode, latency_ms: u64) -> UsageEvent {
    UsageEvent {
        ts_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        model: model.to_owned(),
        provider: String::new(),
        connection_id: None,
        status: status.as_u16(),
        latency_ms,
        prompt_tokens: 0,
        completion_tokens: 0,
        cached_tokens: 0,
        saved_tokens: 0,
    }
}

/// Buffer frame SSE (`\n\n`) lalu terjemahkan satu per satu.
fn translate_stream<S>(
    upstream: S,
    translator: Arc<dyn ResponseTranslator>,
    from: Format,
    to: Format,
) -> ByteStream
where
    S: Stream<Item = Result<Bytes, BridgeError>> + Send + Unpin + 'static,
{
    Box::pin(stream::unfold(
        (upstream, Vec::new(), false),
        move |(mut s, mut buf, done)| {
            let translator = translator.clone();
            async move {
                if done {
                    return None;
                }
                loop {
                    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
                        let frame: Vec<u8> = buf.drain(..pos + 2).collect();
                        let out = translator
                            .translate_frame(&frame, from, to)
                            .unwrap_or(frame);
                        return Some((Ok(Bytes::from(out)), (s, buf, false)));
                    }
                    match s.next().await {
                        Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                        Some(Err(e)) => return Some((Err(e), (s, buf, true))),
                        None => {
                            if buf.is_empty() {
                                return None;
                            }
                            let frame = std::mem::take(&mut buf);
                            let out = translator
                                .translate_frame(&frame, from, to)
                                .unwrap_or(frame);
                            return Some((Ok(Bytes::from(out)), (s, buf, true)));
                        }
                    }
                }
            }
        },
    ))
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
