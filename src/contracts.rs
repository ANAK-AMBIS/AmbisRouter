//! Kontrak sisi server. Tipe data murni berasal dari `ambis_shared`.

pub use ambis_shared::{
    ApiKey, Combo, Connection, Credentials, Format, ProviderNode, ProviderRequest, Route,
    Settings, Snapshot, UsageEvent,
};

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::Stream;
use serde_json::json;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

pub trait ConfigStore: Send + Sync {
    fn load(&self) -> Result<Snapshot, BridgeError>;
}

pub trait WritableConfigStore: ConfigStore {
    fn save(&self, snap: &Snapshot) -> Result<(), BridgeError>;
    fn import_from(&self, other: &dyn ConfigStore) -> Result<Snapshot, BridgeError>;
}

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, BridgeError>> + Send>>;

pub struct ProviderResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub stream: ByteStream,
}

#[async_trait::async_trait]
pub trait Executor: Send + Sync {
    async fn execute(&self, req: ProviderRequest) -> Result<ProviderResponse, BridgeError>;
}

pub trait ModelResolver: Send + Sync {
    fn resolve(&self, snap: &Snapshot, requested: &str) -> Result<Vec<Route>, BridgeError>;
}

pub trait AccountPicker: Send + Sync {
    fn pick(&self, snap: &Snapshot, provider: &str) -> Option<Connection>;
    fn mark_unavailable(&self, id: &str, duration: Duration);
}

pub trait ComboStrategy: Send + Sync {
    fn order(&self, routes: Vec<Route>, snap: &Snapshot) -> Vec<Route>;
}

pub trait RequestTranslator: Send + Sync {
    fn detect(&self, body: &serde_json::Value) -> Format;
    fn translate(
        &self,
        body: &serde_json::Value,
        from: Format,
        to: Format,
    ) -> Result<serde_json::Value, BridgeError>;
}

pub trait ResponseTranslator: Send + Sync {
    fn translate_frame(
        &self,
        frame: &[u8],
        from: Format,
        to: Format,
    ) -> Result<Vec<u8>, BridgeError>;
}

pub trait UsageWriter: Send + Sync {
    fn record(&self, event: UsageEvent) -> Result<(), BridgeError>;
}

#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    #[error("config: {0}")]
    Config(String),
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("proxy: {0}")]
    Proxy(String),
    #[error("translate: {0}")]
    Translate(String),
    #[error("not found: {0}")]
    NotFound(String),
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn bad(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
}

impl From<BridgeError> for ApiError {
    fn from(err: BridgeError) -> Self {
        Self::internal(err.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

pub type ApiResult = Result<Json<serde_json::Value>, ApiError>;

fn home_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map_or_else(|_| PathBuf::from("."), PathBuf::from)
}

/// Folder aplikasi milik pengguna: `%APPDATA%\<windows>` atau `~/<unix>`.
fn app_dir(windows: &str, unix: &str) -> PathBuf {
    match std::env::var("APPDATA").ok().filter(|dir| cfg!(windows) && !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(windows),
        None => home_dir().join(unix),
    }
}

/// `DATA_DIR`, lalu `~/.9router` kalau versi lama AmbisRouter sudah menyimpan config di sana,
/// lalu folder sendiri. Data milik 9router tidak pernah dipakai bersama.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var("DATA_DIR").ok().filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    let old = home_dir().join(".9router");
    if old.join("ambis-config.json").is_file() {
        return old;
    }
    app_dir("AmbisRouter", ".ambis-router")
}

/// Database 9router untuk impor: di `DATA_DIR`, atau di tempat 9router biasa menyimpannya.
pub fn reference_database() -> Option<PathBuf> {
    [data_dir(), app_dir("9router", ".9router"), home_dir().join(".9router")]
        .into_iter()
        .map(|dir| dir.join("db").join("data.sqlite"))
        .find(|path| path.is_file())
}

pub type Shared<T> = Arc<T>;
