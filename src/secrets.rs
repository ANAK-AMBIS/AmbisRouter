//! Kredensial tidak pernah keluar utuh lewat API: dibuang (`scrub`) atau disamarkan (`mask`).

use serde_json::{Map, Value};

/// Penanda nilai tersamar. Bukan karakter header HTTP yang sah, jadi tidak mungkin muncul di
/// kredensial asli dan aman dipakai untuk mengenali nilai yang dikirim balik oleh dashboard.
const DOTS: &str = "••••";

const SECRET_SUFFIXES: &[&str] = &[
    "apikey",
    "apikeys",
    "token",
    "tokens",
    "secret",
    "password",
    "passwordhash",
    "cookie",
    "cookies",
    "privatekey",
    "secretkey",
    "accesskey",
    "authorization",
    "serviceaccountjson",
    "sudoencrypted",
];

/// Tulis file rahasia. Di Unix hanya pemiliknya yang bisa membaca; di Windows folder profil
/// pengguna sudah tertutup untuk akun lain.
pub(crate) fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// `apiKey`, `api_key`, `mimoPassToken`, `clientSecret`, ... (huruf besar/kecil dan `_`/`-` bebas).
pub fn is_secret_key(key: &str) -> bool {
    let name: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SECRET_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

pub fn mask(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.is_empty() || raw.contains(DOTS) {
        return raw.to_owned();
    }
    if chars.len() <= 12 {
        return DOTS.to_owned();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}{DOTS}{tail}")
}

pub fn is_masked(raw: &str) -> bool {
    raw.contains(DOTS)
}

/// Samarkan setiap string di bawah kunci rahasia, termasuk yang bersarang.
pub fn mask_secrets(value: &Value) -> Value {
    walk(value, false)
}

fn walk(value: &Value, secret: bool) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| (key.clone(), walk(val, secret || is_secret_key(key))))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| walk(v, secret)).collect()),
        Value::String(raw) if secret => Value::String(mask(raw)),
        other => other.clone(),
    }
}

/// Buang seluruh kunci rahasia. Penanda bool/angka (`hasToken`, `maxTokens`) tetap ada.
pub fn scrub(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, val)| !is_secret_key(key) || val.is_boolean() || val.is_number())
                .map(|(key, val)| (key.clone(), scrub(val)))
                .collect::<Map<_, _>>(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        other => other.clone(),
    }
}

/// Kembalikan nilai tersamar di `incoming` ke nilai asli dari `stored` pada posisi yang sama.
/// Nilai tersamar tanpa pasangan dibuang, supaya "sk-1••••7890" tidak pernah tersimpan.
pub fn unmask(incoming: &Value, stored: &Value) -> Value {
    restore(incoming, stored).unwrap_or(Value::Null)
}

fn restore(incoming: &Value, stored: &Value) -> Option<Value> {
    match incoming {
        Value::Object(map) => Some(Value::Object(
            map.iter()
                .filter_map(|(key, val)| {
                    let original = stored.get(key).unwrap_or(&Value::Null);
                    restore(val, original).map(|v| (key.clone(), v))
                })
                .collect(),
        )),
        Value::Array(items) => Some(Value::Array(
            items
                .iter()
                .enumerate()
                .filter_map(|(i, val)| restore(val, stored.get(i).unwrap_or(&Value::Null)))
                .collect(),
        )),
        Value::String(raw) if is_masked(raw) => stored.is_string().then(|| stored.clone()),
        other => Some(other.clone()),
    }
}

/// `http://user:pass@host` menjadi `http://••••@host`.
pub fn mask_url(raw: &str) -> String {
    let start = raw.find("://").map_or(0, |i| i + 3);
    let end = raw[start..].find(['/', '?', '#']).map_or(raw.len(), |i| start + i);
    match raw[start..end].rfind('@') {
        Some(at) => format!("{}{DOTS}{}", &raw[..start], &raw[start + at..]),
        None => raw.to_owned(),
    }
}

/// Teks acak dari RNG sistem operasi, tanpa huruf yang mudah tertukar (0/o, 1/l/i).
pub fn random_text(len: usize) -> String {
    const CHARS: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz23456789-";
    let mut bytes = vec![0u8; len];
    getrandom::getrandom(&mut bytes).expect("RNG sistem operasi tersedia");
    // 32 karakter membagi habis 256, jadi tidak ada bias modulo.
    bytes.iter().map(|b| CHARS[(*b % 32) as usize] as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_nested_secrets_and_keeps_the_rest() {
        let masked = mask_secrets(&json!({
            "apiKey": "sk-1234567890abcd",
            "baseUrl": "https://api.example.com/v1",
            "maxTokens": 4096,
            "providerSpecificData": { "clientSecret": "pendek", "region": "us-east-1" },
            "extraApiKeys": ["sk-aaaaaaaaaaaabbbb"],
        }));
        assert_eq!(masked["apiKey"], "sk-1••••abcd");
        assert_eq!(masked["baseUrl"], "https://api.example.com/v1");
        assert_eq!(masked["maxTokens"], 4096);
        assert_eq!(masked["providerSpecificData"]["clientSecret"], "••••");
        assert_eq!(masked["providerSpecificData"]["region"], "us-east-1");
        assert_eq!(masked["extraApiKeys"][0], "sk-a••••bbbb");
    }

    #[test]
    fn unmask_restores_originals_and_drops_orphans() {
        let stored = json!({ "apiKey": "sk-1234567890abcd", "model": "a" });
        let back = unmask(&mask_secrets(&stored), &stored);
        assert_eq!(back, stored);
        let changed = unmask(&json!({ "apiKey": "sk-baru", "accessToken": "••••" }), &stored);
        assert_eq!(changed, json!({ "apiKey": "sk-baru" }));
    }

    #[test]
    fn masks_proxy_userinfo_only() {
        assert_eq!(mask_url("http://u:p@ss@proxy:80/x@y"), "http://••••@proxy:80/x@y");
        assert_eq!(mask_url("http://proxy:80"), "http://proxy:80");
    }

    #[test]
    fn random_text_is_not_repeated() {
        assert_eq!(random_text(24).len(), 24);
        assert_ne!(random_text(24), random_text(24));
    }
}
