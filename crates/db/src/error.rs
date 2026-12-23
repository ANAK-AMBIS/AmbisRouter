use std::path::PathBuf;

use thiserror::Error;

/// Kegagalan lapisan data. Varian dipisah supaya pemanggil bisa membedakan "file rusak"
/// dari "skema tidak cocok" tanpa membaca pesan.
#[derive(Debug, Error)]
pub enum Error {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    /// Migrasi impor JSON lama dibatalkan karena jumlah baris tidak cocok. Database tetap
    /// utuh dan file JSON lama tidak disentuh, jadi percobaan berikutnya mengulang.
    #[error("migrasi dibatalkan: {table} diharapkan {expected} baris, terbaca {inserted}")]
    MigrationAborted {
        table: String,
        expected: usize,
        inserted: usize,
    },

    /// Skema di disk lebih baru dari yang dikenal binary ini.
    #[error("skema disk versi {found} lebih baru dari yang didukung ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },

    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn other(message: impl Into<String>) -> Self {
        Error::Other(message.into())
    }

    pub fn aborted(table: impl Into<String>, expected: usize, inserted: usize) -> Self {
        Error::MigrationAborted {
            table: table.into(),
            expected,
            inserted,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Satu baris rusak yang tidak bisa dimasukkan saat impor; dilaporkan bersama
/// `MigrationAborted` supaya pengguna tahu data mana yang hilang.
#[derive(Debug, Clone)]
pub struct DroppedRow {
    pub id: Option<String>,
    pub reason: String,
    pub path: PathBuf,
}
