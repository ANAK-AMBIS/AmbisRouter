//! Tipe yang boleh dikenal oleh lebih dari satu modul.
//!
//! Crate ini sengaja sekecil mungkin: hanya nilai yang **melintasi** batas modul. Kalau sebuah
//! tipe hanya dipakai satu modul, tempatnya di modul itu — bukan di sini. Menumpuk tipe "biar
//! gampang diakses" di crate bersama adalah cara tercepat membuat batas modul hilang.
//!
//! Aturan dependensi dijaga `tests/module_boundaries.rs`.

use serde::{Deserialize, Serialize};

/// Ringkasan satu koneksi provider yang diberikan `db` kepada `engine`.
///
/// `engine` tidak pernah menyentuh database: pemanggil (lapisan aplikasi) membaca record lalu
/// menyerahkan bentuk ini, sehingga engine tetap bisa diuji tanpa SQLite.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectionSnapshot {
    pub id: String,
    pub provider: String,
    pub auth_type: String,
    /// Kredensial hasil dekripsi (access token, api key, project id, dst). Bentuknya bebas
    /// karena tiap provider punya kunci berbeda.
    pub credentials: serde_json::Value,
    /// Prioritas pemilihan akun; makin kecil makin dulu dicoba.
    pub priority: Option<i64>,
}

impl ConnectionSnapshot {
    /// Apakah koneksi ini punya nilai untuk kunci tertentu.
    pub fn credential(&self, key: &str) -> Option<&str> {
        self.credentials.get(key).and_then(serde_json::Value::as_str)
    }
}

/// Tingkat kegagalan yang menentukan lama cooldown akun.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    /// Galat jaringan/5xx singkat: cooldown pendek.
    Transient,
    /// Kena rate limit: cooldown panjang, dibatasi `MAX_RATE_LIMIT_COOLDOWN_MS`.
    RateLimited,
    /// Akun diblokir/restricted: cooldown paling panjang.
    AccountRestricted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_reads_string_fields_only() {
        let snapshot = ConnectionSnapshot {
            id: "c1".into(),
            provider: "claude".into(),
            auth_type: "oauth".into(),
            credentials: json!({ "accessToken": "tok", "expiresAt": 123 }),
            priority: Some(1),
        };
        assert_eq!(snapshot.credential("accessToken"), Some("tok"));
        assert_eq!(snapshot.credential("expiresAt"), None);
        assert_eq!(snapshot.credential("tidak-ada"), None);
    }

    #[test]
    fn failure_kind_uses_camel_case_wire_values() {
        assert_eq!(serde_json::to_string(&FailureKind::Transient).unwrap(), "\"transient\"");
        assert_eq!(serde_json::to_string(&FailureKind::RateLimited).unwrap(), "\"rateLimited\"");
        assert_eq!(
            serde_json::to_string(&FailureKind::AccountRestricted).unwrap(),
            "\"accountRestricted\""
        );
    }
}
