//! Aplikasi Laravel Rust: siklus hidup server, middleware, dan `/up`.
//!
//! Gateway (`crate::router`) dipasang sebagai rute di dalamnya. Rute baru yang ditulis dengan
//! gaya Laravel cukup ditambahkan di `with_routing`; rute yang lebih spesifik selalu menang.

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use axum::Router;
use laravel::config::Env;
use laravel::http::middleware::{
    ConvertEmptyStringsToNull, HandleCors, LimitBody, LimitUploads, SpoofMethods, Timeout,
    TrimStrings, TrustHosts,
};
use laravel::Application;
use std::path::Path;
use tower::ServiceExt;

/// `database` dipakai bersama gateway, jadi rute gaya Laravel bisa langsung memakai `laravel::db`.
pub fn application(gateway: Router, database: &Path) -> Application {
    Application::configure()
        // Hanya nilai di sini yang dibaca. Tanpa ini, `.env` di folder tempat exe dijalankan
        // (misalnya milik proyek Laravel lain) ikut mengatur server.
        .replace_env(Env::from_iter([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", &database_url(database)),
            ("APP_NAME", "AmbisRouter"),
            ("APP_ENV", "production"),
            ("APP_DEBUG", "false"),
            ("SESSION_DRIVER", "cookie"),
            ("CACHE_STORE", "memory"),
            ("QUEUE_CONNECTION", "sync"),
            ("SERVER_SHUTDOWN_TIMEOUT", "5"),
        ]))
        .with_middleware(|middleware, _| {
            // Isi request diteruskan ke provider apa adanya, jadi tidak boleh dirapikan.
            middleware.remove::<TrimStrings>();
            middleware.remove::<ConvertEmptyStringsToNull>();
            middleware.remove::<SpoofMethods>();
            // CORS bawaan membuka /api ke semua origin; `local_guard` yang memutuskan di sini.
            middleware.remove::<HandleCors>();
            middleware.remove::<TrustHosts>();
        })
        .with_routing(move |route, _| {
            route.health("/up");
            route.routes(move |route| {
                let root = gateway.clone();
                // Bawaan Laravel: body 2 MB dan 30 detik per request. Konteks panjang, gambar, dan
                // jawaban model bisa lebih dari itu; batas body gateway ada di MAX_BODY_BYTES.
                let unlimited = || (LimitBody::none(), LimitUploads::none(), Timeout::none());
                route
                    .any("/", move |request: Request| forward(root.clone(), request))
                    .middleware(unlimited());
                let rest = gateway.clone();
                route
                    .any("/{*path}", move |request: Request| forward(rest.clone(), request))
                    .middleware(unlimited());
            });
        })
        .create()
}

fn database_url(path: &Path) -> String {
    // Karakter yang punya arti di URL; nama folder boleh memakainya.
    let path = path.to_string_lossy().replace('%', "%25").replace('?', "%3F").replace('#', "%23");
    format!("sqlite://{path}?mode=rw&journal_mode=wal")
}

/// Teruskan request ke gateway tanpa sisa routing Laravel: parameter `{*path}` yang terbawa
/// akan membuat `Path<String>` di handler gateway salah hitung.
async fn forward(gateway: Router, request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    parts.extensions = Default::default();
    match gateway.oneshot(Request::from_parts(parts, Body::new(body))).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
}
