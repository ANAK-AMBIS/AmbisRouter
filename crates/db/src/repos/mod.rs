//! Repository: fungsi yang menulis SQL langsung, bukan ORM.
//!
//! Satu modul per tabel/domain, mengikuti `src/lib/db/repos/` referensi. Semua mengembalikan
//! `serde_json::Value` atau tipe record kecil supaya lapisan aplikasi bebas memilih bentuk
//! respons tanpa memaksa db mengenal tipe HTTP.

pub mod api_keys;
pub mod connections;
pub mod kv_stores;
pub mod settings;
pub mod simple_tables;
pub mod usage;
