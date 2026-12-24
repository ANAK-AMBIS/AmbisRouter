//! Parity endpoint usage 9router. Sumber data: tabel `usageHistory` dan `requestDetails`.

use crate::usage::iso;
use crate::{ApiError, ApiResult, Components};
use axum::extract::{Query, State};
use axum::Json;
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const DAY_MS: i64 = 86_400_000;

type Params = Query<HashMap<String, String>>;

/// Awal periode sebagai waktu ISO; `None` = semua.
fn period_start(period: &str) -> Option<String> {
    let now = Utc::now().timestamp_millis();
    let start = match period {
        "all" => return None,
        "today" => now.div_euclid(DAY_MS) * DAY_MS,
        "24h" => now - DAY_MS,
        "30d" => now - 30 * DAY_MS,
        "60d" => now - 60 * DAY_MS,
        // ponytail: nilai period tak dikenal jatuh ke 7d, bukan error.
        _ => now - 7 * DAY_MS,
    };
    Some(iso(start))
}

/// GET /api/usage/stats.
pub async fn stats(State(state): State<Arc<Components>>, Query(query): Params) -> ApiResult {
    let since = query.get("period").and_then(|period| period_start(period));
    let snap = state.loader.snapshot();
    let key = match query.get("keyId") {
        None => None,
        Some(id) => {
            let found = snap.api_keys.iter().find(|k| k.id == *id);
            Some(found.ok_or_else(|| ApiError::not_found(format!("key '{id}' tidak ada")))?.key.as_str())
        }
    };
    let mut out = state.db.usage_stats(since.as_deref(), key)?;
    out["recentRequests"] = json!(state.db.recent_usage_of(key, 10)?);
    out["pending"] = json!(0);
    out["activeRequests"] = json!(0);
    Ok(Json(out))
}

/// GET /api/usage/keys — pemakaian per API key, default 7d; `keyId` memilih satu.
pub async fn keys(State(state): State<Arc<Components>>, Query(query): Params) -> ApiResult {
    let period = query.get("period").map_or("7d", String::as_str);
    let id = query.get("keyId").map(String::as_str);
    let keys = state.db.usage_by_key(period_start(period).as_deref(), id)?;
    if let Some(id) = id.filter(|_| keys.is_empty()) {
        return Err(ApiError::not_found(format!("key '{id}' tidak ada")));
    }
    Ok(Json(json!({ "period": period, "keys": keys })))
}

/// GET /api/usage/history — sama seperti stats.
pub async fn history(state: State<Arc<Components>>, query: Params) -> ApiResult {
    stats(state, query).await
}

/// GET /api/usage/chart — group per hari, default 7d.
pub async fn chart(State(state): State<Arc<Components>>, Query(query): Params) -> ApiResult {
    let since = period_start(query.get("period").map_or("7d", String::as_str));
    Ok(Json(json!(state.db.usage_by_day(since.as_deref())?)))
}

/// GET /api/usage/logs dan /api/usage/request-logs: 200 terakhir, yang terbaru di bawah.
pub async fn logs(State(state): State<Arc<Components>>) -> ApiResult {
    let lines: Vec<String> = state
        .db
        .recent_usage(200)?
        .iter()
        .rev()
        .map(|row| {
            let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
            format!(
                "{} | {} | {} | {} | {} | {} | {}",
                text("timestamp"),
                text("model"),
                text("provider").to_uppercase(),
                text("connectionId"),
                row["promptTokens"],
                row["completionTokens"],
                row["status"],
            )
        })
        .collect();
    Ok(Json(json!(lines)))
}

/// GET /api/usage/request-logs — alias logs.
pub async fn request_logs(state: State<Arc<Components>>) -> ApiResult {
    logs(state).await
}

/// GET /api/usage/providers.
pub async fn providers(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    let mut found: BTreeMap<String, String> = snap
        .nodes
        .iter()
        .filter(|node| !node.id.is_empty())
        .map(|node| (node.id.clone(), node.name.clone().unwrap_or_else(|| node.id.clone())))
        .collect();
    for id in state.db.used_providers()? {
        found.entry(id.clone()).or_insert(id);
    }
    let out: Vec<Value> = found.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
    Ok(Json(json!({ "providers": out })))
}

/// GET /api/usage/request-details. Isi percakapan tidak pernah dikirim.
pub async fn request_details(
    State(state): State<Arc<Components>>,
    Query(query): Params,
) -> ApiResult {
    let number = |keys: [&str; 2], default: i64| {
        keys.iter()
            .find_map(|key| query.get(*key)?.parse().ok())
            .unwrap_or(default)
    };
    let filter = json!({
        "provider": query.get("provider"),
        "model": query.get("model"),
        "connectionId": query.get("connectionId"),
        "status": query.get("status"),
        "page": number(["page", "page"], 1).max(1),
        "pageSize": number(["pageSize", "page_size"], 20).clamp(1, 200),
    });
    let mut out = state.db.request_details(&filter)?;
    for detail in out["details"].as_array_mut().into_iter().flatten() {
        *detail = crate::secrets::mask_secrets(detail);
        if let Some(map) = detail.as_object_mut() {
            for field in ["request", "providerRequest", "providerResponse", "response"] {
                if map.contains_key(field) {
                    map.insert(field.into(), json!({ "redacted": true }));
                }
            }
        }
    }
    Ok(Json(out))
}
