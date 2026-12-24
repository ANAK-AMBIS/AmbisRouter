//! OAuth CodeBuddy (CN + intl) dan WorkBuddy.
//!
//! Flow-nya bukan authorization_code biasa, tapi "browser state polling":
//!   1. `POST {stateUrl}?platform={platform}` → `{data:{state, authUrl}}`
//!   2. buka `authUrl` di browser, user login
//!   3. `GET {tokenUrl}?state={state}` berulang sampai `code == 0`
//!      (`code == 11217` berarti masih menunggu login)
//!
//! Path mengikuti `src/app/api/oauth/[provider]/[action]/route.js` 9router:
//! `GET /{provider}/device-code` dan `POST /{provider}/poll`.
//! WorkBuddy memakai backend yang sama dengan CodeBuddy intl, hanya beda domain.

use crate::oauth::common::{
    bad, connection, decode_jwt_claims, json_response, ok, opt_str, psd_mut, req_str,
};
use crate::{ApiError, Components, Connection};
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(20);
/// Selaras dengan `pollInterval` registry (5000 ms).
const POLL_INTERVAL_SECS: u64 = 5;

struct Profile {
    id: &'static str,
    domain: &'static str,
    /// `ide` untuk CodeBuddy intl / WorkBuddy; `CLI` untuk CodeBuddy CN.
    platform: &'static str,
    user_agent: &'static str,
}

const PROFILES: &[Profile] = &[
    Profile {
        id: "codebuddy-intl",
        domain: "www.codebuddy.ai",
        platform: "ide",
        user_agent: "IDE/2.108.1 CodeBuddy/2.108.1",
    },
    Profile {
        id: "codebuddy-cn",
        domain: "copilot.tencent.com",
        platform: "CLI",
        user_agent: "IDE/2.108.1 CodeBuddy/2.108.1",
    },
    Profile {
        id: "workbuddy",
        domain: "www.workbuddy.ai",
        platform: "ide",
        user_agent: "IDE/2.108.1 CodeBuddy/2.108.1",
    },
];

/// Alias katalog (`cbai`, `wbai`) juga diterima supaya klien boleh pakai keduanya.
fn profile(provider: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == provider).or_else(|| {
        let id = &ambis_shared::providers::get(provider)?.id;
        PROFILES.iter().find(|p| p.id == id)
    })
}

/// Domain dan User-Agent resmi untuk varian ini.
pub(crate) fn address(provider: &str) -> Option<(&'static str, &'static str)> {
    profile(provider).map(|p| (p.domain, p.user_agent))
}

fn state_url(p: &Profile) -> String {
    format!("https://{}/v2/plugin/auth/state?platform={}", p.domain, p.platform)
}

fn token_url(p: &Profile, state: &str) -> String {
    let mut url = reqwest::Url::parse(&format!("https://{}/v2/plugin/auth/token", p.domain))
        .expect("static token url");
    url.query_pairs_mut().append_pair("state", state);
    url.into()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default()
}

/// Header yang dikirim plugin resmi. Tanpa `X-Domain` yang cocok, gateway
/// menolak request sebagai "bukan dari client resmi".
fn request_headers(p: &Profile, state_only: bool) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("Accept", "application/json".to_owned()),
        ("User-Agent", p.user_agent.to_owned()),
        ("X-Requested-With", "XMLHttpRequest".to_owned()),
        ("X-Domain", p.domain.to_owned()),
        ("X-No-Authorization", "true".to_owned()),
        ("X-No-User-Id", "true".to_owned()),
        ("X-Product", "SaaS".to_owned()),
    ];
    if !state_only {
        headers.push(("X-No-Enterprise-Id", "true".to_owned()));
        headers.push(("X-No-Department-Info", "true".to_owned()));
    }
    headers
}

/// Ambil `data` dari envelope `{code, msg, data}`; `code != 0` dianggap gagal.
fn envelope(value: &Value, what: &str) -> Result<Value, ApiError> {
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = value
            .get("msg")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown error");
        return Err(ApiError::internal(format!("{what} failed: {msg} (code {code})")));
    }
    Ok(value.get("data").cloned().unwrap_or(json!({})))
}

/// Router di-merge lead di `/api/oauth`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/{provider}/device-code", get(device_code))
        .route("/{provider}/poll", post(poll))
}

async fn device_code(Path(provider): Path<String>) -> Result<Response, ApiError> {
    let p = profile(&provider).ok_or_else(|| bad("unsupported provider"))?;
    let mut req = client().post(state_url(p)).json(&json!({}));
    for (key, value) in request_headers(p, true) {
        req = req.header(key, value);
    }
    // `platForm` (P kapital) adalah varian yang dikirim sebagian build plugin.
    req = req.header("platForm", p.platform);

    let res = req
        .send()
        .await
        .map_err(|_| ApiError::internal("upstream unreachable"))?;
    let body = read_envelope(res).await?;
    let data = envelope(&body, "state request")?;
    let state = opt_str(&data, "state")
        .ok_or_else(|| ApiError::internal("state request returned no state"))?;
    let auth_url = opt_str(&data, "authUrl")
        .ok_or_else(|| ApiError::internal("state request returned no authUrl"))?;

    // Bentuk field mengikuti kontrak generik 9router (`device_code`/`verification_uri`)
    // sekaligus menambah nama aslinya supaya UI bisa menampilkan keduanya.
    Ok(ok(json!({
        "device_code": state,
        "user_code": "",
        "verification_uri": auth_url,
        "verification_uri_complete": auth_url,
        "expires_in": 600,
        "interval": POLL_INTERVAL_SECS,
        "state": state,
        "authUrl": auth_url,
        "provider": p.id,
    })))
}

async fn poll(
    State(state_ctx): State<Arc<Components>>,
    Path(provider): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let p = profile(&provider).ok_or_else(|| bad("unsupported provider"))?;
    let device_code = req_str(&body, "deviceCode")
        .or_else(|_| req_str(&body, "device_code"))
        .or_else(|_| req_str(&body, "state"))?;

    let mut req = client().get(token_url(p, &device_code));
    for (key, value) in request_headers(p, false) {
        req = req.header(key, value);
    }
    let res = req
        .send()
        .await
        .map_err(|_| ApiError::internal("upstream unreachable"))?;
    let status = res.status();
    if !status.is_success() {
        // Body dibuang: belum berisi token, tapi jaga-jaga.
        return Ok(json_response(
            StatusCode::OK,
            json!({ "success": false, "error": "request_failed", "pending": true }),
        ));
    }
    let body = res
        .json::<Value>()
        .await
        .map_err(|_| ApiError::internal("invalid upstream JSON"))?;

    let code = body.get("code").and_then(Value::as_i64).unwrap_or(-1);
    // 11217 = login belum selesai; klien harus lanjut polling.
    if code == 11217 {
        return Ok(ok(json!({
            "success": false,
            "error": "authorization_pending",
            "pending": true,
        })));
    }
    if code != 0 {
        let msg = body
            .get("msg")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown error");
        return Ok(ok(json!({
            "success": false,
            "error": msg,
            "pending": false,
            "fatal": true,
        })));
    }

    let data = body.get("data").cloned().unwrap_or(json!({}));
    let access_token = opt_str(&data, "accessToken")
        .ok_or_else(|| ApiError::internal("token response returned no accessToken"))?;
    let refresh_token = opt_str(&data, "refreshToken");
    let expires_in = data.get("expiresIn").and_then(Value::as_u64).unwrap_or(86_400);
    let account = account_of(&access_token);

    let mut payload = json!({
        "accessToken": access_token,
        "refreshToken": refresh_token,
        "expiresIn": expires_in,
        "tokenType": opt_str(&data, "tokenType").unwrap_or_else(|| "Bearer".into()),
    });
    // `psd_mut` menyiapkan `payload.providerSpecificData` dan mengembalikan
    // referensi ke map itu. Jangan dibungkus lagi (insert psd utuh akan
    // menghasilkan providerSpecificData.providerSpecificData).
    {
        let psd = psd_mut(&mut payload);
        psd.insert("authMethod".into(), json!("oauth"));
        if let Some(email) = account.email.clone() {
            psd.insert("email".into(), json!(email));
        }
    }

    let conn = connection(
        p.id,
        "oauth",
        payload,
        Some(match p.id {
            "workbuddy" => "WorkBuddy".to_owned(),
            "codebuddy-cn" => "CodeBuddy CN".to_owned(),
            _ => "CodeBuddy".to_owned(),
        }),
        account.email.clone(),
    );
    let id = conn.id.clone();
    save(&state_ctx, conn)?;

    Ok(ok(json!({
        "success": true,
        "connection": { "id": id, "provider": p.id },
    })))
}

async fn read_envelope(res: reqwest::Response) -> Result<Value, ApiError> {
    let status = res.status();
    if !status.is_success() {
        return Err(ApiError::internal(format!("upstream returned {status}")));
    }
    res.json::<Value>()
        .await
        .map_err(|_| ApiError::internal("invalid upstream JSON"))
}

#[derive(Default)]
struct Account {
    email: Option<String>,
}

/// Email diambil dari klaim JWT access token bila ada; token bukan JWT → kosong.
fn account_of(access_token: &str) -> Account {
    let Some(claims) = decode_jwt_claims(access_token) else {
        return Account::default();
    };
    let email = ["email", "preferred_username", "upn"]
        .iter()
        .find_map(|key| claims.get(*key).and_then(Value::as_str))
        .filter(|s| s.contains('@'))
        .map(str::to_owned);
    Account { email }
}

fn save(state: &Arc<Components>, conn: Connection) -> Result<(), ApiError> {
    crate::oauth::common::upsert(state, conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_provider_ids_and_aliases() {
        assert_eq!(profile("workbuddy").map(|p| p.domain), Some("www.workbuddy.ai"));
        // alias katalog juga harus diterima
        assert_eq!(profile("wbai").map(|p| p.domain), Some("www.workbuddy.ai"));
        assert_eq!(profile("cbai").map(|p| p.domain), Some("www.codebuddy.ai"));
        assert!(profile("openrouter").is_none());
    }

    #[test]
    fn token_url_escapes_state() {
        let p = profile("workbuddy").expect("profile");
        let url = token_url(p, "a b&c");
        assert!(url.ends_with("/v2/plugin/auth/token?state=a+b%26c") || url.contains("state=a+b%26c"));
    }

    #[test]
    fn envelope_surfaces_upstream_code() {
        let err = envelope(
            &json!({ "code": 11217, "msg": "login ing" }),
            "state request",
        )
        .expect_err("non-zero code");
        assert!(err.message.contains("11217"));
    }

    #[test]
    fn account_email_from_jwt() {
        use base64::Engine;
        let claims = json!({ "email": "user@example.com" }).to_string();
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims);
        let token = format!("h.{payload}.s");
        assert_eq!(account_of(&token).email.as_deref(), Some("user@example.com"));
        assert!(account_of("bukan-jwt").email.is_none());
    }

    /// Regresi: menulis psd lewat `psd_mut` harus menyisipkan field ke
    /// providerSpecificData, bukan membungkusnya dua kali / menghapus token.
    #[test]
    fn psd_merge_preserves_payload_and_psd() {
        let mut payload = json!({ "accessToken": "tok" });
        {
            let psd = psd_mut(&mut payload);
            psd.insert("authMethod".into(), json!("oauth"));
            psd.insert("email".into(), json!("u@example.com"));
        }

        assert_eq!(payload["accessToken"], json!("tok"));
        assert_eq!(
            payload["providerSpecificData"]["email"],
            json!("u@example.com")
        );
        assert_eq!(
            payload["providerSpecificData"]["authMethod"],
            json!("oauth")
        );
    }
}
