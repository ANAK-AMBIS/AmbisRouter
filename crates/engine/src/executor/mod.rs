//! Executor: lapisan URL/header/transform request per provider, port dari
//! `open-sse/executors/base.js` + `open-sse/executors/default.js`.
//!
//! Fase 3 hanya memport bagian **deterministik** yang bisa diuji golden:
//! `build_url`, `build_headers`, `transform_request`, dan keputusan retry/fallback
//! di `execute()`. Jaringan nyata tidak dipanggil di sini — `execute()` memakai
//! trait [`HttpFetch`] sebagai boundary tipis, sehingga golden test bisa
//! men-penetrasi tanpa jaringan. Stream bytes masuk Fase 4.

use std::collections::BTreeMap;

use serde_json::Value;

pub mod base;
pub mod beta;
pub mod default;

pub use base::{ExecutorBase, ExecuteError, ExecuteRequest, ExecutorSpec, Sleep, TransportConfig};
pub use default::{AuthDescriptor, DefaultExecutor, DEFAULT_BEARER, DEFAULT_XAPIKEY};

/// Permintaan HTTP yang cukup untuk Fase 3 (stream bytes masuk Fase 4).
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

/// Respons HTTP yang cukup untuk Fase 3.
#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body_text: String,
}

/// Error jaringan dari [`HttpFetch`].
#[derive(Debug, Clone)]
pub struct FetchError {
    pub message: String,
}

/// Boundary jaringan nyata. `execute()` hanya tahu trait ini; golden test
/// menyuntik implementasi in-memory sehingga tidak butuh network.
pub trait HttpFetch {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError>;
}

/// Credential provider, padanan `{apiKey, accessToken, providerSpecificData}`
/// dari referensi golden test.
#[derive(Debug, Clone, Default)]
pub struct Credentials {
    pub api_key: Option<String>,
    pub access_token: Option<String>,
    pub provider_specific_data: Value,
}

impl Credentials {
    /// Credential kosong (dipakai provider `noAuth`).
    pub fn none() -> Self {
        Self::default()
    }

    pub fn api_key(key: &str) -> Self {
        Self {
            api_key: Some(key.to_string()),
            provider_specific_data: serde_json::json!({}),
            ..Default::default()
        }
    }

    pub fn oauth(token: &str) -> Self {
        Self {
            access_token: Some(token.to_string()),
            provider_specific_data: serde_json::json!({}),
            ..Default::default()
        }
    }

    /// `SPECIAL_CRED` dari referensi golden (apiKey + accessToken + providerSpecificData).
    pub fn special() -> Self {
        Self {
            api_key: Some("sk-test-APIKEY".into()),
            access_token: Some("tok-test-ACCESS".into()),
            provider_specific_data: serde_json::json!({
                "accountId": "ACC123",
                "region": "sgp",
                "baseUrl": "https://custom.example.com/v1",
                "orgId": "ORG9",
            }),
        }
    }
}

/// Nilai spesifik-host yang diinjeksi supaya golden deterministik.
/// Padanan nilai `os.platform()/arch()/hostname()` + versi paket JS yang muncul
/// di header kimi/cline (lihat `appConstants.js#buildKimiHeaders`, `clineAuth.js`).
#[derive(Debug, Clone)]
pub struct HostCtx {
    /// Versi aplikasi (`pkg.version` di referensi).
    pub app_version: String,
    /// Nama OS (kimi `X-Msh-Device-Model` → `"{os} {arch}"`, cline `X-PLATFORM`).
    pub os_name: String,
    /// Nama arch.
    pub arch: String,
    /// Hostname mesin (kimi `X-Msh-Device-Name`).
    pub hostname: String,
    /// Versi node (cline `X-PLATFORM-VERSION`).
    pub node_version: String,
    /// Offset zona waktu detik (minimax `X-Mavis-Timezone-Offset`).
    pub tz_offset_seconds: i64,
}

impl Default for HostCtx {
    fn default() -> Self {
        // Nilai snapshot referensi (dihasilkan di mesin Linux x64 / node v22.23.2).
        Self {
            app_version: "0.5.104".into(),
            os_name: "linux".into(),
            arch: "x64".into(),
            hostname: "unknown".into(),
            node_version: "v22.23.2".into(),
            tz_offset_seconds: 0,
        }
    }
}

/// Penghasil UUID v4 yang diinjeksi (padanan `node:crypto.randomUUID`).
pub trait UuidGen {
    fn uuid(&self) -> String;
}

/// Penghasil UUID counter (golden deterministik).
pub struct CounterUuidGen {
    next: std::cell::Cell<u64>,
}

impl CounterUuidGen {
    pub fn new(start: u64) -> Self {
        Self {
            next: std::cell::Cell::new(start),
        }
    }
}

impl UuidGen for CounterUuidGen {
    fn uuid(&self) -> String {
        let n = self.next.get();
        self.next.set(n + 1);
        format!("uuid-{n:08x}")
    }
}