//! Kontrak sisi server. Tipe data murni berasal dari `ambis_shared`.

pub use ambis_shared::{
    ApiKey, Combo, Connection, Credentials, Format, KeyLimit, LimitKind, LimitReset, ProviderNode,
    Route, Settings, Snapshot, UsageEvent,
};

use crate::database;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::path::PathBuf;

pub trait ConfigStore: Send + Sync {
    fn load(&self) -> Result<Snapshot, BridgeError>;
}

pub trait WritableConfigStore: ConfigStore {
    fn save(&self, snap: &Snapshot) -> Result<(), BridgeError>;
}

pub trait ModelResolver: Send + Sync {
    fn resolve(&self, snap: &Snapshot, requested: &str) -> Result<Vec<Route>, BridgeError>;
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

impl From<ambis_db::Error> for BridgeError {
    fn from(err: ambis_db::Error) -> Self {
        match err {
            ambis_db::Error::Sqlite(e) => Self::Sqlite(e),
            ambis_db::Error::Io(e) => Self::Io(e),
            ambis_db::Error::Json(e) => Self::Json(e),
            other => Self::Config(other.to_string()),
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

/// `DATA_DIR`, lalu `~/.9router` kalau versi lama AmbisRouter sudah menyimpan data di sana,
/// lalu folder sendiri. Data milik 9router tidak pernah dipakai bersama.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var("DATA_DIR").ok().filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = portable_dir() {
        return dir;
    }
    let old = home_dir().join(".9router");
    if holds_our_data(&old) {
        return old;
    }
    app_dir("AmbisRouter", ".ambis-router")
}

/// Versi portable: `portable.txt` di sebelah exe berarti datanya ikut di folder yang sama.
fn portable_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join("portable.txt").is_file().then(|| dir.join("data"))
}

/// `ambis-config.json` hilang setelah isinya pindah ke SQLite, jadi keduanya diperiksa.
fn holds_our_data(dir: &std::path::Path) -> bool {
    dir.join("ambis-config.json").is_file() || database::Database::file(dir).is_file()
}

/// Database 9router untuk impor: di `DATA_DIR`, atau di tempat 9router biasa menyimpannya.
pub fn reference_database() -> Option<PathBuf> {
    [data_dir(), app_dir("9router", ".9router"), home_dir().join(".9router")]
        .into_iter()
        .map(|dir| dir.join("db").join("data.sqlite"))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_folder_stays_ours_after_the_json_has_moved() {
        let dir = std::env::temp_dir().join(format!("ambis-lama-{}", crate::secrets::random_text(10)));
        std::fs::create_dir_all(dir.join("db")).unwrap();
        std::fs::write(dir.join("db/data.sqlite"), "").unwrap();
        assert!(!holds_our_data(&dir), "folder 9router biasa bukan milik kita");
        std::fs::write(dir.join("ambis-config.json"), "{}").unwrap();
        assert!(holds_our_data(&dir));
        drop(database::Database::open(&dir).unwrap());
        assert!(!dir.join("ambis-config.json").exists());
        assert!(holds_our_data(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
