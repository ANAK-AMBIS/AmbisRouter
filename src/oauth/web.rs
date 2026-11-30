//! Port flow OAuth web 9router: chatgpt-web / gemini-web (cookie capture dari
//! `/api/providers/web-login`) dan antigravity (`/api/oauth/[provider]/exchange`
//! + `postExchange`). Kredensial klien masuk `data`/`providerSpecificData`;
//! setiap response koneksi lewat `common::safe` (secret recursive terhapus).
//!
//! Sumber: src/app/api/providers/web-login/route.js, open-sse/services/
//! webLoginConfig.js + webIdentity.js, src/app/api/oauth/[provider]/[action]/
//! route.js, src/lib/oauth/providers/antigravity.js. `antigravity-mitm` hanya
//! MITM CLI proxy (src/mitm/*), bukan endpoint OAuth — tidak di-port di sini.

use crate::oauth::common::{
    bad, connection, decode_jwt_claims, ok, opt_str, psd_mut, safe, upsert,
};
use crate::{Components, Connection};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const CHATGPT_COOKIE: &str = "__Secure-next-auth.session-token";
const GEMINI_COOKIE: &str = "__Secure-1PSID";
const GEMINI_EXTRA_COOKIE: &str = "__Secure-1PSIDTS";
const VERIFY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Kind {
    Chatgpt,
    Gemini,
    Antigravity,
}

impl Kind {
    fn env(self) -> &'static str {
        match self {
            Self::Chatgpt => "OAUTH_CHATGPT_WEB_BASE_URL",
            Self::Gemini => "OAUTH_GEMINI_WEB_BASE_URL",
            Self::Antigravity => "OAUTH_ANTIGRAVITY_BASE_URL",
        }
    }
    fn provider(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt-web",
            Self::Gemini => "gemini-web",
            Self::Antigravity => "antigravity",
        }
    }
    fn display(self) -> &'static str {
        match self {
            Self::Chatgpt => "ChatGPT Web",
            Self::Gemini => "Gemini Web",
            Self::Antigravity => "Antigravity",
        }
    }
}

/// Relatif terhadap `/api/oauth`; lead me-merge di `oauth::mod`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/chatgpt-web/import", post(chatgpt_web_import))
        .route("/gemini-web/import", post(gemini_web_import))
        .route("/antigravity/import", post(antigravity_import))
}

/// Hasil probe upstream. `email` dipakai untuk menamai koneksi; `error` tidak
/// pernah berisi body upstream (bisa memantulkan cookie/token klien).
struct Verify {
    verified: bool,
    offline: bool,
    error: Option<String>,
    email: Option<String>,
}

impl Verify {
    fn offline() -> Self {
        Self {
            verified: false,
            offline: true,
            error: Some("offline mode".into()),
            email: None,
        }
    }
    fn failed(reason: &str) -> Self {
        Self {
            verified: false,
            offline: false,
            error: Some(reason.to_owned()),
            email: None,
        }
    }
    fn verified(email: Option<String>) -> Self {
        Self {
            verified: true,
            offline: false,
            error: None,
            email,
        }
    }
}

fn base_url(env: &str) -> Option<String> {
    std::env::var(env)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
}

fn credential(body: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| opt_str(body, key))
}

fn cookie_value(raw: &str, name: &str) -> Option<String> {
    raw.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        if key == name && !value.is_empty() {
            Some(value.to_owned())
        } else {
            None
        }
    })
}

/// Bentuk ulang cookie klien menjadi header Cookie minimal — nilai aslinya
/// tidak pernah dikirim balik ke response.
fn normalize_cookie(raw: &str, name: &str) -> Option<String> {
    let value = cookie_value(raw, name)?;
    Some(format!("{name}={value};"))
}

/// Ponytail: tanpa regex; terjemahan literal dari
/// `/"SNlM0e"\s*:\s*"[^"]+"/` di webIdentity.js.
fn has_snlm0e(text: &str) -> bool {
    let Some(pos) = text.find("\"SNlM0e\"") else {
        return false;
    };
    let rest = &text[pos + "\"SNlM0e\"".len()..];
    let Some(colon) = rest.find(':') else {
        return false;
    };
    let rest = rest[colon + 1..].trim_start();
    rest.starts_with('"') && rest[1..].find('"').is_some_and(|end| end > 0)
}

fn client() -> Option<reqwest::Client> {
    reqwest::Client::builder().timeout(VERIFY_TIMEOUT).build().ok()
}

async fn get(client: &reqwest::Client, url: String, credential: &str, bearer: bool) -> Option<reqwest::Response> {
    let mut req = if bearer {
        client.get(url).header("Authorization", format!("Bearer {credential}"))
    } else {
        client.get(url).header("Cookie", credential)
    };
    req = req.header("Accept", "application/json");
    req.send().await.ok()
}

async fn verify(kind: Kind, credential: &str) -> Verify {
    let Some(base) = base_url(kind.env()) else {
        // ponytail: tanpa env override tidak ada network; stub aman sesuai kontrak port.
        return Verify::offline();
    };
    let Some(http) = client() else {
        return Verify::failed("verify client unavailable");
    };

    let url = match kind {
        Kind::Chatgpt => format!("{base}/api/auth/session"),
        Kind::Gemini => format!("{base}/app"),
        Kind::Antigravity => format!("{base}/oauth2/v1/userinfo?alt=json"),
    };
    let Some(res) = get(&http, url, credential, matches!(kind, Kind::Antigravity)).await else {
        return Verify::failed("upstream unreachable");
    };
    let status = res.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Verify::failed("credential rejected by upstream");
    }
    if !status.is_success() {
        return Verify::failed(&format!("upstream returned HTTP {}", status.as_u16()));
    }

    match kind {
        Kind::Chatgpt => {
            let Ok(json) = res.json::<Value>().await else {
                return Verify::failed("upstream returned invalid JSON");
            };
            let email = json
                .get("user")
                .and_then(|u| u.get("email"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if email.is_none() {
                return Verify::failed("upstream session is not signed in");
            }
            Verify::verified(email)
        }
        Kind::Gemini => {
            let Ok(text) = res.text().await else {
                return Verify::failed("upstream returned invalid body");
            };
            if !has_snlm0e(&text) {
                return Verify::failed("upstream session is not signed in");
            }
            Verify::verified(None)
        }
        Kind::Antigravity => {
            let Ok(json) = res.json::<Value>().await else {
                return Verify::failed("upstream returned invalid JSON");
            };
            let email = json
                .get("email")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if email.is_none() {
                return Verify::failed("upstream session is not signed in");
            }
            Verify::verified(email)
        }
    }
}

/// Simpan dulu, lalu bangun response dari `safe(&conn)` — secret tidak pernah
/// ikut keluar meski koneksi baru saja di-upsert.
fn respond(state: &Arc<Components>, conn: Connection, result: Verify) -> Response {
    let connection = safe(&conn);
    let mut out = json!({ "connection": connection });
    if let Some(obj) = out.as_object_mut() {
        obj.insert("success".into(), json!(!result.offline));
        obj.insert("verified".into(), json!(result.verified));
        if let Some(error) = result.error {
            obj.insert("error".into(), json!(error));
        }
    }
    if let Err(err) = upsert(state, conn) {
        return err.into_response();
    }
    ok(out)
}

fn common_psd(data: &mut Value, cookie_name: &str, verified: bool) {
    let psd = psd_mut(data);
    psd.insert("authMethod".into(), json!("web-login"));
    psd.insert("tokenSource".into(), json!("cookie"));
    psd.insert("cookieName".into(), json!(cookie_name));
    psd.insert("verified".into(), json!(verified));
}

pub async fn chatgpt_web_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let raw = match credential(&body, &["cookie", "sessionToken", "token"]) {
        Some(raw) => raw,
        None => return bad("Cookie is required").into_response(),
    };
    let cookie = match normalize_cookie(&raw, CHATGPT_COOKIE) {
        Some(cookie) => cookie,
        None => return bad("Cookie must contain __Secure-next-auth.session-token").into_response(),
    };

    let result = verify(Kind::Chatgpt, &cookie).await;
    let email = result.email.clone().or_else(|| opt_str(&body, "email"));
    let name = opt_str(&body, "name")
        .or_else(|| email.clone())
        .unwrap_or_else(|| Kind::Chatgpt.display().into());

    let mut data = json!({ "cookie": cookie, "testStatus": "active", "isActive": true });
    common_psd(&mut data, CHATGPT_COOKIE, result.verified);
    respond(
        &state,
        connection(Kind::Chatgpt.provider(), "cookie", data, Some(name), email),
        result,
    )
}

pub async fn gemini_web_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let raw = match credential(&body, &["cookie", "psid", "token"]) {
        Some(raw) => raw,
        None => return bad("Cookie is required").into_response(),
    };
    let mut cookie = match normalize_cookie(&raw, GEMINI_COOKIE) {
        Some(cookie) => cookie,
        None => return bad("Cookie must contain __Secure-1PSID").into_response(),
    };
    if let Some(extra) = cookie_value(&raw, GEMINI_EXTRA_COOKIE) {
        cookie.push_str(&format!(" {GEMINI_EXTRA_COOKIE}={extra};"));
    }

    let result = verify(Kind::Gemini, &cookie).await;
    let email = result.email.clone().or_else(|| opt_str(&body, "email"));
    let name = opt_str(&body, "name")
        .or_else(|| email.clone())
        .unwrap_or_else(|| Kind::Gemini.display().into());

    let mut data = json!({ "cookie": cookie, "testStatus": "active", "isActive": true });
    common_psd(&mut data, GEMINI_COOKIE, result.verified);
    respond(
        &state,
        connection(Kind::Gemini.provider(), "cookie", data, Some(name), email),
        result,
    )
}

pub async fn antigravity_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let access = match credential(&body, &["accessToken", "access_token", "token"]) {
        Some(token) => token,
        None => return bad("Access token is required").into_response(),
    };

    // ponytail: 9router exchange menerima code JWT; decode lokal untuk email,
    // tanpa verifikasi signature (tidak ada public key di sisi router).
    let jwt_source = credential(&body, &["idToken", "id_token", "code"])
        .unwrap_or_else(|| access.clone());
    let claims = if jwt_source.starts_with("eyJ") {
        decode_jwt_claims(&jwt_source)
    } else {
        None
    };
    let claim_email = claims
        .as_ref()
        .and_then(|c| {
            c.get("email")
                .or_else(|| c.get("preferred_username"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let result = verify(Kind::Antigravity, &access).await;
    let email = result
        .email
        .clone()
        .or(claim_email)
        .or_else(|| opt_str(&body, "email"));
    let name = opt_str(&body, "name")
        .or_else(|| email.clone())
        .unwrap_or_else(|| Kind::Antigravity.display().into());

    let mut data = json!({ "accessToken": access, "testStatus": "active", "isActive": true });
    if let Some(refresh) = credential(&body, &["refreshToken", "refresh_token"]) {
        data["refreshToken"] = json!(refresh);
    }
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!("oauth"));
        psd.insert("provider".into(), json!(Kind::Antigravity.display()));
        psd.insert("verified".into(), json!(result.verified));
        psd.insert("scope".into(), json!(opt_str(&body, "scope")));
        psd.insert("projectId".into(), json!(opt_str(&body, "projectId")));
        psd.insert("expiresIn".into(), json!(body.get("expiresIn").cloned()));
        if let Some(id_token) = credential(&body, &["idToken", "id_token"]) {
            psd.insert("idToken".into(), json!(id_token));
        }
    }
    respond(
        &state,
        connection(Kind::Antigravity.provider(), "oauth", data, Some(name), email),
        result,
    )
}
