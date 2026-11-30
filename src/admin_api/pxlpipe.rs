//! Parity endpoint pxlpipe (token saver) dari 9router.
//! Contract-only: state in-memory, tidak membaca file install, tidak spawn
//! proses kecuali `PXL_PIPE_BIN` diset eksplisit.

use crate::Components;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_LOGS: usize = 200;

#[derive(Debug, Default)]
struct PxlState {
    installed: bool,
    running: bool,
    started_at: Option<Instant>,
    requests: u64,
    errors: u64,
}

static PXL: OnceLock<Mutex<PxlState>> = OnceLock::new();
static LOGS: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

fn pxl() -> &'static Mutex<PxlState> {
    PXL.get_or_init(|| Mutex::new(PxlState::default()))
}

fn logs() -> &'static Mutex<VecDeque<String>> {
    LOGS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/pxpipe/health", get(health))
        .route("/pxpipe/status", get(status))
        .route("/pxpipe/start", post(start))
        .route("/pxpipe/stop", post(stop))
        .route("/pxpipe/restart", post(restart))
        .route("/pxpipe/stats", get(stats))
        .route("/pxpipe/logs", get(log_list))
        .route("/pxpipe/install", post(install))
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn uptime_ms(state: &PxlState) -> u64 {
    state
        .started_at
        .map(|t| t.elapsed().as_millis() as u64)
        .unwrap_or(0)
}

/// Entri log hanya berisi timestamp + aksi; tidak pernah nilai env/secret.
fn push_log(action: &str) {
    let mut entries = lock(logs());
    if entries.len() >= MAX_LOGS {
        entries.pop_front();
    }
    entries.push_back(format!("{} {action}", now_ms()));
}

fn status_view(state: &PxlState) -> Value {
    json!({
        "installed": state.installed,
        "installing": false,
        "running": state.running,
        "managedPid": Value::Null,
        "uptimeMs": uptime_ms(state),
    })
}

fn spawn_pxlpipe() {
    let Some(bin) = env_var("PXL_PIPE_BIN") else {
        return;
    };
    // ponytail: spawn best-effort fire-and-forget; pid tidak dilacak dan child
    // tidak dibunuh saat stop. Upgrade: child handle + probe health sebelum
    // menandai running, plus terminasi eksplisit saat stop.
    if std::process::Command::new(bin).spawn().is_err() {
        tracing::warn!("pxlpipe spawn failed");
    }
}

/// GET /api/pxpipe/health. Tanpa proses tidak ada probe jaringan sama sekali.
pub async fn health() -> Json<Value> {
    if !lock(pxl()).running {
        return Json(json!({ "healthy": false, "reachable": false }));
    }
    let reachable = match env_var("PXL_PIPE_URL") {
        Some(url) => probe(&url).await,
        None => false,
    };
    Json(json!({ "healthy": reachable, "reachable": reachable }))
}

/// ponytail: hanya probe GET /health dengan timeout 1 detik; tidak ada retry
/// atau pembacaan body. Upgrade: validasi schema response bila dikontrakkan.
async fn probe(base: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
    else {
        return false;
    };
    let url = format!("{}/health", base.trim_end_matches('/'));
    tokio::time::timeout(Duration::from_secs(1), client.get(url).send())
        .await
        .ok()
        .and_then(|res| res.ok())
        .is_some_and(|res| res.status().is_success())
}

/// GET /api/pxpipe/status.
pub async fn status() -> Json<Value> {
    let state = lock(pxl());
    Json(status_view(&state))
}

/// POST /api/pxpipe/start.
pub async fn start() -> Json<Value> {
    let installed = env_var("PXL_PIPE_BIN").is_some();
    spawn_pxlpipe();
    let mut state = lock(pxl());
    state.installed = installed;
    state.running = true;
    state.started_at = Some(Instant::now());
    push_log("start");
    Json(json!({ "success": true, "state": status_view(&state) }))
}

/// POST /api/pxpipe/stop — flag state saja; proses child tidak dihentikan.
pub async fn stop() -> Json<Value> {
    let mut state = lock(pxl());
    state.running = false;
    state.started_at = None;
    push_log("stop");
    Json(json!({ "success": true, "state": status_view(&state) }))
}

/// POST /api/pxpipe/restart — reset state lalu spawn ulang bila diizinkan.
pub async fn restart() -> Json<Value> {
    let installed = env_var("PXL_PIPE_BIN").is_some();
    spawn_pxlpipe();
    let mut state = lock(pxl());
    state.installed = installed;
    state.running = true;
    state.started_at = Some(Instant::now());
    push_log("restart");
    Json(json!({ "success": true, "state": status_view(&state) }))
}

/// GET /api/pxpipe/stats — counters tidak pernah diinkrementasi endpoint ini.
pub async fn stats() -> Json<Value> {
    let state = lock(pxl());
    Json(json!({
        "stats": {
            "requests": state.requests,
            "errors": state.errors,
            "uptimeMs": uptime_ms(&state),
        }
    }))
}

/// GET /api/pxpipe/logs — ring buffer in-memory, tanpa secret.
pub async fn log_list() -> Json<Value> {
    let entries = lock(logs());
    Json(json!({ "logs": entries.iter().cloned().collect::<Vec<_>>() }))
}

/// POST /api/pxpipe/install.
pub async fn install() -> Json<Value> {
    // ponytail: install butuh native installer/npm; tidak diport.
    // Upgrade: allowlist installer dengan timeout bila diizinkan eksplisit.
    Json(json!({
        "success": false,
        "error": "install requires native installer",
        "code": "UNSUPPORTED",
    }))
}
