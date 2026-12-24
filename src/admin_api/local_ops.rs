//! Parity endpoint CLI tools + headroom + tunnel dari 9router.
//! Semua operasi lokal/contract-only: tidak membaca isi config tool, tidak
//! mengubah file di luar snapshot, tidak spawn proses kecuali env *_BIN diset.
//! Yang benar-benar mengubah config alat ada di `cli_tools.rs`.

use crate::{ApiError, ApiResult, Components, Snapshot};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// (tool id, candidates config relatif terhadap HOME) — diambil dari route
/// `src/app/api/cli-tools/*-settings/route.js` di 9router.
const TOOLS: &[(&str, &[&str])] = &[
    ("claude", &[".claude.json", ".claude/settings.json"]),
    ("codex", &[".codex/config.toml"]),
    ("cursor", &[".cursor", ".config/Cursor"]),
    ("kiro", &[".kiro", ".config/kiro"]),
    ("grok-build", &[".grok"]),
    ("opencode", &[".config/opencode"]),
    ("openclaw", &[".openclaw"]),
    ("droid", &[".factory"]),
    ("kilo", &[".local/share/kilo", ".config/Code/User/settings.json"]),
    ("copilot", &[".config/Code/User/chatLanguageModels.json"]),
    ("cline", &[".cline/data"]),
    ("crush", &[".config/crush", ".config/crush/crush.json"]),
    ("forge", &[".forge"]),
    ("hermes", &[".hermes"]),
    ("pi", &[".pi"]),
    ("smelt", &[".smelt/config.json"]),
    ("devin", &[".devin"]),
    ("omp", &[".omp/agent"]),
    ("jcode", &[".jcode", ".config/jcode"]),
    ("deepseek-tui", &[".deepseek"]),
    ("cowork", &[".config/Claude", ".config/Claude-3p"]),
    ("codewhale", &[".codewhale"]),
    ("antigravity", &[".antigravity", ".config/Antigravity"]),
    ("trae", &[".trae", ".config/Trae"]),
    ("windsurf", &[".codeium/windsurf", ".config/Windsurf"]),
    ("zed", &[".config/zed"]),
];

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/cli-tools/all-statuses", get(all_statuses))
        .route(
            "/cli-tools/{tool}/settings",
            get(tool_settings_get).put(tool_settings_put),
        )
        .route("/headroom/status", get(headroom_status))
        .route("/headroom/start", post(headroom_start))
        .route("/headroom/stop", post(headroom_stop))
        .route("/headroom/restart", post(headroom_restart))
        .route("/headroom/extras", get(headroom_extras))
        .route("/tunnel/status", get(tunnel_status_get))
        .route("/tunnel/enable", post(tunnel_enable))
        .route("/tunnel/disable", post(tunnel_disable))
        .route("/tunnel/tailscale-check", get(tunnel_tailscale_check))
}

fn home() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// Cek keberadaan path saja — isi file config tidak pernah dibaca/dikembalikan.
fn is_configured(home: &PathBuf, candidates: &[&str]) -> bool {
    candidates.iter().any(|rel| {
        let path = home.join(rel);
        path.starts_with(home) && path.exists()
    })
}

/// GET /api/cli-tools/all-statuses.
pub async fn all_statuses() -> Json<Value> {
    let home = home();
    let statuses: Map<String, Value> = TOOLS
        .iter()
        .map(|(tool, candidates)| {
            let configured = home.as_ref().is_some_and(|h| is_configured(h, candidates));
            let status = if configured {
                "available"
            } else {
                "not_configured"
            };
            (
                (*tool).to_owned(),
                json!({ "status": status, "configured": configured }),
            )
        })
        .collect();
    Json(json!({ "statuses": statuses }))
}

fn validate_tool(tool: &str) -> Result<&str, ApiError> {
    if tool.is_empty()
        || !tool
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Err(ApiError::bad("invalid tool id"))
    } else {
        Ok(tool)
    }
}

fn extra_map(snap: &mut Snapshot) -> &mut Map<String, Value> {
    if !snap.settings.extra.is_object() {
        snap.settings.extra = json!({});
    }
    snap.settings.extra.as_object_mut().expect("extra object")
}

fn tool_settings_mut<'a>(
    extra: &'a mut Map<String, Value>,
    tool: &str,
) -> &'a mut Map<String, Value> {
    let all = extra
        .entry("cliToolSettings".to_owned())
        .or_insert_with(|| json!({}));
    if !all.is_object() {
        *all = json!({});
    }
    let all = all.as_object_mut().expect("cliToolSettings object");
    let entry = all
        .entry(tool.to_owned())
        .or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    entry.as_object_mut().expect("tool settings object")
}

/// GET /api/cli-tools/{tool}/settings.
pub async fn tool_settings_get(
    State(state): State<Arc<Components>>,
    Path(tool): Path<String>,
) -> ApiResult {
    let tool = validate_tool(&tool)?;
    let snap = state.loader.snapshot();
    let settings = snap
        .settings
        .extra
        .get("cliToolSettings")
        .and_then(|all| all.get(tool))
        .cloned()
        .unwrap_or_else(|| json!({}));
    Ok(Json(json!({ "settings": settings })))
}

/// PUT /api/cli-tools/{tool}/settings — merge, tidak menghapus key lain.
pub async fn tool_settings_put(
    State(state): State<Arc<Components>>,
    Path(tool): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let tool = validate_tool(&tool)?;
    let Some(patch) = body.as_object() else {
        return Err(ApiError::bad("settings must be an object"));
    };
    let mut snap = (*state.loader.snapshot()).clone();
    let merged = {
        let target = tool_settings_mut(extra_map(&mut snap), tool);
        for (key, value) in patch {
            target.insert(key.clone(), value.clone());
        }
        Value::Object(target.clone())
    };
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!({ "settings": merged })))
}

#[derive(Clone, Copy, Debug, Default)]
struct HeadroomState {
    running: bool,
    configured: bool,
}

static HEADROOM: OnceLock<Mutex<HeadroomState>> = OnceLock::new();

fn headroom() -> &'static Mutex<HeadroomState> {
    HEADROOM.get_or_init(|| Mutex::new(HeadroomState::default()))
}

fn headroom_bin() -> Option<String> {
    std::env::var("HEADROOM_BIN")
        .ok()
        .filter(|bin| !bin.is_empty())
}

fn headroom_view(state: &HeadroomState) -> Value {
    json!({
        "running": state.running,
        "configured": state.configured,
        "managedPid": Value::Null,
    })
}

/// GET /api/headroom/status. `reachable` = layanan di alamat yang tersimpan benar-benar menjawab.
pub async fn headroom_status(State(state): State<Arc<Components>>) -> Json<Value> {
    let snap = state.loader.snapshot();
    let url = crate::token_saver::headroom::address(snap.settings.extra["headroomUrl"].as_str());
    let probe = crate::outbound::client().get(format!("{url}/health")).timeout(Duration::from_secs(2));
    let reachable = probe.send().await.is_ok_and(|answer| answer.status().is_success());
    let state = headroom().lock().unwrap_or_else(|e| e.into_inner());
    let mut view = headroom_view(&state);
    view["url"] = json!(url);
    view["reachable"] = json!(reachable);
    Json(view)
}

fn spawn_headroom() {
    let Some(bin) = headroom_bin() else {
        return;
    };
    // ponytail: best-effort spawn, tidak ditunggu & pid tidak dilacak.
    // Upgrade: child handle + probe /health sebelum menandai running.
    if let Err(err) = std::process::Command::new(bin).spawn() {
        tracing::warn!("headroom spawn failed: {err}");
    }
}

/// POST /api/headroom/start.
pub async fn headroom_start() -> Json<Value> {
    let configured = headroom_bin().is_some();
    spawn_headroom();
    let mut state = headroom().lock().unwrap_or_else(|e| e.into_inner());
    state.running = true;
    state.configured = configured;
    Json(json!({ "success": true, "state": headroom_view(&state) }))
}

/// POST /api/headroom/stop.
pub async fn headroom_stop() -> Json<Value> {
    let mut state = headroom().lock().unwrap_or_else(|e| e.into_inner());
    state.running = false;
    Json(json!({ "success": true, "state": headroom_view(&state) }))
}

/// POST /api/headroom/restart.
pub async fn headroom_restart() -> Json<Value> {
    let _ = headroom_stop().await;
    headroom_start().await
}

/// GET /api/headroom/extras.
pub async fn headroom_extras(State(state): State<Arc<Components>>) -> Json<Value> {
    let snap = state.loader.snapshot();
    let extras = snap
        .settings
        .extra
        .get("headroomExtras")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Json(json!({ "extras": extras }))
}

#[derive(Clone, Copy, Debug, Default)]
struct TunnelState {
    enabled: bool,
}

static TUNNEL: OnceLock<Mutex<TunnelState>> = OnceLock::new();

fn tunnel() -> &'static Mutex<TunnelState> {
    TUNNEL.get_or_init(|| Mutex::new(TunnelState::default()))
}

fn tunnel_status(enabled: bool) -> &'static str {
    if enabled {
        "enabled"
    } else {
        "disabled"
    }
}

/// GET /api/tunnel/status.
pub async fn tunnel_status_get() -> Json<Value> {
    let state = tunnel().lock().unwrap_or_else(|e| e.into_inner());
    Json(json!({
        "enabled": state.enabled,
        "status": tunnel_status(state.enabled),
    }))
}

/// POST /api/tunnel/enable.
pub async fn tunnel_enable() -> Json<Value> {
    let mut state = tunnel().lock().unwrap_or_else(|e| e.into_inner());
    state.enabled = true;
    Json(json!({ "success": true, "status": tunnel_status(state.enabled) }))
}

/// POST /api/tunnel/disable.
pub async fn tunnel_disable() -> Json<Value> {
    let mut state = tunnel().lock().unwrap_or_else(|e| e.into_inner());
    state.enabled = false;
    Json(json!({ "success": true, "status": tunnel_status(state.enabled) }))
}

/// GET /api/tunnel/tailscale-check — hanya probe `version`, perintah lain tidak
/// dijalankan.
pub async fn tunnel_tailscale_check() -> Json<Value> {
    let installed = if let Ok(bin) = std::env::var("TAILSCALE_BIN") {
        // ponytail: satu probe best-effort dengan timeout; daemon tidak diperiksa
        // dan tidak ada install/enable/disable. Upgrade: probe socket + login state.
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            tokio::task::spawn_blocking(move || {
                std::process::Command::new(bin)
                    .arg("version")
                    .output()
                    .map(|out| out.status.success())
                    .unwrap_or(false)
            }),
        )
        .await
        .unwrap_or(Ok(false))
        .unwrap_or(false)
    } else {
        false
    };
    Json(json!({ "installed": installed, "running": false }))
}
