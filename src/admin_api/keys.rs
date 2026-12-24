use crate::secrets::mask;
use crate::{key_access, ApiError, ApiKey, ApiResult, Components};
use axum::extract::{Path, State};
use axum::Json;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Generator kunci `sk-{machineId}-{keyId}-{crc8}`, padanan `src/shared/utils/apiKey.js` di
/// 9router, tapi `keyId` 24 karakter: enam karakter milik 9router terlalu mudah ditebak.
const API_KEY_SECRET: &str = "endpoint-proxy-api-key-secret";

fn hmac_crc8(machine_id: &str, key_id: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(API_KEY_SECRET.as_bytes())
        .expect("HMAC menerima kunci panjang berapa pun");
    mac.update(machine_id.as_bytes());
    mac.update(key_id.as_bytes());
    let digest = mac.finalize().into_bytes();
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..8].to_string()
}

fn random_key_id() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; 24];
    getrandom::getrandom(&mut bytes).expect("OS RNG selalu tersedia");
    bytes.iter().map(|b| CHARS[(*b % CHARS.len() as u8) as usize] as char).collect()
}

/// Machine id default: hostname (identifikasi pemasangan lokal), fallback acak.
fn default_machine_id() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| {
            std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOST").map_err(|_| std::env::VarError::NotPresent))
        })
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let mut b = [0u8; 4];
            getrandom::getrandom(&mut b).expect("OS RNG selalu tersedia");
            b.iter().map(|x| format!("{x:02x}")).collect()
        })
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .filter(|c| *c != '-')
        .take(20)
        .collect::<String>()
}

fn new_id(prefix: &str) -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    format!("{prefix}-{nanos}")
}

/// Key tersamar beserta keadaan batasnya.
fn masked(state: &Components, keys: &[ApiKey]) -> Result<Value, ApiError> {
    keys.iter()
        .map(|key| {
            let mut out = json!(ApiKey { key: mask(&key.key), ..key.clone() });
            out["limitStatus"] = key_access::status(state, key)?;
            Ok(out)
        })
        .collect()
}

/// Bagian yang boleh diubah. Hanya field yang dikirim yang tersentuh.
fn apply(key: &mut ApiKey, body: &Value) -> Result<(), ApiError> {
    let text = |field: &str, max: usize| match &body[field] {
        Value::String(text) if text.trim().chars().count() > max => {
            Err(ApiError::bad(format!("{field} paling panjang {max} karakter")))
        }
        Value::String(text) => Ok(Some(text.trim().to_owned()).filter(|text| !text.is_empty())),
        Value::Null => Ok(None),
        _ => Err(ApiError::bad(format!("{field} harus berupa teks"))),
    };
    if body.get("name").is_some() {
        key.name = text("name", 100)?;
    }
    if body.get("note").is_some() {
        key.note = text("note", 500)?;
    }
    if let Some(active) = body.get("isActive").or_else(|| body.get("is_active")) {
        key.is_active = active.as_bool().ok_or_else(|| ApiError::bad("isActive harus true atau false"))?;
    }
    if let Some(access) = body.get("access") {
        (key.access_restricted, key.access_allow) = key_access::parse_access(access)?;
    }
    if let Some(limit) = body.get("limit") {
        key.limit = key_access::parse_limit(limit)?;
    }
    if let Some(at) = body.get("expiresAt") {
        key.expires_at = key_access::parse_expiry(at)?;
    }
    Ok(())
}

/// PUT /api/keys/{id}: nama, catatan, jeda, model yang diizinkan, batas, dan masa berlaku.
pub async fn update(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let key = snap
        .api_keys
        .iter_mut()
        .find(|k| k.id == id)
        .ok_or_else(|| ApiError::not_found(format!("key '{id}' tidak ada")))?;
    apply(key, &body)?;
    let changed = key.clone();
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(masked(&state, std::slice::from_ref(&changed))?[0].take()))
}

/// Kunci baru dengan bagian acak dari RNG sistem operasi.
pub(crate) fn new_key(machine_id: Option<String>, name: Option<String>) -> ApiKey {
    let machine_id = machine_id.unwrap_or_else(default_machine_id);
    let key_id = random_key_id();
    ApiKey {
        id: new_id("key"),
        key: format!("sk-{machine_id}-{key_id}-{}", hmac_crc8(&machine_id, &key_id)),
        name,
        machine_id: Some(machine_id),
        is_active: true,
        ..Default::default()
    }
}

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    Ok(Json(masked(&state, &snap.api_keys)?))
}

/// Kunci utuh, hanya saat pengguna menekan tombol salin.
pub async fn reveal(State(state): State<Arc<Components>>, Path(id): Path<String>) -> ApiResult {
    let snap = state.loader.snapshot();
    let key = snap
        .api_keys
        .iter()
        .find(|k| k.id == id)
        .ok_or_else(|| ApiError::not_found(format!("key '{id}' tidak ada")))?;
    Ok(Json(json!({ "key": key.key })))
}

pub async fn create(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let key = body
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad("key wajib"))?
        .to_owned();
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            // ponytail: ID berbasis nanos cukup untuk dashboard lokal; ganti generator kuat bila butuh jaminan lintas-proses.
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            format!("key-{nanos}")
        });
    let machine_id = body
        .get("machineId")
        .or_else(|| body.get("machine_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut api_key = ApiKey { id, key, machine_id, is_active: true, ..Default::default() };
    apply(&mut api_key, &body)?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    if snap.api_keys.iter().any(|k| k.key == api_key.key || k.id == api_key.id) {
        return Err(ApiError::bad("API key ini sudah ada"));
    }
    snap.api_keys.push(api_key.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(api_key)))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let before = snap.api_keys.len();
    snap.api_keys.retain(|k| k.id != id);
    if snap.api_keys.len() == before {
        return Err(ApiError::not_found(format!("key '{id}' tidak ada")));
    }
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(masked(&state, &snap.api_keys)?))
}

/// Generate kunci baru (tanpa input manual) dan simpan. `machineId` opsional.
pub async fn generate(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let machine_id = body
        .get("machineId")
        .or_else(|| body.get("machine_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut api_key = new_key(machine_id, None);
    apply(&mut api_key, &body)?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    snap.api_keys.push(api_key.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(api_key)))
}
