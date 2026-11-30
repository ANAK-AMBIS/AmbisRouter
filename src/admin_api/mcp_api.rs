//! Bridge API MCP plugin — kontrak JSON-RPC 2.0 + SSE handshake dari 9router.
//! Registry dibaca dari `settings.extra["mcpPlugins"]`; tidak ada child process.

use crate::{ApiError, ApiResult, BridgeError, Components, Snapshot};
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONNECTION, CONTENT_TYPE, HOST};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/mcp/{plugin}", get(plugin_info))
        .route("/mcp/{plugin}/message", post(message))
        .route("/mcp/{plugin}/sse", get(sse))
}

fn validate_plugin(plugin: &str) -> Result<&str, ApiError> {
    if plugin.is_empty()
        || !plugin
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Err(ApiError::bad("invalid plugin id"))
    } else {
        Ok(plugin)
    }
}

/// Hanya nama tool yang disalin. Field registry lain (`command`, `args`, `url`,
/// token, dll) tidak pernah masuk respons atau log.
fn tool_names(snap: &Snapshot, plugin: &str) -> Vec<String> {
    let Some(registry) = snap.settings.extra.get("mcpPlugins") else {
        return Vec::new();
    };
    let entry = match registry {
        Value::Array(items) => items
            .iter()
            .find(|item| item.get("name").and_then(Value::as_str) == Some(plugin)),
        Value::Object(map) => map.get(plugin),
        _ => None,
    };
    let Some(entry) = entry else {
        return Vec::new();
    };
    let Some(tools) = entry.get("tools").or_else(|| entry.get("toolNames")) else {
        return Vec::new();
    };
    let Some(list) = tools.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|tool| match tool {
            Value::String(name) => Some(name.clone()),
            Value::Object(map) => map.get("name").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        })
        .filter(|name| !name.is_empty())
        .collect()
}

fn rpc_id(body: &Value) -> Value {
    body.get("id").cloned().unwrap_or(Value::Null)
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

/// POST /api/mcp/{plugin}/message — JSON-RPC 2.0.
pub async fn message(
    State(state): State<Arc<Components>>,
    Path(plugin): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let plugin = validate_plugin(&plugin)?;
    let id = rpc_id(&body);

    let Some(method) = body.get("method").and_then(Value::as_str) else {
        return Ok(Json(rpc_error(id, -32600, "Invalid Request")));
    };

    let snap = state.loader.snapshot();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": plugin, "version": "0.1.0" },
        }),
        "tools/list" => {
            let tools: Vec<Value> = tool_names(&snap, plugin)
                .into_iter()
                .map(|name| {
                    json!({
                        "name": name,
                        "description": "",
                        "inputSchema": { "type": "object", "properties": {} },
                    })
                })
                .collect();
            json!({ "tools": tools })
        }
        "tools/call" => {
            let requested = body
                .get("params")
                .and_then(|params| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let prefix = format!("{plugin}-");
            let wanted = requested.strip_prefix(&prefix).unwrap_or(requested);
            let known = tool_names(&snap, plugin)
                .iter()
                .any(|name| name.strip_prefix(&prefix).unwrap_or(name) == wanted);
            if !known {
                return Ok(Json(rpc_error(id, -32602, "Invalid params")));
            }
            // ponytail: stub tetap — tidak spawn child/plugin, tidak baca arguments.
            // Upgrade: routing ke bridge stdio/SSE dengan allowlist + timeout bila diizinkan.
            json!({
                "content": [{ "type": "text", "text": "stub" }],
                "isError": false,
            })
        }
        _ => return Ok(Json(rpc_error(id, -32601, "Method not found"))),
    };

    Ok(Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })))
}

fn base_url(headers: &HeaderMap) -> String {
    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("http");
    format!("{scheme}://{host}")
}

/// GET /api/mcp/{plugin}/sse — satu event `endpoint`, lalu stream ditutup.
pub async fn sse(Path(plugin): Path<String>, headers: HeaderMap) -> Response {
    if let Err(err) = validate_plugin(&plugin) {
        return err.into_response();
    }
    let base = base_url(&headers);
    let frame = format!("event: endpoint\ndata: {base}/api/mcp/{plugin}/message\n\n");
    // ponytail: 9router menjaga koneksi panjang + broadcast frame child; di sini
    // stream ditutup setelah handshake. Upgrade: bridge stdio/SSE + session id.
    let stream = stream::once(async move { Ok::<Bytes, BridgeError>(Bytes::from(frame)) });
    Response::builder()
        .status(200)
        .header(CONTENT_TYPE, "text/event-stream")
        .header(CACHE_CONTROL, "no-cache, no-transform")
        .header(CONNECTION, "keep-alive")
        .header("X-Accel-Buffering", "no")
        .body(Body::from_stream(stream))
        .expect("valid response builder")
}

/// GET /api/mcp/{plugin} — info kontrak, tanpa status koneksi nyata.
pub async fn plugin_info(
    State(state): State<Arc<Components>>,
    Path(plugin): Path<String>,
) -> ApiResult {
    let plugin = validate_plugin(&plugin)?;
    let snap = state.loader.snapshot();
    Ok(Json(json!({
        "plugin": plugin,
        "tools": tool_names(&snap, plugin),
        "connected": false,
    })))
}
