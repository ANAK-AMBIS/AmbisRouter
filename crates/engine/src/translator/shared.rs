//! Helper bersama translator: konversi teks JSON Value + sanitasi util.
//!
//! Port dari concern kecil di referensi (`kiroConversation.js` helper `text`,
//! `trimCodePoints`, `clone`, `json.js`) supaya tiap translator tidak
//! menduplikasi logikanya.

use serde_json::Value;

/// Teks aman dari Value: string lewat apa adanya, selain itu di-serialize JSON.
/// Padanan helper `text()` di `kiroConversation.js`.
pub fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

/// Potong string berdasarkan code point, bukan byte, agar emoji/simbol tidak
/// rusak. Padanan `trimCodePoints()`.
pub fn trim_code_points(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// Kloning nilai JSON; untuk `serde_json` ini hanya `clone()`, helper dipakai
/// supaya port referensi tetap terbaca satu-satu.
pub fn clone_value(value: &Value) -> Value {
    value.clone()
}

/// Parse JSON string dengan fallback; non-string lewat apa adanya.
/// Padanan `safeParseJSON()` (`concerns/json.js`).
pub fn safe_parse_json(value: &Value, fallback: Value) -> Value {
    match value {
        Value::String(s) => serde_json::from_str(s).unwrap_or(fallback),
        other => other.clone(),
    }
}

/// Parse data URI `data:<mime>;base64,<payload>` → `(mime, base64)`.
/// Padanan `parseDataUri()` (`concerns/image.js`); hanya pola data URI, jaringan
/// ditangani executor di fase lain.
pub fn parse_data_uri(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (mime, payload) = rest.split_once(";base64,")?;
    if mime.is_empty() || payload.is_empty() {
        return None;
    }
    Some((mime.to_string(), payload.to_string()))
}

/// Ambil key pertama yang ada dari object (urutan insertion `serde_json`
/// mengikuti urutan penyisipan, sama seperti objek JS).
pub fn first_present<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let map = value.as_object()?;
    keys.iter().find_map(|key| map.get(*key))
}
