//! Transport upstream: HTTP fetch + proxy + pipeline SSE — port dari
//! `open-sse/utils/proxyFetch.js`, `open-sse/executors/base.js` (semantik timeout
//! connect), `open-sse/utils/sseConstants.js`, `open-sse/utils/sse.js` dan semantik
//! decode streaming `open-sse/utils/stream.js`.
//!
//! Semuanya bisa diuji tanpa jaringan: parser proxy, parser NO_PROXY, decoder UTF-8
//! inkremental, frame parser SSE, dan formatter frame SSE adalah fungsi murni.
//! Fungsi jaringan (`fetch`, `fetch_stream`) dibatasi timeout connect (lihat
//! `FETCH_CONNECT_TIMEOUT_MS`, default 60s) dan **tanpa** timeout total supaya
//! streaming panjang tidak terpotong; watchdog stall stream adalah pekerjaan Fase 4.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;

/// `MEMORY_CONFIG.proxyDispatchersMaxSize` — batas cache klien per-proxy.
pub const PROXY_CLIENTS_MAX_SIZE: usize = 20;
/// `MEMORY_CONFIG.dnsCacheTtlMs` — TTL entri cache klien (DNS di-resolve saat klien dibuat).
pub const DNS_CACHE_TTL_MS: u64 = 5 * 60 * 1000;
/// Nama env `FETCH_CONNECT_TIMEOUT_MS` (`open-sse/config/runtimeConfig.js`).
pub const FETCH_CONNECT_TIMEOUT_MS_ENV: &str = "FETCH_CONNECT_TIMEOUT_MS";
/// Default `FETCH_CONNECT_TIMEOUT_MS` di referensi (60 detik).
pub const FETCH_CONNECT_TIMEOUT_MS_DEFAULT: u64 = 60 * 1000;

/// Sentinel akhir stream OpenAI (`open-sse/utils/sseConstants.js`).
pub const SSE_DONE: &str = "data: [DONE]\n\n";

/// Error transport. `ConnectTimeout` dipisah supaya lapisan retry (Fase 4) bisa
/// membedakannya dari error jaringan biasa — di referensi `base.js` ini adalah
/// `AbortError` internal yang dikonversi jadi error retryable.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("fetch connect timeout after {0}ms")]
    ConnectTimeout(u64),
    #[error("request error: {0}")]
    Request(String),
    #[error("stream error: {0}")]
    Stream(String),
}

/// Konfigurasi proxy eksplisit (port `proxyOptions` di `proxyAwareFetch`).
/// Diterima dari caller (config/pool runtime), tidak pernah dibaca dari DB di sini.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub enabled: bool,
    pub url: String,
    /// `noProxy` — pattern dipisah koma, matching suffix (lihat `should_bypass_by_no_proxy`).
    pub no_proxy: Vec<String>,
    pub username: String,
    pub password: String,
}

impl ProxyConfig {
    /// Tanpa proxy apa pun, termasuk yang dari env.
    pub fn direct() -> Self {
        Self { enabled: true, url: "direct".into(), no_proxy: vec!["*".into()], ..Default::default() }
    }

    /// Gabungan `resolveConnectionProxyUrl` + `getEnvProxyUrl` untuk satu target:
    /// proxy eksplisit dulu; kalau tidak aktif, jatuh ke env. Hasil keduanya tetap
    /// lolos filter NO_PROXY (`shouldBypassByNoProxy` menang di kedua jalur).
    pub fn resolve_for(&self, target_url: &str) -> Option<String> {
        let host = host_of(target_url)?;
        if self.enabled && !self.url.is_empty() {
            if should_bypass_by_no_proxy(&host, &self.no_proxy.join(",")) {
                return None;
            }
            return Some(normalize_proxy_url(&self.url));
        }
        let env = env_proxy_for(target_url)?;
        if should_bypass_by_no_proxy(&host, &env.no_proxy) {
            return None;
        }
        Some(normalize_proxy_url(&env.proxy))
    }

    /// Ambil dari pool runtime (`proxyPools`, bentuk `serde_json::Value`).
    /// Bentuk fleksibel: string proxy mentah, atau objek
    /// `{isActive|enabled, proxyUrl|url, noProxy|no_proxy, username, password}`.
    pub fn from_pool(pool: &Value) -> ProxyConfig {
        match pool {
            Value::String(s) => ProxyConfig {
                enabled: !s.trim().is_empty(),
                url: s.trim().to_string(),
                ..Default::default()
            },
            Value::Object(map) => {
                let get_str = |keys: &[&str]| -> String {
                    keys.iter()
                        .find_map(|k| map.get(*k))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string()
                };
                let no_proxy_raw = match map.get("noProxy").or_else(|| map.get("no_proxy")) {
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(","),
                    _ => get_str(&["noProxy", "no_proxy", "connectionNoProxy"]),
                };
                let enabled = map
                    .get("enabled")
                    .or_else(|| map.get("isActive"))
                    .or_else(|| map.get("connectionProxyEnabled"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true)
                    && !get_str(&["url", "proxyUrl", "connectionProxyUrl"]).is_empty();
                ProxyConfig {
                    enabled,
                    url: get_str(&["url", "proxyUrl", "connectionProxyUrl"]),
                    no_proxy: split_no_proxy(&no_proxy_raw),
                    username: get_str(&["username", "user"]),
                    password: get_str(&["password", "pass"]),
                }
            }
            _ => ProxyConfig::default(),
        }
    }
}

/// Jalan keluar satu koneksi: langsung, lewat proxy, atau lewat relay milik pengguna.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProxyRoute {
    /// Tanpa proxy khusus; proxy dari env tetap berlaku.
    #[default]
    Direct,
    /// `strict` berarti request tidak boleh keluar lewat IP asli walau proxy-nya mati.
    Proxy { config: ProxyConfig, strict: bool },
    /// Relay vercel/cloudflare/deno/netlify: request dikirim ke relay, tujuan asli di header.
    Relay { url: String },
    /// Pool wajib dipakai tetapi tidak bisa dipakai.
    Refused(String),
}

impl ProxyRoute {
    /// `resolveConnectionProxyConfig`: pool koneksi, lalu proxy lama milik koneksi, lalu langsung.
    pub fn for_connection(provider_specific_data: &Value, pools: &[Value]) -> Self {
        let text = |v: &Value, key: &str| v[key].as_str().unwrap_or("").trim().to_string();
        let pool_id = text(provider_specific_data, "proxyPoolId");
        let mut strict = false;
        if !pool_id.is_empty() && pool_id != "__none__" {
            if let Some(pool) = pools.iter().find(|p| p["id"].as_str() == Some(&pool_id)) {
                strict = pool["strictProxy"].as_bool() == Some(true);
                let config = ProxyConfig::from_pool(pool);
                if config.enabled {
                    return match pool["type"].as_str() {
                        Some("vercel" | "cloudflare" | "deno" | "netlify") => {
                            Self::Relay { url: config.url }
                        }
                        _ => Self::Proxy { config, strict },
                    };
                }
            }
        }
        if provider_specific_data["connectionProxyEnabled"].as_bool() == Some(true) {
            let config = ProxyConfig::from_pool(&serde_json::json!({
                "url": provider_specific_data["connectionProxyUrl"],
                "noProxy": provider_specific_data["connectionNoProxy"],
            }));
            if config.enabled {
                return Self::Proxy { config, strict };
            }
        }
        if strict {
            return Self::Refused(
                "Proxy pool koneksi ini wajib dipakai, tetapi pool-nya mati atau tanpa alamat".into(),
            );
        }
        Self::Direct
    }
}

/// `ProxyConfig::from_env` — parser env runtime: HTTPS_PROXY (target https:) /
/// HTTP_PROXY (lainnya), ALL_PROXY sebagai fallback keduanya, NO_PROXY sebagai bypass.
/// Semantik persis `getEnvProxyUrl` di `proxyFetch.js`.
pub fn from_env() -> ProxyConfig {
    let url = first_env(&["HTTPS_PROXY", "https_proxy"])
        .or_else(|| first_env(&["HTTP_PROXY", "http_proxy"]))
        .or_else(|| first_env(&["ALL_PROXY", "all_proxy"]))
        .unwrap_or_default();
    let no_proxy = first_env(&["NO_PROXY", "no_proxy"]).unwrap_or_default();
    ProxyConfig {
        enabled: !url.is_empty(),
        url,
        no_proxy: split_no_proxy(&no_proxy),
        username: String::new(),
        password: String::new(),
    }
}

/// Hasil env-proxy untuk satu target (proxy + NO_PROXY aktif saat itu).
struct EnvProxy {
    proxy: String,
    no_proxy: String,
}

/// `getEnvProxyUrl` — HTTPS_PROXY menang untuk target `https:`, HTTP_PROXY untuk
/// lainnya; ALL_PROXY fallback keduanya; NO_PROXY membypass semuanya.
fn env_proxy_for(target_url: &str) -> Option<EnvProxy> {
    let protocol = url_protocol(target_url)?;
    let (proxy, no_proxy) = if protocol == "https:" {
        (
            first_env(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]),
            first_env(&["NO_PROXY", "no_proxy"]),
        )
    } else {
        (
            first_env(&["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]),
            first_env(&["NO_PROXY", "no_proxy"]),
        )
    };
    Some(EnvProxy {
        proxy: proxy?,
        no_proxy: no_proxy.unwrap_or_default(),
    })
}

fn first_env(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn split_no_proxy(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .collect()
}

/// `shouldBypassByNoProxy` — `*` bypass semua; `.domain` cocok suffix atau host
/// persis tanpa titik; selain itu host persis atau suffix `.domain`.
pub fn should_bypass_by_no_proxy(host: &str, no_proxy: &str) -> bool {
    let host = host.trim().to_lowercase();
    if host.is_empty() {
        return false;
    }
    split_no_proxy(no_proxy).iter().any(|pattern| {
        pattern == "*"
            || if let Some(bare) = pattern.strip_prefix('.') {
                host.ends_with(pattern.as_str()) || host == bare
            } else {
                host == *pattern || host.ends_with(&format!(".{pattern}"))
            }
    })
}

/// Hostname dari URL target (`new URL(url).hostname`).
fn host_of(target_url: &str) -> Option<String> {
    let rest = target_url.split("://").nth(1)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?; // buang userinfo
    Some(authority.split(':').next()?.trim().to_lowercase())
}

/// Protokol URL (`new URL(url).protocol`), mis. `https:`.
fn url_protocol(target_url: &str) -> Option<String> {
    let idx = target_url.find("://")?;
    Some(target_url[..=idx].to_lowercase())
}

/// `normalizeProxyUrl` — izinkan `host:port` mentah dengan menambah `http://`;
/// URL berskema apa pun diteruskan apa adanya (persis `new URL()` di referensi).
pub fn normalize_proxy_url(proxy_url: &str) -> String {
    let raw = proxy_url.trim();
    if raw.is_empty() {
        return String::new();
    }
    if raw.contains("://") {
        raw.to_string()
    } else {
        format!("http://{raw}")
    }
}

/// Mirror `executor::FetchRequest` (Fase 3A). Ketika trait `HttpFetch` executor
/// sudah publik, `ReqwestClient` di-impl ke trait itu lewat adapter di bawah
/// (`impl_http_fetch!`) tanpa menyentuh `crates/engine/src/executor/**`.
#[derive(Debug, Clone, Default)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    /// Nama model Kiro: jawabannya bingkai biner AWS dan diubah menjadi SSE OpenAI.
    pub kiro_model: Option<String>,
}

/// Mirror `executor::FetchResponse` — body sudah UTF-8 lossy, seperti
/// `Buffer.concat(chunks).toString()` di referensi.
#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_text: String,
}

/// Klien HTTP upstream dengan cache per-proxy (port `getDispatcher` cache).
///
/// - TLS: rustls (`use_rustls_tls`), tanpa native-tls di jalur ini.
/// - Timeout connect: `FETCH_CONNECT_TIMEOUT_MS` (default 60s) per klien —
///   menutupi fase TCP+TLS; penantian headers pertama dijaga watchdog Fase 4.
/// - Tanpa total timeout: stream boleh berjalan lama; stall ditangani Fase 4.
/// - Cache klien per-proxy max 20 entri (evict oldest), TTL 5 menit.
pub struct ReqwestClient;

impl Default for ReqwestClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestClient {
    pub fn new() -> Self {
        Self
    }

    /// `proxyAwareFetch` versi non-stream: status + headers + body text.
    /// Status TIDAK dibuang di sini — lapisan executor yang memutus retry.
    pub async fn fetch(
        &self,
        req: FetchRequest,
        proxy: Option<&ProxyConfig>,
    ) -> Result<FetchResponse, TransportError> {
        let allow_private = crate::ssrf::allow_private_upstreams_from_env();
        crate::ssrf::validate_upstream_url(&req.url, allow_private)
            .map_err(|e| TransportError::Request(e.to_string()))?;
        let (client, _proxy_url) = self.client_for(&req.url, proxy, allow_private)?;
        let response = build_request(&client, &req)
            .send()
            .await
            .map_err(map_reqwest_error)?;
        let status = response.status().as_u16();
        let headers = headers_to_vec(response.headers());
        let body = response
            .text()
            .await
            .map_err(|e| TransportError::Request(describe_reqwest_error(e)))?;
        Ok(FetchResponse { status, headers, body_text: body })
    }

    /// `proxyAwareFetch` versi streaming: body upstream jadi `UpstreamStream`
    /// (decode UTF-8 inkremental + backpressure `mpsc::channel(32)`).
    /// `proxyAwareFetch` lengkap: ikuti [`ProxyRoute`] koneksi. Proxy yang tidak `strict` dan
    /// gagal dihubungi jatuh ke jalur langsung, seperti referensi.
    pub async fn fetch_via(
        &self,
        mut req: FetchRequest,
        route: &ProxyRoute,
    ) -> Result<UpstreamStream, TransportError> {
        match route {
            ProxyRoute::Direct => self.fetch_stream(req, None).await,
            ProxyRoute::Refused(reason) => Err(TransportError::Request(reason.clone())),
            ProxyRoute::Relay { url } => {
                let target = reqwest::Url::parse(&req.url)
                    .map_err(|e| TransportError::Request(format!("URL provider tidak sah: {e}")))?;
                let path = match target.query() {
                    Some(query) => format!("{}?{query}", target.path()),
                    None => target.path().to_string(),
                };
                req.headers.push(("x-relay-target".into(), target.origin().ascii_serialization()));
                req.headers.push(("x-relay-path".into(), path));
                req.url = url.clone();
                self.fetch_stream(req, None).await
            }
            ProxyRoute::Proxy { config, strict } => {
                match self.fetch_stream(req.clone(), Some(config)).await {
                    Err(error) if *strict => Err(TransportError::Request(format!(
                        "Proxy wajib dipakai tetapi gagal: {error}"
                    ))),
                    Err(_) => self.fetch_stream(req, Some(&ProxyConfig::direct())).await,
                    ok => ok,
                }
            }
        }
    }

    /// Seperti [`Self::fetch_via`] untuk request `reqwest` apa pun, termasuk body dan jawaban biner.
    pub async fn execute_via(
        &self,
        mut request: reqwest::Request,
        route: &ProxyRoute,
    ) -> Result<reqwest::Response, TransportError> {
        let (proxy, backup) = match route {
            ProxyRoute::Direct => (None, None),
            ProxyRoute::Refused(reason) => return Err(TransportError::Request(reason.clone())),
            ProxyRoute::Relay { url } => {
                let bad = || TransportError::Request("alamat relay atau tujuan tidak sah".into());
                let target = request.url().clone();
                let path = match target.query() {
                    Some(query) => format!("{}?{query}", target.path()),
                    None => target.path().to_string(),
                };
                let headers = request.headers_mut();
                headers.insert(
                    "x-relay-target",
                    target.origin().ascii_serialization().parse().map_err(|_| bad())?,
                );
                headers.insert("x-relay-path", path.parse().map_err(|_| bad())?);
                *request.url_mut() = url.parse().map_err(|_| bad())?;
                (None, None)
            }
            ProxyRoute::Proxy { config, strict } => {
                (Some(config.clone()), if *strict { None } else { request.try_clone() })
            }
        };
        let send = |request: reqwest::Request, proxy: Option<ProxyConfig>| async move {
            let allow_private = crate::ssrf::allow_private_upstreams_from_env();
            crate::ssrf::validate_upstream_url(request.url().as_str(), allow_private)
                .map_err(|e| TransportError::Request(e.to_string()))?;
            let (client, _) = self.client_for(request.url().as_str(), proxy.as_ref(), allow_private)?;
            client.execute(request).await.map_err(map_reqwest_error)
        };
        match (send(request, proxy).await, backup) {
            (Err(_), Some(request)) => send(request, Some(ProxyConfig::direct())).await,
            (result, _) => result,
        }
    }

    pub async fn fetch_stream(
        &self,
        req: FetchRequest,
        proxy: Option<&ProxyConfig>,
    ) -> Result<UpstreamStream, TransportError> {
        let allow_private = crate::ssrf::allow_private_upstreams_from_env();
        crate::ssrf::validate_upstream_url(&req.url, allow_private)
            .map_err(|e| TransportError::Request(e.to_string()))?;
        let (client, _proxy_url) = self.client_for(&req.url, proxy, allow_private)?;
        let response = build_request(&client, &req)
            .send()
            .await
            .map_err(map_reqwest_error)?;
        let status = response.status().as_u16();
        let headers = headers_to_vec(response.headers());
        // Error Kiro berupa JSON biasa; hanya jawaban sukses yang berbingkai.
        let kiro = req.kiro_model.filter(|_| status < 400);
        let decoder = match kiro {
            Some(model) => Decoder::Kiro(Box::new(crate::stream::kiro::KiroStream::new(&model))),
            None => Decoder::Text(IncrementalUtf8::new()),
        };
        Ok(UpstreamStream::new(status, headers, decoder, response.bytes_stream()))
    }

    /// Pilih klien: proxy eksplisit dulu (`resolveConnectionProxyUrl`), lalu env
    /// (`getEnvProxyUrl`) — proxy eksplisit `enabled=false` tetap jatuh ke env.
    fn client_for(
        &self,
        target_url: &str,
        proxy: Option<&ProxyConfig>,
        allow_private: bool,
    ) -> Result<(reqwest::Client, Option<String>), TransportError> {
        let proxy_url = match proxy {
            Some(cfg) => cfg.resolve_for(target_url),
            None => from_env().resolve_for(target_url),
        };
        // `http://user:sandi@host` dipisah dulu: sandi masuk header proxy, bukan URL.
        let (proxy_url, mut user, mut password) = match proxy_url {
            Some(url) => {
                let (url, user, password) = split_proxy_userinfo(&url);
                (Some(url), user, password)
            }
            None => (None, String::new(), String::new()),
        };
        if let Some(p_url) = &proxy_url {
            crate::ssrf::validate_upstream_url(p_url, allow_private)
                .map_err(|e| TransportError::Request(format!("proxy URL ditolak: {e}")))?;
            if let Some(cfg) = proxy.filter(|cfg| user.is_empty() && !cfg.username.is_empty()) {
                user = cfg.username.clone();
                password = cfg.password.clone();
            }
        }
        let client = cached_client(proxy_url.as_deref(), &user, &password, allow_private)?;
        Ok((client, proxy_url))
    }
}

/// Pisahkan userinfo dari URL proxy, dengan `%xx` dikembalikan ke karakter aslinya.
fn split_proxy_userinfo(proxy_url: &str) -> (String, String, String) {
    let plain = || (proxy_url.to_string(), String::new(), String::new());
    let Ok(mut url) = reqwest::Url::parse(proxy_url) else { return plain() };
    if url.username().is_empty() && url.password().is_none() {
        return plain();
    }
    let user = percent_decode(url.username());
    let password = percent_decode(url.password().unwrap_or(""));
    if url.set_username("").is_err() || url.set_password(None).is_err() {
        return plain();
    }
    (url.to_string(), user, password)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Timeout connect reqwest jadi `ConnectTimeout`; error lain jadi `Request`
/// (dua-duanya retryable di lapisan atas, seperti base.js).
fn map_reqwest_error(e: reqwest::Error) -> TransportError {
    if e.is_timeout() {
        TransportError::ConnectTimeout(fetch_connect_timeout_ms())
    } else {
        TransportError::Request(describe_reqwest_error(e))
    }
}

/// Pesan error beserta sebab terdalamnya. URL dibuang karena bisa memuat API key (`?key=`).
fn describe_reqwest_error(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut cause: &dyn std::error::Error = &e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    let (message, detail) = (e.to_string(), cause.to_string());
    if message == detail { message } else { format!("{message}: {detail}") }
}

fn headers_to_vec(headers: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect()
}

/// Cache klien per-proxy: key = proxy, TLS longgar, dan auth proxy; value = klien jadi.
/// Hit di-clone (murah, Arc internal) supaya connection pool & DNS cache dipakai
/// ulang antar request. Evict oldest saat penuh — persis `getDispatcher`.
static CLIENT_CACHE: OnceLock<Mutex<HashMap<String, (reqwest::Client, Instant)>>> = OnceLock::new();

fn cached_client(
    proxy_url: Option<&str>,
    user: &str,
    password: &str,
    allow_private: bool,
) -> Result<reqwest::Client, TransportError> {
    // ponytail: insecure TLS via env AMBIS_INSECURE_TLS=1 (fallback sertself-signed
    // MITM korporat di referensi). Kalau per-pool nanti, pindah ke ProxyConfig.
    let insecure = std::env::var("AMBIS_INSECURE_TLS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let key = format!(
        "{}::{insecure}::{user}::{password}::{allow_private}",
        proxy_url.unwrap_or("direct"),
    );

    let map = CLIENT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().expect("client cache poisoned");
    if let Some((client, at)) = guard.get(&key) {
        if Instant::now().duration_since(*at) < Duration::from_millis(DNS_CACHE_TTL_MS) {
            return Ok(client.clone());
        }
    }
    while guard.len() >= PROXY_CLIENTS_MAX_SIZE {
        let oldest = guard
            .iter()
            .min_by_key(|(_, (_, at))| *at)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                guard.remove(&k);
            }
            None => break,
        }
    }
    let client = build_client(proxy_url, user, password, insecure, allow_private)?;
    guard.insert(key, (client.clone(), Instant::now()));
    Ok(client)
}

fn build_client(
    proxy_url: Option<&str>,
    user: &str,
    password: &str,
    insecure: bool,
    allow_private: bool,
) -> Result<reqwest::Client, TransportError> {
    let mut builder = crate::ssrf::build_safe_client_builder(
        allow_private,
        Duration::from_millis(fetch_connect_timeout_ms()),
    );
    if insecure {
        builder = builder.danger_accept_invalid_certs(true);
    }
    match proxy_url {
        Some(url) => {
            let parsed = reqwest::Url::parse(url)
                .map_err(|e| TransportError::Request(format!("invalid proxy url: {e}")))?;
            let mut req_proxy = reqwest::Proxy::all(parsed)
                .map_err(|e| TransportError::Request(format!("invalid proxy: {e}")))?;
            if !user.is_empty() {
                req_proxy = req_proxy.basic_auth(user, password);
            }
            builder = builder.proxy(req_proxy);
        }
        // Tanpa proxy: matikan sniffing env reqwest sendiri — resolusi proxy
        // sudah ditangani `resolve_for` (satu sumber kebenaran, persis referensi).
        None => builder = builder.no_proxy(),
    }
    builder
        .build()
        .map_err(|e| TransportError::Request(format!("client build: {e}")))
}

/// Baca `FETCH_CONNECT_TIMEOUT_MS` dari env (default 60000, referensi `envMs`).
pub fn fetch_connect_timeout_ms() -> u64 {
    std::env::var(FETCH_CONNECT_TIMEOUT_MS_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(FETCH_CONNECT_TIMEOUT_MS_DEFAULT)
}

/// Bangun `reqwest::RequestBuilder` dari `FetchRequest` (method, headers, body).
/// Tidak ada timeout total di level request — stream panjang harus bebas jalan.
fn build_request(client: &reqwest::Client, req: &FetchRequest) -> reqwest::RequestBuilder {
    let method =
        reqwest::Method::from_bytes(req.method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut request = client.request(method, &req.url);
    for (k, v) in &req.headers {
        request = request.header(k, v);
    }
    if let Some(body) = &req.body {
        request = request.body(body.clone());
    }
    request
}

/// Stream body upstream: bytes mentah → decode UTF-8 inkremental → teks.
/// Byte multi-byte yang terpotong di tengah ditahan sampai chunk berikutnya —
/// semantik `new TextDecoder("utf-8", { stream: true })` di `stream.js`.
/// Konsumen membaca lewat `Stream<Item = Result<String, TransportError>>`;
/// channel bounded 32 memberi backpressure ke task pipe di belakangnya.
pub struct UpstreamStream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    rx: mpsc::Receiver<Result<String, TransportError>>,
}

enum Decoder {
    Text(IncrementalUtf8),
    Kiro(Box<crate::stream::kiro::KiroStream>),
}

impl Decoder {
    fn feed(&mut self, chunk: &[u8]) -> Option<String> {
        match self {
            Self::Text(decoder) => decoder.feed(chunk),
            Self::Kiro(decoder) => decoder.feed(chunk),
        }
    }

    fn finish(&mut self) -> Option<String> {
        match self {
            Self::Text(decoder) => decoder.finish(),
            Self::Kiro(decoder) => decoder.finish(),
        }
    }
}

impl UpstreamStream {
    fn new(
        status: u16,
        headers: Vec<(String, String)>,
        mut decoder: Decoder,
        byte_stream: impl Stream<Item = reqwest::Result<Bytes>> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel(32); // backpressure bounded, port channel(32)
        tokio::spawn(async move {
            let mut pinned = std::pin::pin!(byte_stream);
            loop {
                match pinned.next().await {
                    Some(Ok(chunk)) => {
                        if let Some(text) = decoder.feed(&chunk) {
                            if tx.send(Ok(text)).await.is_err() {
                                break; // konsumen tutup — berhenti pipe
                            }
                        }
                    }
                    Some(Err(e)) => {
                        let _ = tx.send(Err(TransportError::Stream(describe_reqwest_error(e)))).await;
                        break;
                    }
                    None => {
                        // Flush sisa byte parsial di akhir stream.
                        if let Some(text) = decoder.finish() {
                            let _ = tx.send(Ok(text)).await;
                        }
                        break;
                    }
                }
            }
        });
        Self { status, headers, rx }
    }
}

impl Stream for UpstreamStream {
    type Item = Result<String, TransportError>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.get_mut().rx.poll_recv(cx)
    }
}

/// Decode UTF-8 inkremental aman multi-byte, port `TextDecoder(stream:true)`.
/// Byte yang belum lengkap disimpan sampai chunk berikutnya (`valid_up_to` dari
/// `std::str::from_utf8` menandai batas aman — stdlib yang tahu aturan UTF-8).
pub struct IncrementalUtf8 {
    buf: Vec<u8>,
}

impl Default for IncrementalUtf8 {
    fn default() -> Self {
        Self::new()
    }
}

impl IncrementalUtf8 {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Feed satu chunk bytes, kembalikan teks lengkap yang bisa dikeluarkan.
    /// Byte parsial (awal karakter multi-byte yang terpotong) ditahan.
    pub fn feed(&mut self, chunk: &[u8]) -> Option<String> {
        self.buf.extend_from_slice(chunk);
        if self.buf.is_empty() {
            return None;
        }
        let safe = match std::str::from_utf8(&self.buf) {
            Ok(_) => self.buf.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(), // sekuens belum lengkap
            Err(_) => self.buf.len(), // byte invalid: flush lossy sekaligus
        };
        if safe == 0 {
            return None;
        }
        // ponytail: byte invalid (bukan sekadar terpotong) di-flush lossy satu
        // buffer — SSE provider valid UTF-8, kalau ada yang rusak per byte-level
        // recovery, tiru TextDecoder (replacement + lanjut) di titik itu.
        let out = self.buf.split_off(safe);
        let ready = std::mem::replace(&mut self.buf, out);
        Some(String::from_utf8_lossy(&ready).into_owned())
    }

    /// Flush sisa buffer di akhir stream (byte parsial jadi replacement char).
    pub fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        Some(String::from_utf8_lossy(&self.buf).into_owned())
    }
}

/// `sseChunk` — `data: ${JSON.stringify(data)}\n\n`.
/// Urutan key mengikuti `serde_json::Map` (BTreeMap → alfabetis); frame yang
/// urutannya kontrak golden dibangun eksplisit lewat `chat_chunk_sse`.
pub fn sse_chunk(data: &Value) -> String {
    format!("data: {data}\n\n")
}

/// `chatChunkSse` — frame `chat.completion.chunk`. **Key order kontrak golden**:
/// id, object, created, model, choices — dirakit manual supaya tidak tergantung
/// implementasi `serde_json::Map` (JSON.stringify mempertahankan urutan insert).
pub fn chat_chunk_sse(
    id: &str,
    created: i64,
    model: &str,
    delta: &Value,
    finish_reason: Option<&str>,
) -> String {
    let finish = match finish_reason {
        Some(r) => serde_json::to_string(r).unwrap_or_else(|_| "null".to_string()),
        None => "null".to_string(),
    };
    format!(
        "data: {{\"id\":{},\"object\":\"chat.completion.chunk\",\"created\":{},\"model\":{},\"choices\":[{{\"index\":0,\"delta\":{},\"finish_reason\":{}}}]}}\n\n",
        serde_json::to_string(id).unwrap_or_else(|_| "\"\"".into()),
        created,
        serde_json::to_string(model).unwrap_or_else(|_| "\"\"".into()),
        delta,
        finish
    )
}

/// Parser frame SSE untuk Fase 4: split `\n\n`, strip `data: `, sentinel
/// `[DONE]`, dan abaikan komentar `:` serta event tanpa `data`. CRLF/LF
/// dinormalisasi dulu (referensi mem-trim tiap baris setelah split `\n`).
pub fn parse_sse_frames(bytes: &[u8]) -> Vec<Value> {
    let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for frame in text.split("\n\n") {
        let mut data_lines: Vec<String> = Vec::new();
        for line in frame.split('\n') {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with(':') {
                continue; // komentar / baris kosong dalam frame
            }
            if let Some(rest) = trimmed.strip_prefix("data:") {
                data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            }
            // `event:`/`id:`/lainnya diabaikan — hanya data yang jadi Value.
        }
        if data_lines.is_empty() {
            continue;
        }
        let joined = data_lines.join("\n");
        if joined.trim() == "[DONE]" {
            continue; // sentinel akhir stream — bukan frame data
        }
        if let Ok(v) = serde_json::from_str::<Value>(&joined) {
            out.push(v);
        }
    }
    out
}

#[cfg(test)]
mod tests;
