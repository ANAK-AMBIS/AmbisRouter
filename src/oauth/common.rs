//! Helper bersama untuk endpoint OAuth. Tidak menyimpan secret ke log.

use crate::{ApiError, Components, Connection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn new_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{prefix}-{nanos}")
}

pub fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // ponytail: format UTC tanpa crate chrono; cukup untuk createdAt/updatedAt.
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

pub fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

pub fn ok(value: Value) -> Response {
    json_response(StatusCode::OK, value)
}

pub fn bad(message: impl Into<String>) -> ApiError {
    ApiError::bad(message)
}

pub fn req_str(body: &Value, key: &str) -> Result<String, ApiError> {
    body.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| bad(format!("{key} is required")))
}

pub fn opt_str(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn psd_mut(data: &mut Value) -> &mut Map<String, Value> {
    if !data.is_object() {
        *data = json!({});
    }
    let obj = data.as_object_mut().expect("data object");
    if !obj.get("providerSpecificData").is_some_and(Value::is_object) {
        obj.insert("providerSpecificData".into(), json!({}));
    }
    obj.get_mut("providerSpecificData")
        .and_then(Value::as_object_mut)
        .expect("providerSpecificData object")
}

#[cfg(test)]
mod psd_tests {
    use super::psd_mut;
    use serde_json::json;

    /// `psd_mut` harus menyisipkan providerSpecificData TANPA menghapus isi
    /// `data` yang sudah ada (token, expiry, dsb).
    #[test]
    fn psd_mut_preserves_existing_fields() {
        let mut data = json!({ "accessToken": "tok", "expiresIn": 3600 });
        psd_mut(&mut data).insert("email".into(), json!("u@example.com"));
        assert_eq!(data["accessToken"], json!("tok"));
        assert_eq!(data["expiresIn"], json!(3600));
        assert_eq!(
            data["providerSpecificData"]["email"],
            json!("u@example.com")
        );
    }

    /// Menimpa providerSpecificData yang bukan object (mis. string/null).
    #[test]
    fn psd_mut_replaces_non_object() {
        let mut data = json!({ "a": 1, "providerSpecificData": "rusak" });
        psd_mut(&mut data).insert("k".into(), json!("v"));
        assert_eq!(data["a"], json!(1));
        assert_eq!(data["providerSpecificData"]["k"], json!("v"));
    }
}

pub fn connection(
    provider: &str,
    auth_type: &str,
    data: Value,
    name: Option<String>,
    email: Option<String>,
) -> Connection {
    Connection {
        id: new_id(provider),
        provider: provider.to_owned(),
        auth_type: auth_type.to_owned(),
        name,
        email,
        priority: 0,
        is_active: true,
        data,
    }
}

/// Simpan koneksi baru; koneksi lama dengan provider + email sama ditimpa.
pub fn upsert(state: &Arc<Components>, conn: Connection) -> Result<(), ApiError> {
    let mut snap = state.loader.snapshot().as_ref().clone();
    if let Some(pos) = snap.connections.iter().position(|c| {
        c.provider == conn.provider
            && c.email.is_some()
            && c.email == conn.email
    }) {
        snap.connections[pos] = conn;
    } else {
        snap.connections.push(conn);
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(())
}

const SECRETS: &[&str] = &[
    "apiKey",
    "accessToken",
    "refreshToken",
    "idToken",
    "cookie",
    "mimoPassToken",
    "clientSecret",
    "password",
];

fn scrub(value: &mut Value) {
    match value {
        Value::Object(obj) => {
            for key in SECRETS {
                obj.remove(*key);
            }
            for nested in obj.values_mut() {
                scrub(nested);
            }
        }
        Value::Array(items) => {
            for nested in items {
                scrub(nested);
            }
        }
        _ => {}
    }
}

pub fn safe(conn: &Connection) -> Value {
    let mut value = serde_json::to_value(conn).unwrap_or_else(|_| json!({}));
    scrub(&mut value);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("authType".into(), json!(conn.auth_type));
        obj.insert("isActive".into(), json!(conn.is_active));
    }
    value
}

pub fn decode_jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}
