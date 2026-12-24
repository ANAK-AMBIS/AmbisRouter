//! Parity endpoint settings 9router yang belum ada di `settings.rs`.

use crate::{ApiError, Components, Settings, Snapshot};
use axum::extract::State;
use axum::http::{header::CACHE_CONTROL, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn json_response(value: Value, no_store: bool) -> Response {
    let mut res = Json(value).into_response();
    if no_store {
        res.headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

fn extra(settings: &Settings) -> Map<String, Value> {
    settings.extra.as_object().cloned().unwrap_or_default()
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        _ => false,
    }
}

fn first<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| map.get(*key))
}

fn bool_from(map: &Map<String, Value>, keys: &[&str], default: bool) -> bool {
    match first(map, keys) {
        Some(v) => truthy(Some(v)),
        None => default,
    }
}

fn string_from(map: &Map<String, Value>, keys: &[&str]) -> String {
    first(map, keys)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub fn settings_view(snap: &Snapshot) -> Value {
    let map = extra(&snap.settings);
    // Hash password tidak ikut keluar sama sekali; rahasia lain (mis. oidcClientSecret) tersamar.
    let mut view = crate::secrets::mask_secrets(&snap.settings.to_value());
    let out = view
        .as_object_mut()
        .expect("Settings::to_value always returns an object");
    out.remove("password");
    out.remove("passwordHash");
    out.insert("enableRequestLogs".into(), json!(true));
    out.insert("enableTranslator".into(), json!(false));
    out.insert("hasPassword".into(), json!(crate::dashboard_auth::has_password(snap)));
    out.insert(
        "oidcConfigured".into(),
        json!(bool_from(
            &map,
            &[
                "oidcConfigured",
                "oidcEnabled",
                "oidc",
                "oidcIssuer",
                "oidcClientId"
            ],
            false
        )),
    );
    view
}

/// GET /api/settings — bentuk 9router + `Cache-Control: no-store`.
pub async fn settings_get(State(state): State<Arc<Components>>) -> Response {
    let snap = state.loader.snapshot();
    json_response(settings_view(&snap), true)
}

/// PATCH /api/settings — patch arbitrary; field sensitif dibuang. `newPassword` disimpan sebagai
/// hash dan butuh `currentPassword` yang benar.
pub async fn settings_patch(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let Some(mut patch) = body.as_object().cloned() else {
        return Err(ApiError::bad("patch must be an object"));
    };
    patch.remove("password");
    patch.remove("mitmSudoEncrypted");
    let new_password = patch
        .remove("newPassword")
        .or_else(|| patch.remove("new_password"));
    let current_password = patch
        .remove("currentPassword")
        .or_else(|| patch.remove("current_password"));

    let mut snap = (*state.loader.snapshot()).clone();
    if let Some(password) = new_password.as_ref().and_then(Value::as_str).filter(|p| !p.is_empty()) {
        let current = current_password.as_ref().and_then(Value::as_str).unwrap_or_default();
        if crate::dashboard_auth::has_password(&snap)
            && !crate::dashboard_auth::password_is(current, &snap)
        {
            return Err(ApiError {
                status: axum::http::StatusCode::UNAUTHORIZED,
                message: "Invalid password".into(),
            });
        }
        let hash = crate::dashboard_auth::hash_password(password)?;
        crate::setup::set_extra(&mut snap.settings, "password", json!(hash));
    }
    patch.remove("passwordHash");
    let patch = crate::secrets::unmask(&Value::Object(patch), &snap.settings.to_value());
    snap.settings.apply(&patch);
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(json_response(settings_view(&snap), true))
}

/// GET /api/settings/require-login.
pub async fn require_login(State(state): State<Arc<Components>>) -> Response {
    let snap = state.loader.snapshot();
    let map = extra(&snap.settings);
    json_response(
        json!({
            "requireLogin": bool_from(&map, &["requireLogin", "require_login"], true),
            "tunnelDashboardAccess": bool_from(
                &map,
                &["tunnelDashboardAccess", "tunnel_dashboard_access"],
                false
            ),
            "tunnelUrl": string_from(&map, &["tunnelUrl", "tunnel_url"]),
            "tailscaleUrl": string_from(&map, &["tailscaleUrl", "tailscale_url"]),
        }),
        false,
    )
}

fn body_key<'a>(body: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let map = body.as_object()?;
    keys.iter().find_map(|key| map.get(*key))
}

fn db_value(body: &Value, keys: &[&str]) -> Value {
    body_key(body, keys).cloned().unwrap_or(Value::Null)
}

/// Bagian yang tidak ada di file cadangan berarti kosong.
fn parse<T: DeserializeOwned + Default>(value: Value, label: &str) -> Result<T, ApiError> {
    if value.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(value).map_err(|e| ApiError::bad(format!("invalid {label}: {e}")))
}

/// Export seluruh snapshot dalam bentuk 9router. Ini cadangan, jadi kredensial provider sengaja
/// utuh; hanya hash password dashboard yang tidak ikut.
pub async fn database_export(State(state): State<Arc<Components>>) -> Response {
    let snap = state.loader.snapshot();
    let mut settings = snap.settings.to_value();
    if let Some(map) = settings.as_object_mut() {
        map.remove("password");
        map.remove("passwordHash");
    }
    json_response(
        json!({
            "settings": settings,
            "providerConnections": snap.connections,
            "providerNodes": snap.nodes,
            "proxyPools": snap.proxy_pools,
            "apiKeys": snap.api_keys,
            "combos": snap.combos,
            "modelAliases": snap.aliases,
            "customModels": snap.custom_models,
            "disabledModels": snap.disabled_models,
            "mitmAlias": snap.mitm_alias,
            "pricing": snap.pricing,
        }),
        true,
    )
}

/// Snapshot dari body export 9router. Nama field baru dan lama diterima supaya
/// round-trip stabil.
fn snapshot_from_database(body: &Value) -> Result<Snapshot, ApiError> {
    let mut settings = Settings::default();
    settings.apply(body_key(body, &["settings"]).unwrap_or(&Value::Null));

    let pricing = body_key(body, &["pricing"]).cloned().unwrap_or(Value::Null);

    Ok(Snapshot {
        settings,
        connections: parse(
            db_value(body, &["providerConnections", "connections"]),
            "connections",
        )?,
        nodes: parse(db_value(body, &["providerNodes", "nodes"]), "nodes")?,
        api_keys: parse(db_value(body, &["apiKeys", "api_keys"]), "apiKeys")?,
        combos: parse(db_value(body, &["combos"]), "combos")?,
        aliases: parse::<HashMap<String, String>>(
            db_value(body, &["modelAliases", "aliases"]),
            "modelAliases",
        )?,
        pricing,
        custom_models: parse(
            db_value(body, &["customModels", "custom_models"]),
            "customModels",
        )?,
        disabled_models: parse(
            db_value(body, &["disabledModels", "disabled_models"]),
            "disabledModels",
        )?,
        mitm_alias: parse(db_value(body, &["mitmAlias", "mitm_alias"]), "mitmAlias")?,
        proxy_pools: parse(db_value(body, &["proxyPools", "proxy_pools"]), "proxyPools")?,
    })
}

/// POST /api/settings/database — menimpa seluruh config; isi lamanya dicadangkan dulu.
pub async fn database_import(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    let mut snap = snapshot_from_database(&body)?;
    crate::setup::keep_access(&mut snap.settings, &state.loader.snapshot().settings);
    crate::database::make_unique(&mut snap);
    let backup = state.db.backup("restore")?;
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(json_response(json!({ "success": true, "backup": backup }), false))
}
