//! Port deploy proxy-pools + update versi dari 9router.
//! Contract-only: CLI nyata hanya dipanggil bila env `*_BIN` diset eksplisit.
//! Path 9router asli: `POST /api/proxy-pools/{platform}-deploy` (tanpa `{id}`,
//! source membuat pool baru). Di sini memakai path `{id}/deploy/{platform}`
//! sesuai kontrak tugas supaya keberadaan pool bisa dicek (404).

use crate::{ApiError, ApiResult, Components, Snapshot};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::Uri;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;

const PLATFORMS: &[&str] = &["vercel", "netlify", "deno", "cloudflare"];

/// Path relatif terhadap `/api`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/proxy-pools/{id}/deploy/{platform}", axum::routing::post(deploy))
        // Path asli 9router: source membuat pool baru lalu mendeploy.
        // Static routes menghindari konflik matchit dengan `/proxy-pools/{id}`.
        .route("/proxy-pools/vercel-deploy", axum::routing::post(deploy_new))
        .route("/proxy-pools/netlify-deploy", axum::routing::post(deploy_new))
        .route("/proxy-pools/deno-deploy", axum::routing::post(deploy_new))
        .route("/proxy-pools/cloudflare-deploy", axum::routing::post(deploy_new))
        .route("/version/update", axum::routing::post(version_update))
}

fn env_bin(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|bin| !bin.is_empty())
}

fn pool_exists(snap: &Snapshot, id: &str) -> bool {
    snap.proxy_pools
        .iter()
        .any(|pool| pool.get("id").and_then(Value::as_str) == Some(id))
}

fn parse_body(bytes: &Bytes) -> Value {
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(bytes).unwrap_or(Value::Null)
    }
}

/// Argumen diambil dari payload route 9router (`projectName`/`siteName`,
/// `orgDomain`, `accountId`). Token API sengaja tidak diteruskan ke argv.
fn deploy_args(platform: &str, id: &str, body: &Value) -> Vec<String> {
    let name = body
        .get("projectName")
        .or_else(|| body.get("siteName"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(id);
    let mut args = vec!["deploy".to_owned(), name.to_owned()];
    match platform {
        "deno" => {
            if let Some(org) = body.get("orgDomain").and_then(Value::as_str) {
                args.push("--org".into());
                args.push(org.to_owned());
            }
        }
        "cloudflare" => {
            if let Some(account) = body.get("accountId").and_then(Value::as_str) {
                args.push("--account".into());
                args.push(account.to_owned());
            }
        }
        _ => {}
    }
    args
}

fn unsupported(action: &str) -> Json<Value> {
    Json(json!({
        "success": false,
        "error": format!("{action} requires native CLI"),
        "code": "UNSUPPORTED",
    }))
}

/// POST /api/proxy-pools/{id}/deploy/{platform}.
pub async fn deploy(
    State(state): State<Arc<Components>>,
    Path((id, platform)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult {
    if !PLATFORMS.contains(&platform.as_str()) {
        return Err(ApiError::not_found("Deploy platform not found"));
    }
    // Jangan kembalikan objek pool: `proxyUrl` bisa berisi user:pass.
    if !pool_exists(&state.loader.snapshot(), &id) {
        return Err(ApiError::not_found("Proxy pool not found"));
    }

    let Some(bin) = env_bin(&format!("DEPLOY_{}_BIN", platform.to_uppercase())) else {
        // ponytail: source memanggil API Vercel/Netlify/Deno/Cloudflare lewat HTTP;
        // di sini tidak ada fetch/jaringan. Upgrade: wrapper CLI asli + polling
        // status deployment bila env bin tersedia di lingkungan produksi.
        return Ok(unsupported("deploy"));
    };
    let body = parse_body(&body);
    // ponytail: fire-and-forget, pid tidak dilacak. Upgrade: child handle +
    // polling hasil deploy sebelum menandai success.
    if std::process::Command::new(bin)
        .args(deploy_args(&platform, &id, &body))
        .spawn()
        .is_err()
    {
        // ponytail: jangan log error mentah — bisa memuat path/argumen sensitif.
        tracing::warn!("{platform} deploy spawn failed");
        return Ok(unsupported("deploy"));
    }
    Ok(Json(json!({ "success": true, "platform": platform })))
}

/// POST /api/proxy-pools/{platform}-deploy — path asli 9router.
/// Membuat pool baru dari body, lalu mengembalikan kontrak deploy stub.
pub async fn deploy_new(
    State(state): State<Arc<Components>>,
    uri: Uri,
    body: Bytes,
) -> ApiResult {
    let action = uri.path().rsplit('/').next().unwrap_or_default();
    let platform = action
        .strip_suffix("-deploy")
        .filter(|name| PLATFORMS.contains(name))
        .ok_or_else(|| ApiError::not_found("Deploy platform not found"))?;
    let body = parse_body(&body);
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let proxy_url = body
        .get("proxyUrl")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    if name.is_empty() {
        return Err(ApiError::bad("Name is required"));
    }
    if proxy_url.is_empty() {
        return Err(ApiError::bad("Proxy URL is required"));
    }

    let id = crate::oauth::common::new_id("pool");
    let now = crate::oauth::common::now_iso();
    let pool = json!({
        "id": id,
        "name": name,
        "proxyUrl": proxy_url,
        "noProxy": body.get("noProxy").and_then(Value::as_str).unwrap_or_default(),
        "isActive": body.get("isActive").and_then(Value::as_bool).unwrap_or(true),
        "strictProxy": body.get("strictProxy").and_then(Value::as_bool).unwrap_or(false),
        "type": PLATFORMS.iter().find(|p| **p == platform).copied().unwrap_or("http"),
        "createdAt": now,
        "updatedAt": now,
    });
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.proxy_pools.push(pool);
    state.config.save(&snap)?;
    state.loader.invalidate();

    Ok(Json(json!({
        "success": false,
        "error": "deploy requires native CLI",
        "code": "UNSUPPORTED",
        "platform": platform,
        "pool": { "id": id, "name": name },
    })))
}

/// POST /api/version/update — source menjalankan updater detached lalu exit.
pub async fn version_update() -> Json<Value> {
    let Some(bin) = env_bin("UPDATE_BIN") else {
        // ponytail: tanpa updater native tidak ada fetch URL klien, tidak ada
        // shell, tidak ada process::exit. Upgrade: wrapper updater resmi yang
        // terverifikasi (bukan URL arbitrer) bila env UPDATE_BIN diset.
        return unsupported("update");
    };
    // ponytail: fire-and-forget tanpa exit — test butuh server hidup.
    // Upgrade: detached child + status endpoint sebelum menghentikan server.
    if std::process::Command::new(bin).arg("update").spawn().is_err() {
        tracing::warn!("updater spawn failed");
        return unsupported("update");
    }
    Json(json!({ "success": true, "message": "Updater started" }))
}
