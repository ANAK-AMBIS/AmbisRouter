//! Port import-only endpoint OAuth 9router. Semua kredensial masuk `Connection.data`
//! (token) / `data.providerSpecificData` (metadata). Response memakai `common::safe`.
//!
//! Asumsi port: endpoint yang di source melakukan validasi upstream (kiro, zed, iflow,
//! xiaomi, gitlab) dijalankan offline. Koneksi tetap disimpan; field `validated` /
//! `verified` menandakan tidak ada verifikasi network. Tidak ada dependency baru.

use crate::oauth::common::{
    bad, connection, decode_jwt_claims, new_id, now_iso, ok, opt_str, psd_mut, req_str, safe,
    upsert,
};
use crate::{ApiError, Components, Connection};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Path relatif terhadap `/api/oauth` (lead yang merge di `admin_api`).
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route("/codex/import-token", post(codex_import_token))
        .route("/codex/bulk-import", post(codex_bulk_import))
        .route("/cursor/auto-import", get(cursor_auto_import))
        .route("/cursor/import", post(cursor_import))
        .route("/kiro/api-key", post(kiro_api_key))
        .route("/kiro/import", post(kiro_import))
        .route("/kiro/import-cli-proxy", post(kiro_import_cli_proxy))
        .route("/zed/import", post(zed_import))
        .route("/grok-cli/bulk-import", post(grok_bulk_import))
        .route("/gitlab/pat", post(gitlab_pat))
        .route("/iflow/cookie", post(iflow_cookie))
        .route("/xiaomi-mimo/api-key", post(xiaomi_api_key))
        .route("/xiaomi-mimo/auto-import", get(xiaomi_auto_import))
}

/// `safe()` memakai nama field Rust (`auth_type`, `is_active`); tambahkan alias camelCase
/// supaya bentuk respons cocok dengan 9router. Tidak ada secret di sini.
fn view(conn: &Connection) -> Value {
    let mut out = safe(conn);
    if let Some(obj) = out.as_object_mut() {
        obj.insert("authType".into(), json!(conn.auth_type));
        obj.insert("isActive".into(), json!(conn.is_active));
    }
    out
}

fn store(state: &Arc<Components>, conn: Connection) -> Result<Value, ApiError> {
    let out = view(&conn);
    upsert(state, conn)?;
    Ok(out)
}

fn saved(state: &Arc<Components>, conn: Connection) -> Response {
    match store(state, conn) {
        Ok(out) => ok(json!({ "success": true, "connection": out })),
        Err(e) => e.into_response(),
    }
}

fn email_from_claims(claims: &Value) -> Option<String> {
    claims
        .get("email")
        .or_else(|| claims.get("preferred_username"))
        .or_else(|| {
            claims
                .get("https://api.openai.com/profile")
                .and_then(|p| p.get("email"))
        })
        .or_else(|| claims.get("profile").and_then(|p| p.get("email")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn pick_str(obj: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| obj.get(*key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn accounts_from(body: &Value) -> Vec<&Value> {
    if let Some(arr) = body.as_array() {
        return arr.iter().collect();
    }
    if let Some(arr) = body.get("accounts").and_then(Value::as_array) {
        return arr.iter().collect();
    }
    if body.is_object() {
        return vec![body];
    }
    Vec::new()
}

// ---------------------------------------------------------------- codex

pub async fn codex_import_token(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let token = match req_str(&body, "accessToken").or_else(|_| req_str(&body, "token")) {
        Ok(t) => t.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    if token.is_empty() {
        return bad("Access token is required").into_response();
    }

    let claims = decode_jwt_claims(&token);
    let email = claims
        .as_ref()
        .and_then(email_from_claims)
        .or_else(|| opt_str(&body, "email"));
    let auth = claims
        .as_ref()
        .and_then(|c| c.get("https://api.openai.com/auth"));
    let account_id = auth
        .and_then(|a| a.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let plan = auth
        .and_then(|a| a.get("chatgpt_plan_type"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let jwt_exp = claims.as_ref().and_then(|c| c.get("exp")).cloned();

    let mut data = json!({ "accessToken": token, "testStatus": "active" });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!("access_token"));
        if let Some(v) = &account_id {
            psd.insert("chatgptAccountId".into(), json!(v));
        }
        if let Some(v) = &plan {
            psd.insert("chatgptPlanType".into(), json!(v));
        }
        if let Some(v) = jwt_exp {
            psd.insert("jwtExp".into(), v);
        }
    }
    let name = opt_str(&body, "name")
        .or_else(|| email.clone())
        .unwrap_or_else(|| "ChatGPT Access Token".into());
    let conn = connection("codex", "access_token", data, Some(name), email);

    match store(&state, conn) {
        Ok(mut out) => {
            out["workspace"] = json!(account_id);
            out["plan"] = json!(plan);
            ok(json!({ "success": true, "connection": out }))
        }
        Err(e) => e.into_response(),
    }
}

pub async fn codex_bulk_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let accounts = accounts_from(&body);
    if accounts.is_empty() {
        return bad("No accounts provided").into_response();
    }
    let mut results = Vec::new();
    let (mut success, mut failed) = (0usize, 0usize);
    for (i, raw) in accounts.iter().enumerate() {
        match import_codex_item(&state, raw) {
            Ok(id) => {
                results.push(json!({ "index": i, "ok": true, "id": id }));
                success += 1;
            }
            Err(err) => {
                results.push(json!({ "index": i, "ok": false, "error": err }));
                failed += 1;
            }
        }
    }
    ok(json!({
        "imported": success,
        "skipped": failed,
        "success": success,
        "failed": failed,
        "results": results,
    }))
}

fn import_codex_item(state: &Arc<Components>, raw: &Value) -> Result<String, String> {
    let obj = raw
        .as_object()
        .ok_or_else(|| "Item is not an object".to_owned())?;
    let token = obj
        .get("accessToken")
        .or_else(|| obj.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing accessToken".to_owned())?
        .to_owned();

    // ponytail: salin field item lalu buang yang dikontrol server; token secret tetap
    // disimpan di `data` (safe() menghapusnya dari response).
    let mut data = Value::Object(obj.clone());
    if let Some(map) = data.as_object_mut() {
        for key in [
            "id",
            "provider",
            "authType",
            "auth_type",
            "createdAt",
            "updatedAt",
        ] {
            map.remove(key);
        }
        map.insert("accessToken".into(), json!(token));
        map.insert("testStatus".into(), json!("active"));
        map.insert("isActive".into(), json!(true));
        if map.get("lastRefreshAt").is_none() {
            map.insert("lastRefreshAt".into(), json!(now_iso()));
        }
    }

    let claims_token = pick_str(raw, &["idToken", "id_token"]).unwrap_or_else(|| token.clone());
    let claims = decode_jwt_claims(&claims_token);
    let email = opt_str(raw, "email").or_else(|| claims.as_ref().and_then(email_from_claims));
    {
        let psd = psd_mut(&mut data);
        if psd.get("chatgptAccountId").is_none() {
            if let Some(v) = claims
                .as_ref()
                .and_then(|c| c.get("https://api.openai.com/auth"))
                .and_then(|a| a.get("chatgpt_account_id"))
                .and_then(Value::as_str)
            {
                psd.insert("chatgptAccountId".into(), json!(v));
            }
        }
        if psd.get("chatgptPlanType").is_none() {
            if let Some(v) = claims
                .as_ref()
                .and_then(|c| c.get("https://api.openai.com/auth"))
                .and_then(|a| a.get("chatgpt_plan_type"))
                .and_then(Value::as_str)
            {
                psd.insert("chatgptPlanType".into(), json!(v));
            }
        }
    }
    let name = opt_str(raw, "name").or_else(|| email.clone());
    let conn = connection("codex", "oauth", data, name, email);
    let id = conn.id.clone();
    upsert(state, conn).map_err(|e| e.message)?;
    Ok(id)
}

// ---------------------------------------------------------------- cursor

fn normalize_stored(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(s)) => s,
        _ => raw.to_owned(),
    }
}

fn home_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn cursor_db_candidates() -> Vec<PathBuf> {
    let home = home_dir();
    let mut out = Vec::new();
    for var in ["APPDATA", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            out.push(PathBuf::from(&base).join("Cursor/User/globalStorage/state.vscdb"));
            out.push(
                PathBuf::from(&base).join("Cursor - Insiders/User/globalStorage/state.vscdb"),
            );
        }
    }
    out.push(home.join("AppData/Roaming/Cursor/User/globalStorage/state.vscdb"));
    out.push(home.join("AppData/Local/Cursor/User/globalStorage/state.vscdb"));
    out.push(home.join("AppData/Local/Programs/Cursor/User/globalStorage/state.vscdb"));
    out.push(home.join(".config/Cursor/User/globalStorage/state.vscdb"));
    out.push(home.join(".config/cursor/User/globalStorage/state.vscdb"));
    out
}

/// (accessToken, refreshToken, machineId) dari `itemTable`. Read-only: tak pernah buat file.
fn read_cursor_tokens(
    path: &Path,
) -> Result<(Option<String>, Option<String>, Option<String>), rusqlite::Error> {
    let db = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut stmt = db.prepare("SELECT value FROM itemTable WHERE key=?1 LIMIT 1")?;
    let mut query = |key: &str| -> Option<String> {
        stmt.query_row(rusqlite::params![key], |row| row.get::<_, String>(0))
            .ok()
            .map(|v| normalize_stored(&v))
            .filter(|s| !s.is_empty())
    };
    let access = ["cursorAuth/accessToken", "cursorAuth/token"]
        .iter()
        .find_map(|key| query(key));
    let refresh = query("cursorAuth/refreshToken");
    let machine = [
        "storage.serviceMachineId",
        "storage.machineId",
        "telemetry.machineId",
    ]
    .iter()
    .find_map(|key| query(key));
    Ok((access, refresh, machine))
}

pub async fn cursor_auto_import(State(state): State<Arc<Components>>) -> Response {
    let candidates = cursor_db_candidates();
    let Some(path) = candidates.iter().find(|p| p.is_file()) else {
        let checked = candidates
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        return ok(json!({
            "ok": false,
            "found": false,
            "error": format!("Cursor database not found. Checked:\n{checked}"),
        }));
    };

    match read_cursor_tokens(path) {
        Ok((Some(access), refresh, Some(machine))) => {
            let claims = decode_jwt_claims(&access);
            let email = claims.as_ref().and_then(email_from_claims);
            let mut data = json!({ "accessToken": access, "testStatus": "active" });
            if let Some(refresh) = refresh {
                data["refreshToken"] = json!(refresh);
            }
            {
                let psd = psd_mut(&mut data);
                psd.insert("machineId".into(), json!(machine));
                psd.insert("authMethod".into(), json!("auto_imported"));
                psd.insert("provider".into(), json!("Imported"));
            }
            saved(&state, connection("cursor", "oauth", data, None, email))
        }
        Ok(_) => ok(json!({
            "ok": false,
            "found": false,
            "error": "No Cursor credentials found in state.vscdb",
        })),
        Err(e) => ok(json!({
            "ok": false,
            "found": false,
            "error": format!("Failed to read Cursor database: {e}"),
        })),
    }
}

pub async fn cursor_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let access = match req_str(&body, "accessToken").or_else(|_| req_str(&body, "token")) {
        Ok(t) => t.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    let machine = match req_str(&body, "machineId") {
        Ok(m) => m.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    if access.is_empty() || machine.is_empty() {
        return bad("Access token and machine ID are required").into_response();
    }

    let claims = decode_jwt_claims(&access);
    let email = claims
        .as_ref()
        .and_then(email_from_claims)
        .or_else(|| opt_str(&body, "email"));
    let mut data = json!({ "accessToken": access, "testStatus": "active" });
    {
        let psd = psd_mut(&mut data);
        psd.insert("machineId".into(), json!(machine));
        psd.insert("authMethod".into(), json!("imported"));
        psd.insert("provider".into(), json!("Imported"));
    }
    saved(
        &state,
        connection("cursor", "oauth", data, opt_str(&body, "name"), email),
    )
}

// ---------------------------------------------------------------- kiro

pub async fn kiro_api_key(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let key = match req_str(&body, "apiKey").or_else(|_| req_str(&body, "token")) {
        Ok(k) => k.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    if key.is_empty() {
        return bad("API key is required").into_response();
    }
    let region = opt_str(&body, "region").unwrap_or_else(|| "us-east-1".into());
    let email = decode_jwt_claims(&key)
        .as_ref()
        .and_then(email_from_claims)
        .or_else(|| opt_str(&body, "email"));

    let mut data = json!({ "accessToken": key, "testStatus": "active" });
    {
        let psd = psd_mut(&mut data);
        psd.insert("region".into(), json!(region));
        psd.insert("authMethod".into(), json!("api_key"));
        psd.insert("provider".into(), json!("API Key"));
        if let Some(arn) = opt_str(&body, "profileArn") {
            psd.insert("profileArn".into(), json!(arn));
        }
    }
    // ponytail: tanpa validasi upstream (offline); testStatus active sesuai import 9router.
    saved(&state, connection("kiro", "api_key", data, None, email))
}

pub async fn kiro_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let refresh = match req_str(&body, "refreshToken") {
        Ok(t) => t.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    let client_id = opt_str(&body, "clientId");
    let client_secret = opt_str(&body, "clientSecret");
    let region = opt_str(&body, "region").unwrap_or_else(|| "us-east-1".into());
    let is_idc = client_id.is_some() && client_secret.is_some();
    let access = opt_str(&body, "accessToken");
    let email = access
        .as_deref()
        .and_then(decode_jwt_claims)
        .and_then(|c| email_from_claims(&c))
        .or_else(|| opt_str(&body, "email"));

    let mut data = json!({ "refreshToken": refresh, "testStatus": "active" });
    if let Some(access) = access {
        data["accessToken"] = json!(access);
    }
    {
        let psd = psd_mut(&mut data);
        psd.insert(
            "authMethod".into(),
            json!(if is_idc { "idc" } else { "imported" }),
        );
        psd.insert(
            "provider".into(),
            json!(if is_idc { "Enterprise" } else { "Imported" }),
        );
        if let Some(arn) = opt_str(&body, "profileArn") {
            psd.insert("profileArn".into(), json!(arn));
        }
        if is_idc {
            psd.insert("clientId".into(), json!(client_id));
            psd.insert("clientSecret".into(), json!(client_secret));
            psd.insert("region".into(), json!(region));
        }
    }
    saved(&state, connection("kiro", "oauth", data, None, email))
}

pub async fn kiro_import_cli_proxy(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let raw = body
        .get("cliProxyAuth")
        .or_else(|| body.get("auth"))
        .or_else(|| body.get("json"))
        .unwrap_or(&body);
    let Some(access) = pick_str(raw, &["accessToken", "access_token"]) else {
        return bad("Missing accessToken").into_response();
    };
    let mut data = json!({ "accessToken": access, "testStatus": "active" });
    if let Some(refresh) = pick_str(raw, &["refreshToken", "refresh_token"]) {
        data["refreshToken"] = json!(refresh);
    }
    if let Some(expiry) = pick_str(raw, &["expiresAt", "expires_at"]) {
        data["expiresAt"] = json!(expiry);
    }
    if let Some(psd_input) = raw.get("providerSpecificData").filter(|v| v.is_object()) {
        data["providerSpecificData"] = psd_input.clone();
    }
    let email = pick_str(raw, &["email"])
        .or_else(|| decode_jwt_claims(&access).as_ref().and_then(email_from_claims));
    saved(&state, connection("kiro", "oauth", data, None, email))
}

// ---------------------------------------------------------------- zed / grok

pub async fn zed_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let access = match req_str(&body, "accessToken") {
        Ok(t) => t.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    let user_id = match req_str(&body, "userId") {
        Ok(u) => u.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    let system_id = opt_str(&body, "systemId").unwrap_or_else(|| new_id("zed-system"));
    let email = opt_str(&body, "email")
        .or_else(|| decode_jwt_claims(&access).as_ref().and_then(email_from_claims));
    let display_name = opt_str(&body, "displayName")
        .unwrap_or_else(|| format!("Zed {user_id}"));

    let mut data = json!({ "accessToken": access, "testStatus": "active" });
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!("imported"));
        psd.insert("userId".into(), json!(user_id));
        psd.insert("systemId".into(), json!(system_id));
        psd.insert("organizationId".into(), json!(opt_str(&body, "organizationId")));
        psd.insert("displayName".into(), json!(display_name));
    }
    match store(&state, connection("zed", "oauth", data, Some(display_name), email)) {
        Ok(mut out) => {
            out["displayName"] = json!(out["name"]);
            ok(json!({ "success": true, "connection": out }))
        }
        Err(e) => e.into_response(),
    }
}

pub async fn grok_bulk_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let accounts = accounts_from(&body);
    if accounts.is_empty() {
        return bad("No accounts provided").into_response();
    }
    let mut results = Vec::new();
    let (mut success, mut failed) = (0usize, 0usize);
    for (i, raw) in accounts.iter().enumerate() {
        match import_grok_item(&state, raw) {
            Ok(email) => {
                results.push(json!({ "index": i, "ok": true, "email": email }));
                success += 1;
            }
            Err(err) => {
                results.push(json!({ "index": i, "ok": false, "error": err }));
                failed += 1;
            }
        }
    }
    ok(json!({
        "total": accounts.len(),
        "success": success,
        "failed": failed,
        "results": results,
    }))
}

fn import_grok_item(state: &Arc<Components>, raw: &Value) -> Result<Value, String> {
    if !raw.is_object() {
        return Err("Item is not an object".into());
    }
    let access = pick_str(raw, &["access_token", "accessToken"])
        .ok_or_else(|| "Missing access_token / accessToken".to_owned())?;
    let refresh = pick_str(raw, &["refresh_token", "refreshToken"]);
    let id_token = pick_str(raw, &["id_token", "idToken"]);
    let email = pick_str(raw, &["email"]).or_else(|| {
        id_token
            .as_deref()
            .and_then(decode_jwt_claims)
            .and_then(|c| email_from_claims(&c))
            .or_else(|| decode_jwt_claims(&access).as_ref().and_then(email_from_claims))
    });
    let expires_at = pick_str(raw, &["expires_at", "expiresAt"]);

    let mut data = json!({ "accessToken": access, "testStatus": "active" });
    if let Some(refresh) = refresh {
        data["refreshToken"] = json!(refresh);
    }
    if let Some(expires) = expires_at {
        data["expiresAt"] = json!(expires);
    } else if raw
        .get("expires_in")
        .or_else(|| raw.get("expiresIn"))
        .and_then(Value::as_u64)
        .is_some_and(|n| n > 0)
    {
        // ponytail: expiry dari expiresIn memakai waktu sekarang (bukan presisi ms).
        data["expiresAt"] = json!(now_iso());
    }
    {
        let psd = psd_mut(&mut data);
        psd.insert("authMethod".into(), json!("device_code"));
        if let Some(id_token) = id_token {
            psd.insert("idToken".into(), json!(id_token));
        }
        if let Some(email) = &email {
            psd.insert("email".into(), json!(email));
        }
        if let Some(extra) = raw.get("providerSpecificData").filter(|v| v.is_object()) {
            for (k, v) in extra.as_object().expect("psd object") {
                psd.insert(k.clone(), v.clone());
            }
        }
    }
    let name = pick_str(raw, &["displayName", "name"]);
    let conn = connection("grok-cli", "oauth", data, name, email.clone());
    upsert(state, conn).map_err(|e| e.message)?;
    Ok(json!(email))
}

// ---------------------------------------------------------------- gitlab / iflow

pub async fn gitlab_pat(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let token = match req_str(&body, "token").or_else(|_| req_str(&body, "accessToken")) {
        Ok(t) => t.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    if token.is_empty() {
        return bad("Personal Access Token is required").into_response();
    }
    let base = opt_str(&body, "baseUrl")
        .map(|b| b.trim_end_matches('/').to_owned())
        .unwrap_or_else(|| "https://gitlab.com".into());

    // ponytail: verifikasi ringan hanya saat baseUrl diberikan. Network gagal →
    // tetap simpan dengan `verified:false`; token tidak pernah masuk log/error.
    let mut email = opt_str(&body, "email");
    let mut name = opt_str(&body, "name");
    let mut username = opt_str(&body, "username");
    let verified = if body.get("baseUrl").is_some() {
        verify_gitlab(&base, &token, &mut email, &mut name, &mut username).await
    } else {
        false
    };

    let mut data = json!({ "accessToken": token, "testStatus": "active" });
    {
        let psd = psd_mut(&mut data);
        psd.insert("username".into(), json!(username));
        psd.insert("email".into(), json!(email.clone()));
        psd.insert("name".into(), json!(name.clone()));
        psd.insert("baseUrl".into(), json!(base));
        psd.insert("authKind".into(), json!("personal_access_token"));
    }
    match store(&state, connection("gitlab", "oauth", data, name, email)) {
        Ok(mut out) => {
            out["verified"] = json!(verified);
            ok(json!({ "success": true, "verified": verified, "connection": out }))
        }
        Err(e) => e.into_response(),
    }
}

async fn verify_gitlab(
    base: &str,
    token: &str,
    email: &mut Option<String>,
    name: &mut Option<String>,
    username: &mut Option<String>,
) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return false;
    };
    let Ok(res) = client
        .get(format!("{base}/api/v4/user"))
        .header("Private-Token", token)
        .header("Accept", "application/json")
        .send()
        .await
    else {
        return false;
    };
    if !res.status().is_success() {
        return false;
    }
    let Ok(user) = res.json::<Value>().await else {
        return false;
    };
    if email.is_none() {
        *email = pick_str(&user, &["email", "public_email"]);
    }
    if name.is_none() {
        *name = pick_str(&user, &["name", "username"]);
    }
    if username.is_none() {
        *username = pick_str(&user, &["username"]);
    }
    true
}

pub async fn iflow_cookie(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let cookie = match req_str(&body, "cookie") {
        Ok(c) => c.trim().to_owned(),
        Err(e) => return e.into_response(),
    };
    if !cookie.contains("BXAuth=") {
        return bad("Cookie must contain BXAuth field").into_response();
    }
    let Some(bx_auth) = cookie
        .split(';')
        .find_map(|part| part.trim().strip_prefix("BXAuth="))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        return bad("Cookie must contain BXAuth field").into_response();
    };
    let normalized = format!("BXAuth={bx_auth};");
    let name = opt_str(&body, "name").unwrap_or_else(|| "iFlow".into());
    let expire_time = opt_str(&body, "expireTime");

    let mut data = json!({ "cookie": normalized, "testStatus": "active" });
    {
        let psd = psd_mut(&mut data);
        psd.insert("cookie".into(), json!(normalized));
        psd.insert("authMethod".into(), json!("cookie"));
        psd.insert("expireTime".into(), json!(expire_time));
    }
    // ponytail: source melakukan GET+POST refresh ke platform.iflow.cn; offline
    // cookie dikirim user yang dipakai apa adanya (tanpa API-key refresh).
    match store(
        &state,
        connection("iflow", "cookie", data, Some(name.clone()), Some(name)),
    ) {
        Ok(mut out) => {
            out["expireTime"] = json!(opt_str(&body, "expireTime"));
            ok(json!({ "success": true, "connection": out }))
        }
        Err(e) => e.into_response(),
    }
}

// ---------------------------------------------------------------- xiaomi-mimo

fn xiaomi_auth_candidates() -> Vec<PathBuf> {
    let home = home_dir();
    let mut out = vec![home.join(".local/share/mimocode/auth.json")];
    if let Ok(appdata) = std::env::var("APPDATA") {
        out.push(PathBuf::from(appdata).join("Xiaomi MiMo/auth.json"));
    }
    out.push(home.join("Library/Application Support/mimocode/auth.json"));
    out
}

/// Bangun koneksi Xiaomi dari input bentuk `{apiKey, uid, baseUrl, region,
/// mimoPassToken, mimoUserId, mimoCUserId}`. Dipakai manual + auto-import.
fn build_xiaomi(input: &Value) -> Connection {
    let key = pick_str(input, &["apiKey", "api_key", "key"]);
    let uid = pick_str(input, &["uid"]);
    let pass_token = pick_str(input, &["mimoPassToken", "mimo_pass_token"]);
    let mimo_user_id = pick_str(input, &["mimoUserId", "mimo_user_id"]);
    let mimo_c_user_id = pick_str(input, &["mimoCUserId", "mimo_c_user_id"]);
    let region = pick_str(input, &["region"]).unwrap_or_else(|| "cn".into());
    let base_url = pick_str(input, &["baseUrl", "base_url"])
        .unwrap_or_else(|| "https://api.xiaomimimo.com/v1".into())
        .trim_end_matches('/')
        .to_owned();
    let session_only = key.is_none();

    let mut data = json!({ "testStatus": "active" });
    if let Some(key) = &key {
        data["accessToken"] = json!(key);
        data["apiKey"] = json!(key);
    }
    {
        let psd = psd_mut(&mut data);
        psd.insert("uid".into(), json!(uid));
        psd.insert("baseUrl".into(), json!(base_url));
        psd.insert(
            "authMethod".into(),
            json!(if session_only { "session" } else { "api_key" }),
        );
        psd.insert(
            "provider".into(),
            json!(if session_only {
                "Session Login"
            } else {
                "API Key"
            }),
        );
        psd.insert("region".into(), json!(region));
        psd.insert("modelCount".into(), json!(0));
        psd.insert("mimoPassToken".into(), json!(pass_token));
        psd.insert("mimoUserId".into(), json!(mimo_user_id));
        psd.insert("mimoCUserId".into(), json!(mimo_c_user_id));
    }
    let email = uid.as_ref().map(|u| format!("{u}@xiaomi"));
    let display = uid
        .as_ref()
        .map(|u| {
            format!(
                "Xiaomi {u}{}",
                if session_only { " (Session)" } else { "" }
            )
        })
        .unwrap_or_else(|| "Xiaomi MiMo".into());
    connection(
        "xiaomi-mimo",
        if session_only { "oauth" } else { "api_key" },
        data,
        Some(display),
        email,
    )
}

pub async fn xiaomi_api_key(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Response {
    let key = pick_str(&body, &["apiKey", "api_key"]);
    let pass_token = pick_str(&body, &["mimoPassToken", "mimo_pass_token"]);
    if key.is_none() && pass_token.is_none() {
        return bad("API key is required").into_response();
    }
    if let Some(key) = &key {
        if !key.starts_with("sk-") {
            return bad("Invalid key format — expected sk- prefix").into_response();
        }
    }
    // ponytail: validasi GET /models dilewati (offline); `validated:false`, `modelCount:0`.
    match store(&state, build_xiaomi(&body)) {
        Ok(mut out) => {
            out["validated"] = json!(false);
            out["modelCount"] = json!(0);
            ok(json!({ "success": true, "validated": false, "modelCount": 0, "connection": out }))
        }
        Err(e) => e.into_response(),
    }
}

pub async fn xiaomi_auto_import(State(state): State<Arc<Components>>) -> Response {
    let candidates = xiaomi_auth_candidates();
    let Some(path) = candidates.iter().find(|p| p.is_file()) else {
        let checked = candidates
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        return ok(json!({
            "ok": false,
            "found": false,
            "error": format!("Xiaomi MiMo Desktop auth file not found. Checked:\n{checked}"),
        }));
    };
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) => {
            return ok(json!({
                "ok": false,
                "found": false,
                "error": format!("Failed to read auth.json: {e}"),
            }))
        }
    };
    let auth: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => {
            return ok(json!({
                "ok": false,
                "found": false,
                "error": "auth.json is not valid JSON. Please sign in to Xiaomi MiMo Desktop again.",
            }))
        }
    };
    let Some(xiaomi) = auth.get("xiaomi").filter(|v| v.is_object()) else {
        return ok(json!({
            "ok": false,
            "found": false,
            "error": "No Xiaomi credentials found in auth.json.",
        }));
    };
    let Some(key) = pick_str(xiaomi, &["key"]) else {
        return ok(json!({
            "ok": false,
            "found": false,
            "error": "No Xiaomi credentials found in auth.json.",
        }));
    };
    if !key.starts_with("sk-") {
        return ok(json!({
            "ok": false,
            "found": false,
            "error": "Xiaomi key does not appear to be a valid API key (expected sk- prefix).",
        }));
    }
    let metadata = xiaomi.get("metadata");
    let input = json!({
        "apiKey": key,
        "uid": metadata.and_then(|m| m.get("uid")).and_then(Value::as_str),
        "baseUrl": metadata.and_then(|m| m.get("base_url")).and_then(Value::as_str),
    });
    let uid = pick_str(&input, &["uid"]);
    let base_url = pick_str(&input, &["baseUrl"])
        .unwrap_or_else(|| "https://api.xiaomimimo.com/v1".into());
    match store(&state, build_xiaomi(&input)) {
        Ok(out) => ok(json!({
            "ok": true,
            "found": true,
            "connection": out,
            "uid": uid,
            "baseUrl": base_url,
        })),
        Err(e) => e.into_response(),
    }
}
