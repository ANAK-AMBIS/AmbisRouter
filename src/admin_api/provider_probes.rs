//! Port probe endpoint 9router: `[id]/test`, `[id]/test-models`, `validate`, `test-batch`.
//! URL upstream selalu berasal dari snapshot + `upstream_base`, bukan dari klien.

use crate::{credentials, live_models, outbound, target_format, upstream_base, Components, Connection, Format};
use ambis_shared::providers as catalog;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);
const GENERIC_ERROR: &str = "provider test failed";

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/providers/{id}/test", post(test))
        .route(
            "/providers/{id}/test-models",
            get(test_models).post(test_models),
        )
        .route("/providers/validate", post(validate))
        .route("/providers/test-batch", post(test_batch))
}

fn alias_of(provider: &str) -> &str {
    catalog::get(provider).map_or(provider, |p| &p.alias)
}

fn model_name(conn: &Connection) -> Option<String> {
    conn.string("defaultModel")
        .or_else(|| conn.string("model"))
        .filter(|s| !s.is_empty())
}

/// Probe murah: GET /models untuk format OpenAI/Gemini, POST /messages untuk Claude.
fn probe_url(base: &str, target: Format) -> (&'static str, String) {
    let base = base.trim_end_matches('/');
    match target {
        Format::Claude => ("post", format!("{base}/messages")),
        _ => ("get", format!("{base}/models")),
    }
}

/// Satu test koneksi. Status HTTP dipakai ulang oleh `test-batch`.
async fn probe(state: &Components, id: &str) -> (StatusCode, Value) {
    let started = Instant::now();
    let snap = state.loader.snapshot();
    let Some(conn) = snap.connections.iter().find(|c| c.id == id) else {
        return (
            StatusCode::NOT_FOUND,
            json!({
                "success": false,
                "status": 404,
                "latencyMs": 0,
                "error": "provider not found",
            }),
        );
    };

    let target = target_format(&conn.provider, conn);
    let (method, url) = probe_url(&upstream_base(&snap, &conn.provider, conn), target);
    let cred = credentials(conn);
    let secret = cred.api_key.or(cred.access_token);
    let client = outbound::client();
    let mut builder = match method {
        "post" => client.post(&url),
        _ => client.get(&url),
    };
    if let Some(secret) = secret {
        let header = match target {
            Format::Claude => ("x-api-key", secret),
            Format::Gemini | Format::Antigravity => ("x-goog-api-key", secret),
            _ => ("authorization", format!("Bearer {secret}")),
        };
        builder = builder.header(header.0, header.1);
    }
    if target == Format::Claude {
        builder = builder.header("anthropic-version", "2023-06-01").json(&json!({
            "model": model_name(conn).unwrap_or_else(|| "claude-3-haiku-20240307".into()),
            "max_tokens": 1,
            "messages": [{ "role": "user", "content": "ping" }],
        }));
    }

    let latency = |started: Instant| started.elapsed().as_millis() as u64;
    match outbound::send(&snap, conn, builder.timeout(TIMEOUT)).await {
        Ok(upstream) => {
            let status = upstream.status();
            let mut body = json!({
                "success": status.is_success(),
                "status": status.as_u16(),
                "latencyMs": latency(started),
            });
            if !status.is_success() {
                body["error"] = json!(GENERIC_ERROR);
            }
            if let Some(model) = model_name(conn) {
                body["model"] = json!(model);
            }
            (StatusCode::OK, body)
        }
        Err(_) => (
            StatusCode::OK,
            json!({
                "success": false,
                "status": 0,
                "latencyMs": latency(started),
                "error": GENERIC_ERROR,
            }),
        ),
    }
}

/// POST /api/providers/{id}/test.
pub async fn test(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> Response {
    let (status, body) = probe(&state, &id).await;
    (status, Json(body)).into_response()
}

#[derive(Debug, Deserialize)]
pub struct LimitQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

fn push_model(models: &mut Vec<Value>, seen: &mut HashSet<String>, mut model: Value) {
    let id = model
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if id.is_empty() || !seen.insert(id) {
        return;
    }
    if model.get("source").is_none() {
        model["source"] = json!("connection");
    }
    models.push(model);
}

fn connection_models(conn: &Connection) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(list) = conn.data.get("models").and_then(Value::as_array) {
        for item in list {
            let (id, name) = match item {
                Value::Object(map) => (
                    map.get("id").or_else(|| map.get("name")).and_then(Value::as_str),
                    map.get("name").and_then(Value::as_str),
                ),
                Value::String(s) => (Some(s.as_str()), None),
                _ => (None, None),
            };
            if let Some(id) = id {
                out.push(json!({
                    "id": id,
                    "name": name.unwrap_or(id),
                    "provider": conn.provider,
                    "source": "connection",
                }));
            }
        }
    }
    if let Some(id) = model_name(conn) {
        out.push(json!({
            "id": id,
            "name": id,
            "provider": conn.provider,
            "source": "connection",
        }));
    }
    out
}

fn custom_matches(model: &Value, provider: &str, alias: &str) -> bool {
    model
        .get("providerAlias")
        .or_else(|| model.get("provider"))
        .and_then(Value::as_str)
        .is_some_and(|p| p == provider || p == alias)
}

/// GET|POST /api/providers/{id}/test-models. Probe jaringan tidak diperlukan:
/// 9router hanya memakai id koneksi untuk memilih provider + daftar model.
pub async fn test_models(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Query(query): Query<LimitQuery>,
) -> Response {
    let snap = state.loader.snapshot();
    let Some(conn) = snap.connections.iter().find(|c| c.id == id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "provider not found" })),
        )
            .into_response();
    };

    let alias = alias_of(&conn.provider);
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for model in live_models::models_of(&live_models::saved(&state), &conn.provider) {
        push_model(
            &mut models,
            &mut seen,
            json!({
                "id": model.id,
                "name": model.name,
                "kind": model.kind,
                "provider": conn.provider,
                "source": "catalog",
            }),
        );
    }
    for other in &snap.connections {
        if alias_of(&other.provider) != alias {
            continue;
        }
        for model in connection_models(other) {
            push_model(&mut models, &mut seen, model);
        }
    }
    for custom in &snap.custom_models {
        if !custom_matches(custom, &conn.provider, alias) {
            continue;
        }
        let mut model = custom.clone();
        model["source"] = json!("custom");
        push_model(&mut models, &mut seen, model);
    }
    if let Some(limit) = query.limit {
        models.truncate(limit);
    }
    (StatusCode::OK, Json(json!({ "models": models }))).into_response()
}

/// POST /api/providers/validate — hanya cek struktur, tidak menyimpan/mengirim secret.
pub async fn validate(Json(body): Json<Value>) -> Json<Value> {
    let Some(obj) = body.as_object() else {
        return Json(json!({ "valid": false, "errors": ["body must be an object"] }));
    };
    let mut errors = Vec::new();
    let provider = obj
        .get("provider")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    if provider.is_none() {
        errors.push("provider is required");
    }

    let auth_type = obj
        .get("authType")
        .or_else(|| obj.get("auth_type"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let oauth = matches!(auth_type.as_str(), "oauth" | "oauth2");
    let data = obj.get("data").and_then(Value::as_object);
    let has_key = ["apiKey", "api_key"]
        .iter()
        .any(|key| obj.get(*key).and_then(Value::as_str).is_some_and(|s| !s.is_empty()))
        || data.is_some_and(|data| {
            ["apiKey", "api_key"]
                .iter()
                .any(|key| data.get(*key).and_then(Value::as_str).is_some_and(|s| !s.is_empty()))
        });
    if !oauth && !has_key {
        errors.push("apiKey is required");
    }

    Json(json!({ "valid": errors.is_empty(), "errors": errors }))
}

/// POST /api/providers/test-batch — urutan hasil mengikuti urutan `ids`.
pub async fn test_batch(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let ids: Vec<String> = body
        .get("ids")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut results = Vec::with_capacity(ids.len());
    for id in ids {
        let (_, mut result) = probe(&state, &id).await;
        result["id"] = json!(id);
        results.push(result);
    }
    Json(json!({ "results": results }))
}
