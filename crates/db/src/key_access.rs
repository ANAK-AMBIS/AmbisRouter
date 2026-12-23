//! Akses model per API key, salinan `src/shared/utils/keyAccess.js` + batas dari
//! `src/shared/constants/keyAccess.js`.
//!
//! Modul ini sengaja **fail-closed**. Flag `restricted` punya kolom INTEGER sendiri, jadi daftar
//! izin yang rusak hanya bisa mempersempit akses (jadi kosong), tidak pernah bisa mengubah kunci
//! terbatas menjadi tak terbatas.

use serde_json::{json, Value};

/// Batas jumlah entri daftar izin; input melebihi ini ditolak, bukan dipotong diam-diam.
pub const MAX_ENTRIES: usize = 200;
/// Batas panjang satu entri daftar izin.
pub const MAX_ENTRY_LENGTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Access {
    #[serde(default)]
    pub restricted: bool,
    #[serde(default)]
    pub allow: Vec<String>,
}

impl Access {
    /// Kunci tanpa batasan; nilai awal setiap kunci baru.
    pub fn unrestricted() -> Self {
        Self {
            restricted: false,
            allow: Vec::new(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "restricted": self.restricted, "allow": self.allow })
    }
}

impl Default for Access {
    fn default() -> Self {
        Self::unrestricted()
    }
}

/// Normalisasi daftar izin: hanya string, di-trim, buang kosong, dedup tanpa peduli huruf besar
/// (ejaan pertama menang), urutan dipertahankan.
pub fn normalize_allow_list(items: &[Value]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else { continue };
        let entry = text.trim();
        if entry.is_empty() {
            continue;
        }
        let folded = entry.to_lowercase();
        if seen.contains(&folded) {
            continue;
        }
        seen.push(folded);
        out.push(entry.to_string());
    }
    out
}

/// Susun `Access` dari dua kolom `apiKeys`.
pub fn from_columns(restricted_col: Option<i64>, allow_col: Option<&str>) -> Access {
    if restricted_col != Some(1) {
        return Access::unrestricted();
    }
    let parsed: Vec<Value> = allow_col
        .filter(|text| !text.is_empty())
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    Access {
        restricted: true,
        allow: normalize_allow_list(&parsed),
    }
}

/// Kolom yang disimpan untuk sebuah `Access`: `(accessRestricted, accessAllow)`.
pub fn to_columns(access: Option<&Access>) -> (i64, String) {
    match access {
        None => (0, "[]".to_string()),
        Some(access) if !access.restricted => (0, "[]".to_string()),
        Some(access) => {
            let allow = normalize_allow_list(
                &access
                    .allow
                    .iter()
                    .map(|entry| Value::from(entry.clone()))
                    .collect::<Vec<_>>(),
            );
            (1, serde_json::to_string(&allow).unwrap_or_else(|_| "[]".to_string()))
        }
    }
}

/// Pesan 403 untuk klien. Hanya menyebut model yang dikirim klien, tidak pernah nama kunci
/// atau daftar izinnya.
pub fn denied_message(requested: &str) -> String {
    format!("This API key is not allowed to use model \"{requested}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrestricted_roundtrip() {
        let (restricted, allow) = to_columns(Some(&Access::unrestricted()));
        assert_eq!(restricted, 0);
        assert_eq!(allow, "[]");
        assert_eq!(from_columns(Some(0), Some("[\"a\"]")), Access::unrestricted());
    }

    #[test]
    fn missing_columns_mean_unrestricted() {
        assert_eq!(from_columns(None, None), Access::unrestricted());
        assert_eq!(from_columns(Some(0), None), Access::unrestricted());
    }

    #[test]
    fn broken_allow_list_shrinks_never_widens() {
        let access = from_columns(Some(1), Some("{bukan json"));
        assert!(access.restricted, "flag terbatas tetap berlaku");
        assert!(access.allow.is_empty(), "daftar rusak jadi kosong, bukan tak terbatas");
    }

    #[test]
    fn allow_list_is_trimmed_deduped_and_ordered() {
        let items = vec![
            json!("  gpt-4  "),
            json!(""),
            json!("GPT-4"),
            json!("claude"),
            json!(42),
            json!("   "),
        ];
        assert_eq!(normalize_allow_list(&items), vec!["gpt-4", "claude"]);
    }

    #[test]
    fn restricted_with_allow_roundtrips_through_columns() {
        let access = Access {
            restricted: true,
            allow: vec!["gpt-4".into(), "claude".into()],
        };
        let (restricted, allow) = to_columns(Some(&access));
        assert_eq!(restricted, 1);
        assert_eq!(from_columns(Some(restricted), Some(&allow)), access);
    }

    #[test]
    fn unrestricted_never_persists_an_allow_list() {
        let access = Access {
            restricted: false,
            allow: vec!["gpt-4".into()],
        };
        let (restricted, allow) = to_columns(Some(&access));
        assert_eq!(restricted, 0);
        assert_eq!(allow, "[]", "sisa daftar lama tidak boleh menumpuk");
    }

    #[test]
    fn denied_message_quotes_only_the_requested_model() {
        let message = denied_message("gpt-4o");
        assert!(message.contains("gpt-4o"));
        assert!(message.contains("not allowed"), "{message}");
    }
}
