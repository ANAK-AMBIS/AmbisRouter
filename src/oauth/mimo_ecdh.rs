//! Xiaomi MiMo ECDH + token exchange, port dari 9router.
//! Sumber: src/lib/oauth/providers/xiaomi-mimo.js, src/lib/oauth/utils/server.js
//! (`startXiaomiMimoProxy`), dan src/app/api/oauth/[provider]/[action]/route.js
//! (`authorize` / `poll-status` / `exchange`). Tidak ada route `/ecdh` atau
//! `/token` di source 9router — alurnya ada di helper + action generik itu.
//!
//! KRIPTOGRAFI: X25519 + AES-256-GCM sesuai 9router. `publicKey` = base64 SPKI
//! 44-byte, `u` = `[12 nonce][32 eph pub][ct][16 GCM tag]`, key = SHA256(ECDH).
//! `ponytail:` masih dipakai untuk mode jaringan (tanpa env = stub).
//!
//! Jaringan hanya memakai `OAUTH_XIAOMI_MIMO_BASE_URL` (timeout 5 detik). Tanpa
//! env itu tidak ada egress sama sekali: mode `stub`, `validated:false`. URL
//! dari payload klien tidak pernah dipakai untuk fetch (no SSRF).

use crate::oauth::common::{bad, connection, ok, psd_mut, req_str, safe, upsert};
use crate::Components;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
use base64::Engine;
use rand_core::{OsRng, RngCore};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use x25519_dalek::{PublicKey, StaticSecret};

const ENV_BASE: &str = "OAUTH_XIAOMI_MIMO_BASE_URL";
const PLATFORM_URL: &str = "https://platform.xiaomimimo.com";
const DEFAULT_BASE: &str = "https://api.xiaomimimo.com/v1";
const CALLBACK_URL: &str = "http://localhost:12345/";
const KN: &str = "mimocode";
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];
const TTL: Duration = Duration::from_secs(10 * 60);
const NET_TIMEOUT: Duration = Duration::from_secs(5);

type Sessions = OnceLock<Mutex<HashMap<String, Session>>>;
static SESSIONS: Sessions = OnceLock::new();
static NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct Decrypted {
    uid: Option<String>,
    sk: String,
}

#[derive(Clone)]
struct Session {
    private: [u8; 32],
    created: Instant,
    status: String,
    result: Option<Decrypted>,
}

fn sessions() -> &'static Mutex<HashMap<String, Session>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Router di-merge ke `/api/oauth` oleh lead. Path tidak sama dengan
/// `/xiaomi-mimo/api-key` dan `/xiaomi-mimo/auto-import` di `imports::router()`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/xiaomi-mimo/authorize", get(authorize))
        .route("/xiaomi-mimo/ecdh", post(ecdh_start))
        .route("/xiaomi-mimo/callback", post(callback))
        .route("/xiaomi-mimo/poll-status", get(poll_status))
        .route("/xiaomi-mimo/token", post(token))
        .route("/xiaomi-mimo/exchange", post(token))
}

fn b64(bytes: impl AsRef<[u8]>) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn b64_decode(value: &str) -> Option<Vec<u8>> {
    let enc = base64::engine::general_purpose::STANDARD;
    enc.decode(value)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value))
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(value))
        .ok()
}

fn pct(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn api_base() -> Option<String> {
    std::env::var(ENV_BASE)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
}

/// X25519 keypair. `publicKey` = base64 SPKI 44-byte sesuai 9router.
pub fn generate_key_pair() -> (String, [u8; 32]) {
    let secret = StaticSecret::random_from_rng(OsRng);
    let public = PublicKey::from(&secret);
    let mut spki = SPKI_PREFIX.to_vec();
    spki.extend_from_slice(public.as_bytes());
    (b64(spki), secret.to_bytes())
}

fn derive_key(private: &[u8; 32], ephemeral_pub: &[u8]) -> Result<[u8; 32], ()> {
    let raw: [u8; 32] = ephemeral_pub.try_into().map_err(|_| ())?;
    let secret = StaticSecret::from(*private);
    let shared = secret.diffie_hellman(&PublicKey::from(raw));
    Ok(Sha256::digest(shared.as_bytes()).into())
}

fn decrypt_u(private: &[u8; 32], u: &str) -> Result<Decrypted, ()> {
    let raw = b64_decode(u).ok_or(())?;
    if raw.len() < 12 + 32 + 16 + 1 {
        return Err(());
    }
    let (nonce, rest) = raw.split_at(12);
    let (ephemeral, rest) = rest.split_at(32);
    let (ciphertext, tag) = rest.split_at(rest.len() - 16);
    let key = derive_key(private, ephemeral)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| ())?;
    let mut payload = ciphertext.to_vec();
    payload.extend_from_slice(tag);
    let plain = cipher
        .decrypt(Nonce::from_slice(nonce), payload.as_slice())
        .map_err(|_| ())?;
    let parsed: Value = serde_json::from_slice(&plain).map_err(|_| ())?;
    if !parsed.is_object() {
        return Err(());
    }
    let sk = parsed
        .get("sk")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(())?
        .to_owned();
    let uid = parsed
        .get("uid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(Decrypted { uid, sk })
}

/// Helper test/offline: enkripsi sungguhan ke session yang sudah didaftarkan.
/// Bukan cara berkomunikasi dengan Xiaomi; hanya untuk round-trip lokal.
pub fn encrypt_for_state(state: &str, plaintext: &[u8]) -> String {
    let private = {
        let map = sessions().lock().unwrap_or_else(|e| e.into_inner());
        map.get(state).map(|s| s.private)
    };
    let Some(private) = private else {
        return String::new();
    };
    let ephemeral = StaticSecret::random_from_rng(OsRng);
    let recipient = StaticSecret::from(private);
    let shared = ephemeral.diffie_hellman(&PublicKey::from(&recipient));
    let key: [u8; 32] = Sha256::digest(shared.as_bytes()).into();
    let cipher = Aes256Gcm::new_from_slice(&key).expect("AES-256 terima key 32-byte");
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let sealed = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .expect("AES-GCM encrypt");
    let split = sealed.len().saturating_sub(16);
    let (ciphertext, tag) = sealed.split_at(split);

    let mut raw = Vec::with_capacity(12 + 32 + sealed.len());
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(PublicKey::from(&ephemeral).as_bytes());
    raw.extend_from_slice(ciphertext);
    raw.extend_from_slice(tag);
    b64(raw)
}

fn make_state(given: Option<String>) -> String {
    if let Some(state) = given {
        let state = state.trim().to_owned();
        if !state.is_empty() {
            return state;
        }
    }
    // ponytail: tanpa crate rand; entropy clock + pid + counter. State sekali pakai.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = NONCE.fetch_add(1, Ordering::Relaxed) as u128;
    let seed = nanos ^ ((std::process::id() as u128) << 64) ^ (seq << 32);
    b64(Sha256::digest(seed.to_le_bytes()))
}

fn start(state: Option<String>) -> Response {
    let state = make_state(state);
    let (public_key, private) = generate_key_pair();
    let authorize_url = format!(
        "{PLATFORM_URL}/authorize?pk={}&redirect_uri={}&kn={KN}",
        pct(&public_key),
        pct(CALLBACK_URL)
    );
    {
        let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| s.created.elapsed() < TTL);
        map.insert(
            state.clone(),
            Session {
                private,
                created: Instant::now(),
                status: "pending".into(),
                result: None,
            },
        );
    }
    ok(json!({
        "state": state,
        "publicKey": public_key,
        "authorizeUrl": authorize_url,
        "redirectUri": CALLBACK_URL,
        "mode": "stub",
        "crypto": "x25519-aes256gcm",
    }))
}

pub async fn authorize(Query(query): Query<HashMap<String, String>>) -> Response {
    start(query.get("state").cloned())
}

pub async fn ecdh_start(Json(body): Json<Value>) -> Response {
    start(body.get("state").and_then(Value::as_str).map(str::to_owned))
}

pub async fn callback(Json(body): Json<Value>) -> Response {
    let state = match req_str(&body, "state") {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let u = match req_str(&body, "u") {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    let private = {
        let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| s.created.elapsed() < TTL);
        match map.get_mut(&state) {
            Some(session) => session.private,
            None => return bad("invalid or expired state").into_response(),
        }
    };
    match decrypt_u(&private, &u) {
        Ok(result) => {
            let uid = result.uid.clone();
            let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = map.get_mut(&state) {
                session.status = "done".into();
                session.result = Some(result);
            }
            // sk tidak pernah masuk response.
            ok(json!({ "status": "done", "state": state, "uid": uid }))
        }
        Err(()) => {
            let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = map.get_mut(&state) {
                session.status = "error".into();
            }
            bad("Could not decrypt callback payload")
                .into_response()
        }
    }
}

pub async fn poll_status(Query(query): Query<HashMap<String, String>>) -> Response {
    let Some(state) = query.get("state").filter(|s| !s.is_empty()) else {
        return bad("Missing state").into_response();
    };
    let status = {
        let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| s.created.elapsed() < TTL);
        map.get(state).map(|s| (s.status.clone(), s.result.as_ref().and_then(|r| r.uid.clone())))
    };
    match status {
        Some((status, uid)) => ok(json!({ "status": status, "state": state, "uid": uid })),
        None => ok(json!({ "status": "unknown", "state": state })),
    }
}

/// ponytail: validasi opsional hanya ke base URL dari env. Token tidak masuk log.
/// Tanpa env tidak ada jaringan, `validated:false`, `mode:"stub"`.
async fn validate_upstream(base: &str, sk: &str) -> (bool, u64) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(NET_TIMEOUT)
        .build()
    else {
        return (false, 0);
    };
    let Ok(res) = client
        .get(format!("{base}/models"))
        .header("Authorization", format!("Bearer {sk}"))
        .header("X-Mimo-Source", "mimocode-cli")
        .send()
        .await
    else {
        return (false, 0);
    };
    if !res.status().is_success() {
        return (false, 0);
    }
    let count = res
        .json::<Value>()
        .await
        .ok()
        .and_then(|v| v.get("data").and_then(Value::as_array).map(|a| a.len() as u64))
        .unwrap_or(0);
    (true, count)
}

pub async fn token(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let mut sk = req_str(&body, "sk")
        .or_else(|_| req_str(&body, "accessToken"))
        .ok();
    let mut uid = body
        .get("uid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let state_id = body
        .get("state")
        .and_then(Value::as_str)
        .map(str::to_owned);

    // Sama seperti /exchange di 9router: hasil /callback diambil dari session.
    if sk.is_none() {
        if let Some(state_id) = &state_id {
            let stored = {
                let map = sessions().lock().unwrap_or_else(|e| e.into_inner());
                map.get(state_id)
                    .filter(|s| s.created.elapsed() < TTL && s.status == "done")
                    .and_then(|s| s.result.clone())
            };
            if let Some(result) = stored {
                uid = result.uid.or(uid);
                sk = Some(result.sk);
            }
        }
    }

    // `u` hanya dipakai bila state terdaftar (hasil /ecdh atau /callback).
    if let (Some(state_id), Some(u)) = (
        state_id.as_deref(),
        body.get("u").and_then(Value::as_str),
    ) {
        let private = {
            let map = sessions().lock().unwrap_or_else(|e| e.into_inner());
            match map.get(state_id) {
                Some(session) if session.created.elapsed() < TTL => session.private,
                _ => return bad("invalid or expired state").into_response(),
            }
        };
        match decrypt_u(&private, u) {
            Ok(result) => {
                uid = result.uid.or(uid);
                sk = Some(result.sk);
            }
            Err(()) => return bad("Could not decrypt callback payload").into_response(),
        }
    }

    // Client boleh mengirim `url`, tapi diabaikan: fetch hanya ke env base.
    let Some(sk) = sk.filter(|s| !s.is_empty()) else {
        return bad("Missing sk (decrypted callback key)").into_response();
    };
    let base = api_base();
    let (validated, model_count) = match &base {
        Some(base) => validate_upstream(base, &sk).await,
        None => (false, 0),
    };
    let base_url = base
        .clone()
        .unwrap_or_else(|| DEFAULT_BASE.to_owned());
    let email = uid.as_ref().map(|u| format!("{u}@xiaomi"));
    let display = uid
        .as_ref()
        .map(|u| format!("Xiaomi {u}"))
        .unwrap_or_else(|| "Xiaomi MiMo".into());

    let mut data = json!({
        "accessToken": sk,
        "testStatus": if validated { "active" } else { "untested" },
    });
    {
        let psd = psd_mut(&mut data);
        psd.insert("uid".into(), json!(uid));
        psd.insert("baseUrl".into(), json!(base_url));
        psd.insert("authMethod".into(), json!("oauth"));
        psd.insert("provider".into(), json!("OAuth"));
        psd.insert("region".into(), json!("cn"));
        psd.insert("modelCount".into(), json!(model_count));
        psd.insert(
            "validationMode".into(),
            json!(if base.is_some() { "env" } else { "stub" }),
        );
    }
    let conn = connection("xiaomi-mimo", "oauth", data, Some(display), email);
    let out = safe(&conn);
    match upsert(&state, conn) {
        Ok(()) => ok(json!({
            "success": true,
            "validated": validated,
            "modelCount": model_count,
            "mode": if base.is_some() { "env" } else { "stub" },
            "connection": out,
        })),
        Err(e) => e.into_response(),
    }
}
