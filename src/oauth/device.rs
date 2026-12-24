//! Device-code OAuth flow untuk grok-cli dan kiro (port dari 9router).
//! State device code hanya hidup di memory; token tidak pernah ditulis ke log.

use crate::oauth::common::{self, bad, opt_str, psd_mut, safe, upsert};
use crate::{ApiError, Components};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    response::Response,
    routing::{get, post},
    Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

type DeviceStates = OnceLock<Mutex<HashMap<String, Value>>>;

static GROK_STATE: DeviceStates = OnceLock::new();
static KIRO_STATE: DeviceStates = OnceLock::new();

const GROK_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const GROK_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access conversations:read conversations:write";
const GROK_UA: &str = "grok-cli/9router";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const KIRO_CLIENT_NAME: &str = "kiro-oauth-client";
const KIRO_START_URL: &str = "https://view.awsapps.com/start";
const KIRO_ISSUER: &str = "https://identitycenter.amazonaws.com/ssoins-722374e8c3c8e6c6";

/// Di-merge lead di `/api/oauth`.
pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route(
            "/grok-cli/device-code",
            get(grok_device_code).post(grok_device_code),
        )
        .route("/grok-cli/poll", post(grok_poll))
        .route(
            "/kiro/device-code",
            get(kiro_device_code).post(kiro_device_code),
        )
        .route("/kiro/poll", post(kiro_poll))
}

fn base_url(env: &str, default: String) -> String {
    std::env::var(env)
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// ponytail: tanpa chrono; format sama seperti common::now_iso, tapi untuk waktu depan.
fn iso_after(delta: u64) -> String {
    let secs = now_secs().saturating_add(delta);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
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

fn put_state(
    slot: &'static DeviceStates,
    code: String,
    state: Value,
) -> Result<(), ApiError> {
    slot.get_or_init(Default::default)
        .lock()
        .map_err(|_| bad("oauth state lock poisoned"))?
        .insert(code, state);
    Ok(())
}

fn pending(slot: &'static DeviceStates, code: &str) -> Result<Value, ApiError> {
    let mut map = slot
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| bad("oauth state lock poisoned"))?;
    let Some(state) = map.get(code).cloned() else {
        return Err(bad("no pending device code"));
    };
    let expires_at = state
        .get("expiresAt")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    if expires_at <= now_secs() {
        map.remove(code);
        return Err(bad("device code expired"));
    }
    Ok(state)
}

fn forget(slot: &'static DeviceStates, code: &str) {
    if let Ok(mut map) = slot.get_or_init(Default::default).lock() {
        map.remove(code);
    }
}

fn state_interval(state: &Value) -> u64 {
    state.get("interval").and_then(Value::as_u64).unwrap_or(5)
}

fn first_str(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| opt_str(value, key))
}

fn first_req(value: &Value, keys: &[&str]) -> Result<String, ApiError> {
    first_str(value, keys).ok_or_else(|| bad(format!("{} is required", keys[0])))
}

fn num(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_u64)
            .or_else(|| value.get(*key).and_then(Value::as_f64).map(|n| n as u64))
    })
}

fn error_code(data: &Value) -> String {
    first_str(data, &["error", "error_code", "errorCode"])
        .unwrap_or_else(|| "invalid_response".into())
}

fn is_pending_error(data: &Value) -> bool {
    matches!(
        error_code(data).as_str(),
        "authorization_pending" | "slow_down"
    )
}

fn jwt_claims(tokens: &Value) -> Option<Value> {
    for key in ["id_token", "idToken", "access_token", "accessToken"] {
        if let Some(token) = opt_str(tokens, key) {
            if let Some(claims) = common::decode_jwt_claims(&token) {
                if claims.is_object() {
                    return Some(claims);
                }
            }
        }
    }
    None
}

fn identity(tokens: &Value) -> (Option<String>, Option<String>) {
    let Some(claims) = jwt_claims(tokens) else {
        return (None, None);
    };
    let email = first_str(&claims, &["email", "preferred_username", "preferredUsername"]);
    let user_id = first_str(&claims, &["sub", "userId", "user_id"]);
    (email, user_id)
}

async fn json_body(req: Request) -> Value {
    let Ok(bytes) = to_bytes(req.into_body(), 64 * 1024).await else {
        return json!({});
    };
    if bytes.is_empty() {
        return json!({});
    }
    serde_json::from_slice(&bytes).unwrap_or(json!({}))
}

fn query(req: &Request) -> HashMap<String, String> {
    let uri = req.uri().to_string();
    let Ok(url) = reqwest::Url::parse(&format!("http://oauth.local{uri}")) else {
        return HashMap::new();
    };
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

async fn parsed(res: reqwest::Response) -> Result<(reqwest::StatusCode, Value), ApiError> {
    let status = res.status();
    // Body sengaja tidak dimasukkan ke error: bisa berisi token/kode.
    let bytes = res
        .bytes()
        .await
        .map_err(|e| ApiError::internal(format!("upstream read failed: {e}")))?;
    let data = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "error": "invalid_response" }));
    Ok((status, data))
}

async fn post_form(
    url: String,
    params: Vec<(&str, String)>,
) -> Result<(reqwest::StatusCode, Value), ApiError> {
    let res = reqwest::Client::new()
        .post(url)
        .header("User-Agent", GROK_UA)
        .header("Accept", "application/json")
        .form(&params)
        .send()
        .await
        .map_err(|e| ApiError::internal(format!("upstream request failed: {e}")))?;
    parsed(res).await
}

async fn post_json(
    url: String,
    body: Value,
) -> Result<(reqwest::StatusCode, Value), ApiError> {
    let res = reqwest::Client::new()
        .post(url)
        .header("Accept", "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| ApiError::internal(format!("upstream request failed: {e}")))?;
    parsed(res).await
}

async fn grok_device_code(State(_state): State<Arc<Components>>, req: Request) -> Result<Response, ApiError> {
    let _ = json_body(req).await;
    let base = base_url("OAUTH_GROK_BASE_URL", "https://auth.x.ai".into());
    let params = vec![
        ("client_id", GROK_CLIENT_ID.to_owned()),
        ("scope", GROK_SCOPE.to_owned()),
        ("referrer", "grok-build".to_owned()),
    ];
    let (status, data) = post_form(format!("{base}/oauth2/device/code"), params).await?;
    if !status.is_success() {
        return Err(bad(format!(
            "grok device code request failed ({})",
            status.as_u16()
        )));
    }

    let device_code = first_req(&data, &["device_code", "deviceCode"])?;
    let user_code = first_req(&data, &["user_code", "userCode"])?;
    let verification_uri = first_req(&data, &["verification_uri", "verificationUri"])?;
    let interval = num(&data, &["interval"]).unwrap_or(5);
    let expires_in = num(&data, &["expires_in", "expiresIn"]).unwrap_or(600);

    let mut out = json!({
        "verificationUri": verification_uri,
        "userCode": user_code,
        "deviceCode": device_code,
        "interval": interval,
        "expiresIn": expires_in,
    });
    if let Some(complete) = first_str(
        &data,
        &["verification_uri_complete", "verificationUriComplete"],
    ) {
        out["verificationUriComplete"] = json!(complete);
    }

    put_state(
        &GROK_STATE,
        device_code.clone(),
        json!({
            "deviceCode": device_code,
            "interval": interval,
            "expiresAt": now_secs() + expires_in,
        }),
    )?;
    Ok(common::ok(out))
}

async fn grok_poll(State(state): State<Arc<Components>>, req: Request) -> Result<Response, ApiError> {
    let body = json_body(req).await;
    let code = first_str(&body, &["deviceCode", "device_code"]).unwrap_or_default();
    let dev_state = pending(&GROK_STATE, &code)?;
    let interval = state_interval(&dev_state);

    let params = vec![
        ("grant_type", DEVICE_GRANT.to_owned()),
        ("device_code", code.clone()),
        ("client_id", GROK_CLIENT_ID.to_owned()),
    ];
    let base = base_url("OAUTH_GROK_BASE_URL", "https://auth.x.ai".into());
    let (status, data) = post_form(format!("{base}/oauth2/token"), params).await?;
    if is_pending_error(&data) {
        return Ok(common::ok(json!({ "status": "pending", "interval": interval })));
    }
    if !status.is_success() {
        return Err(bad(format!("grok token error: {}", error_code(&data))));
    }

    let access_token = first_req(&data, &["access_token", "accessToken"])?;
    let (email, user_id) = identity(&data);
    let expires_in = num(&data, &["expires_in", "expiresIn"]);
    let mut conn_data = json!({
        "accessToken": access_token,
        "refreshToken": first_str(&data, &["refresh_token", "refreshToken"]),
        "expiresIn": expires_in,
        "expiresAt": expires_in.map(iso_after),
        "scope": first_str(&data, &["scope"]),
        "email": email,
    });
    let psd = psd_mut(&mut conn_data);
    psd.insert("authMethod".into(), json!("device_code"));
    psd.insert(
        "idToken".into(),
        json!(first_str(&data, &["id_token", "idToken"])),
    );
    psd.insert("email".into(), json!(email));
    psd.insert("userId".into(), json!(user_id));

    let conn = common::connection(
        "grok-cli",
        "oauth",
        conn_data,
        Some("Grok CLI".into()),
        email.clone(),
    );
    // Simpan dulu: kalau gagal, state device code tetap ada untuk retry.
    upsert(&state, conn.clone())?;
    forget(&GROK_STATE, &code);
    Ok(common::ok(json!({
        "status": "success",
        "connection": safe(&conn),
    })))
}

pub(crate) fn valid_region(region: &str) -> bool {
    let bytes = region.as_bytes();
    let mut i = 0;
    while bytes.get(i).is_some_and(u8::is_ascii_lowercase) {
        i += 1;
    }
    if i != 2 || bytes.get(i) != Some(&b'-') {
        return false;
    }
    i += 1;
    let word_start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_lowercase) {
        i += 1;
    }
    if i == word_start || bytes.get(i) != Some(&b'-') {
        return false;
    }
    i += 1;
    let digit_start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    i == bytes.len() && (i - digit_start == 1 || i - digit_start == 2)
}

async fn kiro_device_code(State(_state): State<Arc<Components>>, req: Request) -> Result<Response, ApiError> {
    let query = query(&req);
    let body = json_body(req).await;
    let field = |key: &str| {
        query
            .get(key)
            .cloned()
            .or_else(|| opt_str(&body, key))
            .filter(|s| !s.is_empty())
    };

    let region = field("region").unwrap_or_else(|| "us-east-1".into());
    if !valid_region(&region) {
        return Err(bad("Invalid region"));
    }
    let start_url = field("startUrl")
        .or_else(|| field("start_url"))
        .unwrap_or_else(|| KIRO_START_URL.into());
    let auth_method = field("authMethod")
        .or_else(|| field("auth_method"))
        .unwrap_or_else(|| "builder-id".into());
    let base = base_url(
        "OAUTH_KIRO_BASE_URL",
        format!("https://oidc.{region}.amazonaws.com"),
    );

    let (status, registered) = post_json(
        format!("{base}/client/register"),
        json!({
            "clientName": KIRO_CLIENT_NAME,
            "clientType": "public",
            "scopes": [
                "codewhisperer:completions",
                "codewhisperer:analysis",
                "codewhisperer:conversations",
            ],
            "grantTypes": [DEVICE_GRANT, "refresh_token"],
            "issuerUrl": KIRO_ISSUER,
        }),
    )
    .await?;
    if !status.is_success() {
        return Err(bad(format!(
            "kiro client registration failed ({})",
            status.as_u16()
        )));
    }
    let client_id = first_req(&registered, &["clientId", "client_id"])?;
    let client_secret = first_req(&registered, &["clientSecret", "client_secret"])?;

    let (status, data) = post_json(
        format!("{base}/device_authorization"),
        json!({
            "clientId": client_id,
            "clientSecret": client_secret,
            "startUrl": start_url,
        }),
    )
    .await?;
    if !status.is_success() {
        return Err(bad(format!(
            "kiro device authorization failed ({})",
            status.as_u16()
        )));
    }

    let device_code = first_req(&data, &["deviceCode", "device_code"])?;
    let user_code = first_req(&data, &["userCode", "user_code"])?;
    let verification_uri = first_req(&data, &["verificationUri", "verification_uri"])?;
    let interval = num(&data, &["interval"]).unwrap_or(5);
    let expires_in = num(&data, &["expiresIn", "expires_in"]).unwrap_or(600);

    let mut out = json!({
        "verificationUri": verification_uri,
        "userCode": user_code,
        "deviceCode": device_code,
        "interval": interval,
        "expiresIn": expires_in,
    });
    if let Some(complete) = first_str(&data, &["verificationUriComplete", "verification_uri_complete"]) {
        out["verificationUriComplete"] = json!(complete);
    }

    put_state(
        &KIRO_STATE,
        device_code.clone(),
        json!({
            "deviceCode": device_code,
            "interval": interval,
            "expiresAt": now_secs() + expires_in,
            "clientId": client_id,
            "clientSecret": client_secret,
            "region": region,
            "authMethod": auth_method,
            "startUrl": start_url,
        }),
    )?;
    Ok(common::ok(out))
}

async fn kiro_poll(State(state): State<Arc<Components>>, req: Request) -> Result<Response, ApiError> {
    let body = json_body(req).await;
    let code = first_str(&body, &["deviceCode", "device_code"]).unwrap_or_default();
    let dev_state = pending(&KIRO_STATE, &code)?;
    let interval = state_interval(&dev_state);
    let client_id = first_req(&dev_state, &["clientId"])?;
    let client_secret = first_req(&dev_state, &["clientSecret"])?;

    let base = base_url(
        "OAUTH_KIRO_BASE_URL",
        format!(
            "https://oidc.{}.amazonaws.com",
            first_str(&dev_state, &["region"]).unwrap_or_else(|| "us-east-1".into())
        ),
    );
    let (status, data) = post_json(
        format!("{base}/token"),
        json!({
            "clientId": client_id,
            "clientSecret": client_secret,
            "deviceCode": code,
            "grantType": DEVICE_GRANT,
        }),
    )
    .await?;
    if is_pending_error(&data) {
        return Ok(common::ok(json!({ "status": "pending", "interval": interval })));
    }
    if !status.is_success() && first_str(&data, &["accessToken", "access_token"]).is_none() {
        return Err(bad(format!("kiro token error: {}", error_code(&data))));
    }

    let access_token = first_req(&data, &["accessToken", "access_token"])?;
    let (email, _) = identity(&data);
    let expires_in = num(&data, &["expiresIn", "expires_in"]);
    let profile_arn = first_str(&data, &["profileArn", "profile_arn"]);
    let mut conn_data = json!({
        "accessToken": access_token,
        "refreshToken": first_str(&data, &["refreshToken", "refresh_token"]),
        "expiresIn": expires_in,
        "expiresAt": expires_in.map(iso_after),
        "email": email,
    });
    let psd = psd_mut(&mut conn_data);
    psd.insert("profileArn".into(), json!(profile_arn));
    psd.insert("clientId".into(), json!(client_id));
    psd.insert("clientSecret".into(), json!(client_secret));
    psd.insert(
        "region".into(),
        json!(first_str(&dev_state, &["region"]).unwrap_or_else(|| "us-east-1".into())),
    );
    psd.insert(
        "authMethod".into(),
        json!(first_str(&dev_state, &["authMethod"]).unwrap_or_else(|| "builder-id".into())),
    );
    psd.insert("startUrl".into(), json!(first_str(&dev_state, &["startUrl"])));

    let conn = common::connection(
        "kiro",
        "oauth",
        conn_data,
        Some("Kiro".into()),
        email.clone(),
    );
    upsert(&state, conn.clone())?;
    forget(&KIRO_STATE, &code);
    Ok(common::ok(json!({
        "status": "success",
        "connection": safe(&conn),
    })))
}
