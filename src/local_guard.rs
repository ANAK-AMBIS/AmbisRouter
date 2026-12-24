//! Pagar untuk server yang jalan di komputer sendiri.
//!
//! Bind ke 127.0.0.1 saja belum cukup: situs yang dibuka di browser tetap bisa menembak
//! `http://127.0.0.1:20128` (CSRF) atau mengarahkan domainnya sendiri ke 127.0.0.1
//! (DNS rebinding). Karena itu `Host` dan `Origin` diperiksa di setiap request.

use axum::body::Body;
use axum::extract::State;
use axum::http::header::{HOST, ORIGIN};
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct AllowedHosts {
    /// Server sengaja dibuka ke jaringan (`HOST` bukan loopback), jadi alamat IP apa pun sah.
    /// Domain asing tetap ditolak: rebinding selalu memakai nama domain, bukan IP.
    pub any_ip: bool,
    pub names: Vec<String>,
}

impl AllowedHosts {
    /// `HOST` (alamat bind) dan `ALLOWED_HOSTS` (nama tambahan, dipisah koma).
    pub fn from_env() -> Self {
        let names = std::env::var("ALLOWED_HOSTS").unwrap_or_default();
        Self {
            any_ip: bind_host().is_ok_and(|ip| !ip.is_loopback()),
            names: names
                .split(',')
                .map(|name| name.trim().to_ascii_lowercase())
                .filter(|name| !name.is_empty())
                .collect(),
        }
    }

    fn allows(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host == "localhost" || host.ends_with(".localhost") || self.names.contains(&host) {
            return true;
        }
        host.trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || self.any_ip)
    }
}

/// Alamat bind dari `HOST`. Default loopback, jadi perangkat lain tidak bisa masuk.
pub fn bind_host() -> Result<IpAddr, String> {
    match std::env::var("HOST").ok().as_deref().map(str::trim) {
        None | Some("") | Some("localhost") => Ok(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        Some(raw) => raw
            .parse()
            .map_err(|_| format!("HOST harus alamat IP, misalnya 127.0.0.1 atau 0.0.0.0 (sekarang: {raw})")),
    }
}

/// `PORT`, atau 20128 seperti 9router.
pub fn port() -> Result<u16, String> {
    match std::env::var("PORT").ok().filter(|p| !p.is_empty()) {
        Some(raw) => raw.parse().map_err(|_| format!("PORT harus angka 1-65535 (sekarang: {raw})")),
        None => Ok(20128),
    }
}

/// Alamat router yang bisa dibuka dari komputer ini sendiri.
pub fn own_address() -> String {
    let host = bind_host().ok().filter(|ip| !ip.is_unspecified()).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    format!("http://{}", SocketAddr::new(host, port().unwrap_or(20128)))
}

/// `example.com:80` → `example.com`, `[::1]:80` → `[::1]`.
fn host_name(authority: &str) -> &str {
    if authority.starts_with('[') {
        return authority.find(']').map_or(authority, |end| &authority[..=end]);
    }
    authority.split(':').next().unwrap_or(authority)
}

fn origin_ok(allowed: &AllowedHosts, origin: &str, host: &str, path: &str) -> bool {
    let is_v1 = path == "/v1" || path.starts_with("/v1/");
    match origin.split_once("://") {
        Some(("http" | "https", authority)) => {
            // Dashboard hanya boleh dipanggil oleh halamannya sendiri. `/v1` juga oleh aplikasi
            // web lain di komputer yang sama.
            authority.eq_ignore_ascii_case(host) || (is_v1 && allowed.allows(host_name(authority)))
        }
        // `app://`, `vscode-webview://`, dan sejenisnya: aplikasi desktop, bukan situs web.
        Some(_) => is_v1,
        // "null": iframe sandbox atau file lokal.
        None => false,
    }
}

pub async fn require_local(
    State(allowed): State<Arc<AllowedHosts>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| req.uri().authority().map(|a| a.as_str()))
        .unwrap_or_default();
    if !allowed.allows(host_name(host)) {
        return reject("host tidak dikenal; tambahkan ke ALLOWED_HOSTS kalau memang milikmu");
    }

    let path = req.uri().path();
    // IdP mengirim hasil login SAML lewat form POST dari situsnya; isinya diverifikasi tanda tangan.
    if path != "/api/auth/saml/acs" {
        if let Some(origin) = req.headers().get(ORIGIN) {
            if !origin.to_str().is_ok_and(|o| origin_ok(&allowed, o, host, path)) {
                return reject("origin tidak diizinkan");
            }
        }
    }
    next.run(req).await
}

fn reject(message: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({ "error": message }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> AllowedHosts {
        AllowedHosts { any_ip: false, names: vec!["router.rumah".into()] }
    }

    #[test]
    fn hosts() {
        for ok in ["localhost", "127.0.0.1", "[::1]", "app.localhost", "ROUTER.rumah"] {
            assert!(local().allows(ok), "{ok}");
        }
        for bad in ["evil.com", "192.168.1.5", "127.0.0.1.evil.com", "localhost.evil.com", ""] {
            assert!(!local().allows(bad), "{bad}");
        }
        let open = AllowedHosts { any_ip: true, names: vec![] };
        assert!(open.allows("192.168.1.5"));
        assert!(!open.allows("evil.com"));
    }

    #[test]
    fn host_name_strips_port() {
        assert_eq!(host_name("localhost:20128"), "localhost");
        assert_eq!(host_name("[::1]:20128"), "[::1]");
    }

    #[test]
    fn origins() {
        let host = "localhost:20128";
        let check = |origin, path| origin_ok(&local(), origin, host, path);
        assert!(check("http://localhost:20128", "/api/settings"));
        assert!(!check("http://localhost:3000", "/api/settings"));
        assert!(!check("https://evil.com", "/api/settings"));
        assert!(!check("null", "/v1/chat/completions"));
        assert!(check("http://localhost:3000", "/v1/chat/completions"));
        assert!(check("app://obsidian.md", "/v1/chat/completions"));
        assert!(!check("https://evil.com", "/v1/chat/completions"));
        assert!(!check("app://obsidian.md", "/api/settings"));
    }
}
