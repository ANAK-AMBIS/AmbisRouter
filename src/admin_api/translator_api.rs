//! Port endpoint translator 9router. Config disimpan di
//! `settings.extra["translator"]` (serde flatten), bukan file `logs/translator`.
//! Semua URL upstream berasal dari koneksi aktif di snapshot — klien tidak
//! bisa mengirim URL arbitrer (SSRF).

use crate::{
    credentials, target_format, upstream_base, ApiError, ApiResult, Components, Format, Snapshot,
};
use axum::{
    body::Body,
    extract::State,
    http::{
        header::{CONTENT_TYPE, AUTHORIZATION},
        HeaderValue, StatusCode,
    },
    response::{
        sse::{Event, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use futures_util::{stream, Stream};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const LOG_CAP: usize = 200;

/// Ring buffer global: satu buffer untuk semua handler, aman dikonkurenkan.
static LOGS: OnceLock<Mutex<VecDeque<Value>>> = OnceLock::new();

fn buffer() -> &'static Mutex<VecDeque<Value>> {
    LOGS.get_or_init(|| Mutex::new(VecDeque::with_capacity(LOG_CAP)))
}

fn logs_json() -> Value {
    let logs = buffer().lock().unwrap_or_else(|e| e.into_inner());
    Value::Array(logs.iter().cloned().collect())
}

/// Hanya metadata. Tidak pernah menyimpan body, header, atau kredensial.
fn push_log(action: &str, status: u16) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut logs = buffer().lock().unwrap_or_else(|e| e.into_inner());
    if logs.len() >= LOG_CAP {
        logs.pop_front();
    }
    logs.push_back(json!({ "ts": ts, "action": action, "status": status }));
}

fn finish<T>(action: &str, result: Result<T, ApiError>) -> Result<T, ApiError> {
    let status = match &result {
        Ok(_) => StatusCode::OK.as_u16(),
        Err(e) => e.status.as_u16(),
    };
    push_log(action, status);
    result
}

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/translator/load", get(load))
        .route("/translator/save", post(save).put(save))
        .route("/translator/translate", post(translate))
        .route("/translator/send", post(send))
        .route("/translator/console-logs", get(console_logs))
        .route("/translator/console-logs/stream", get(console_logs_stream))
}

fn translator_config(snap: &Snapshot) -> Value {
    snap.settings
        .extra
        .get("translator")
        .cloned()
        .unwrap_or_else(|| json!({}))
}

/// GET /api/translator/load.
pub async fn load(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    Ok(Json(json!({ "success": true, "config": translator_config(&snap) })))
}

/// POST|PUT /api/translator/save — merge top-level, jangan hapus key lain.
pub async fn save(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let patch = body.get("config").cloned().unwrap_or(body);
    let Some(patch) = patch.as_object() else {
        return Err(ApiError::bad("config must be an object"));
    };

    let mut snap = (*state.loader.snapshot()).clone();
    let current = translator_config(&snap);
    let mut merged = match current {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    for (key, value) in patch {
        merged.insert(key.clone(), value.clone());
    }
    let merged = Value::Object(merged);

    if !snap.settings.extra.is_object() {
        snap.settings.extra = json!({});
    }
    snap.settings
        .extra
        .as_object_mut()
        .expect("extra object")
        .insert("translator".into(), merged.clone());

    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "success": true, "config": merged })))
}

fn request_body(body: &Value) -> &Value {
    if body.get("messages").is_some()
        || body.get("input").is_some()
        || body.get("contents").is_some()
    {
        return body;
    }
    body.get("body").filter(|v| v.is_object()).unwrap_or(body)
}

fn parse_format(raw: Option<&str>) -> Result<Option<Format>, ApiError> {
    let Some(raw) = raw else { return Ok(None) };
    let format = match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai-chat" | "chat" => Format::OpenAI,
        "claude" | "anthropic" => Format::Claude,
        "responses" | "openai-responses" | "openai_responses" | "openairesponses" => {
            Format::OpenAiResponses
        }
        "gemini" => Format::Gemini,
        "antigravity" => Format::Antigravity,
        _ => return Err(ApiError::bad("unknown format")),
    };
    Ok(Some(format))
}

fn format_name(format: Format) -> &'static str {
    match format {
        Format::OpenAI => "openai",
        Format::OpenAiResponses => "openai-responses",
        Format::Claude => "claude",
        Format::Gemini => "gemini",
        Format::GeminiCli => "gemini-cli",
        Format::Antigravity => "antigravity",
        Format::Vertex => "vertex",
        Format::Kiro => "kiro",
        Format::Commandcode => "commandcode",
        Format::Ollama => "ollama",
    }
}

fn translate_inner(state: &Components, body: &Value) -> Result<Value, ApiError> {
    let request = request_body(body);
    let from = match parse_format(body.get("from").and_then(Value::as_str))? {
        Some(format) => format,
        None => state.req_translator.detect(request),
    };
    let to = match parse_format(body.get("to").and_then(Value::as_str))? {
        Some(format) => format,
        None => Format::OpenAI,
    };
    let translated = state
        .req_translator
        .translate(request, from, to)
        .map_err(|_| ApiError::bad("translation failed"))?;
    Ok(json!({
        "translated": translated,
        "from": format_name(from),
        "to": format_name(to),
    }))
}

/// POST /api/translator/translate.
pub async fn translate(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    finish("translate", translate_inner(&state, &body)).map(Json)
}

/// POST /api/translator/send — proxy ke koneksi aktif, bukan URL dari klien.
pub async fn send(State(state): State<Arc<Components>>, Json(body): Json<Value>) -> Response {
    match send_inner(&state, &body).await {
        Ok(response) => response,
        Err(error) => {
            push_log("send", error.status.as_u16());
            error.into_response()
        }
    }
}

async fn send_inner(state: &Components, body: &Value) -> Result<Response, ApiError> {
    let payload = request_body(body).clone();
    let snap = state.loader.snapshot();
    let conn = match body.get("provider").and_then(Value::as_str) {
        Some(provider) => snap
            .connections
            .iter()
            .find(|c| c.is_active && c.provider == provider),
        None => snap.connections.iter().find(|c| c.is_active),
    }
    .ok_or_else(|| ApiError::bad("no active connection"))?;

    let target = target_format(&conn.provider, conn);
    let base = upstream_base(&snap, &conn.provider, conn);
    // ponytail:path mengikuti HttpExecutor (Responses → /responses, lain →
    // /chat/completions). Upgrade: path per-format milik executor 9router.
    let path = match target {
        Format::OpenAiResponses => "/responses",
        _ => "/chat/completions",
    };
    let url = format!("{}{path}", base.trim_end_matches('/'));

    let secret = credentials(conn);
    let secret = secret.api_key.or(secret.access_token);
    let mut builder = reqwest::Client::new()
        .post(&url)
        .header(CONTENT_TYPE, "application/json");
    if let Some(secret) = secret {
        let (name, value) = match target {
            Format::Claude => ("x-api-key", secret),
            Format::Gemini => ("x-goog-api-key", secret),
            _ => (AUTHORIZATION.as_str(), format!("Bearer {secret}")),
        };
        let value = HeaderValue::from_str(&value)
            .map_err(|_| ApiError::internal("upstream request failed"))?;
        builder = builder.header(name, value);
    }
    if target == Format::Claude {
        builder = builder.header("anthropic-version", "2023-06-01");
    }

    let upstream = builder
        .json(&payload)
        .send()
        .await
        .map_err(|_| ApiError::internal("upstream request failed"))?;
    let status = upstream.status();
    let content_type = upstream
        .headers()
        .get(CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
    let bytes = upstream
        .bytes()
        .await
        .map_err(|_| ApiError::internal("upstream read failed"))?;

    let response = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Body::from(bytes.to_vec()))
        .expect("valid response builder");
    push_log("send", status.as_u16());
    Ok(response)
}

/// GET /api/translator/console-logs.
pub async fn console_logs() -> Json<Value> {
    Json(json!({ "success": true, "logs": logs_json() }))
}

/// GET /api/translator/console-logs/stream.
///
/// ponytail: 9router menjaga stream long-lived dengan emitter + keepalive dan
/// push `init`/`line`/`clear`. Di sini cukup satu event snapshot terakhir lalu
/// stream ditutup. Upgrade: broadcast channel bila UI butuh push realtime.
pub async fn console_logs_stream() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let latest = logs_json()
        .as_array()
        .and_then(|logs| logs.last())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let event = Event::default().event("log").data(latest.to_string());
    Sse::new(stream::iter(std::iter::once(Ok::<Event, Infallible>(event))))
}
