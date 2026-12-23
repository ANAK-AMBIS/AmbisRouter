//! Dashboard Svelte yang tertanam di exe. `WEB_DIST` menunjuk ke folder lain saat pengembangan.

use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{Method, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::services::{ServeDir, ServeFile};

#[derive(RustEmbed)]
#[folder = "web/dist"]
#[allow_missing = true]
struct Assets;

const NOT_BUILT: &str = "<!doctype html><meta charset=utf-8><title>AmbisRouter</title>\
<p>Dashboard belum ikut di-build. Jalankan <code>npm ci && npm run build</code> di folder \
<code>web</code>, lalu build ulang exe. API di <code>/v1</code> tetap jalan.";

/// Penangkap terakhir: file dashboard, atau `index.html` untuk alamat lain.
pub fn with_dashboard(router: Router<Arc<crate::Components>>) -> Router<Arc<crate::Components>> {
    match std::env::var("WEB_DIST").ok().filter(|dir| !dir.is_empty()) {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            let index = ServeFile::new(dir.join("index.html"));
            router.fallback_service(ServeDir::new(dir).fallback(index))
        }
        None => router.fallback(embedded),
    }
}

async fn embedded(method: Method, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    // Salah ketik alamat API harus terlihat sebagai 404, bukan halaman HTML berstatus 200.
    if ["v1", "api"].contains(&path.split('/').next().unwrap_or_default()) {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if let Some(response) = file(path) {
        return response;
    }
    // Berkas yang hilang (gambar, skrip) tetap 404; alamat halaman dilayani index.html.
    if path.rsplit('/').next().is_some_and(|name| name.contains('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    file("index.html").unwrap_or_else(|| Html(NOT_BUILT).into_response())
}

fn file(path: &str) -> Option<Response> {
    let asset = Assets::get(path)?;
    // Nama di /assets memuat hash isi, jadi aman disimpan selamanya.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let headers = [(CONTENT_TYPE, asset.metadata.mimetype().to_owned()), (CACHE_CONTROL, cache.to_owned())];
    Some((headers, Body::from(asset.data.into_owned())).into_response())
}
