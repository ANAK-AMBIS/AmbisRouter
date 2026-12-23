//! Port lapisan data 9router (`src/lib/db/`).
//!
//! Semua perilaku yang terlihat pengguna — nama tabel/kolom, bentuk JSON di kolom `data`,
//! nilai `_meta`, urutan migrasi — disalin dari referensi supaya file `data.sqlite` yang
//! sudah ada bisa dibuka apa adanya. Tidak ada ORM: sama seperti referensi, repository
//! adalah fungsi yang menulis SQL langsung.

pub mod backup;
pub mod connection;
pub mod error;
pub mod helpers;
pub mod key_access;
pub mod migrate;
pub mod paths;
pub mod repos;
pub mod schema;

pub use connection::Connection;
pub use error::{DroppedRow, Error, Result};
pub use paths::Paths;
pub use schema::SCHEMA_VERSION;
