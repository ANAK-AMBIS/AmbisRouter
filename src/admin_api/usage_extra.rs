//! Parity endpoint usage 9router. Sumber data: `Snapshot.usage_history` /
//! `request_details` hasil import SQLite.

use crate::{usage::read_events, Components, Snapshot};
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY_MS: i64 = 86_400_000;

fn json_response(value: Value) -> Response {
    Json(value).into_response()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(month <= 2), month, day)
}

fn format_day(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

// ponytail: timezone diabaikan; 9router menyimpan timestamp UTC/ISO.
fn parse_iso(input: &str) -> Option<i64> {
    let b = input.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year: i64 = input.get(0..4)?.parse().ok()?;
    let month: i64 = input.get(5..7)?.parse().ok()?;
    let day: i64 = input.get(8..10)?.parse().ok()?;
    let mut hour = 0;
    let mut minute = 0;
    let mut second = 0;
    if b.len() >= 19 && (b[10] == b'T' || b[10] == b' ') {
        hour = input.get(11..13)?.parse().ok()?;
        minute = input.get(14..16)?.parse().ok()?;
        second = input.get(17..19)?.parse().ok()?;
    }
    Some(
        days_from_civil(year, month, day) * DAY_MS
            + hour * 3_600_000
            + minute * 60_000
            + second * 1000,
    )
}

fn normalize_ts(n: f64) -> Option<i64> {
    if !n.is_finite() {
        return None;
    }
    let n = n as i64;
    if n > 1_000_000_000_000 {
        Some(n)
    } else if n > 1_000_000_000 {
        Some(n * 1000)
    } else {
        None
    }
}

fn ts_ms(value: &Value) -> Option<i64> {
    if let Some(raw) = value
        .get("timestamp")
        .or_else(|| value.get("ts"))
        .or_else(|| value.get("tsMs"))
        .or_else(|| value.get("ts_ms"))
    {
        return ts_ms(raw);
    }
    if let Some(n) = value.as_f64().and_then(normalize_ts) {
        return Some(n);
    }
    let s = value.as_str()?;
    if let Ok(n) = s.trim().parse::<f64>() {
        return normalize_ts(n);
    }
    parse_iso(s)
}

fn day_key(value: &Value) -> String {
    if let Some(s) = value.as_str() {
        let b = s.as_bytes();
        if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
            return s[..10].to_owned();
        }
    }
    ts_ms(value)
        .map(|ms| format_day(ms.div_euclid(DAY_MS)))
        .unwrap_or_else(|| "unknown".into())
}

fn str_val<'a>(value: &'a Value, keys: &[&str], default: &'a str) -> &'a str {
    for key in keys {
        if let Some(s) = value.get(*key).and_then(Value::as_str) {
            return s;
        }
    }
    default
}

fn num_val(value: &Value, keys: &[&str]) -> f64 {
    for key in keys {
        let Some(v) = value.get(*key) else { continue };
        if let Some(n) = v.as_f64() {
            return n;
        }
        if let Some(s) = v.as_str() {
            if let Ok(n) = s.trim().parse::<f64>() {
                return n;
            }
        }
    }
    0.0
}

fn count_val(value: &Value, keys: &[&str]) -> u64 {
    num_val(value, keys).max(0.0) as u64
}

fn period_start(period: Option<&str>) -> Option<i64> {
    let now = now_ms();
    match period.unwrap_or("all") {
        "all" => None,
        "today" => Some(now.div_euclid(DAY_MS) * DAY_MS),
        "24h" => Some(now - DAY_MS),
        "30d" => Some(now - 30 * DAY_MS),
        "60d" => Some(now - 60 * DAY_MS),
        // ponytail: nilai period tak dikenal jatuh ke 7d, bukan error.
        _ => Some(now - 7 * DAY_MS),
    }
}

fn row_in_period(row: &Value, start: Option<i64>) -> bool {
    match (ts_ms(row), start) {
        (Some(ts), Some(start)) => ts >= start,
        // Baris tanpa timestamp tak dibuang supaya data import tidak hilang.
        _ => true,
    }
}

fn filtered<'a>(snap: &'a Snapshot, period: Option<&str>) -> Vec<&'a Value> {
    let start = period_start(period);
    snap.usage_history
        .iter()
        .filter(|row| row_in_period(row, start))
        .collect()
}

fn bump(map: &mut Map<String, Value>, key: &str, tokens: u64, cost: f64) {
    let entry = map
        .entry(key.to_owned())
        .or_insert_with(|| json!({ "requests": 0, "tokens": 0, "cost": 0.0 }));
    entry["requests"] = json!(entry["requests"].as_u64().unwrap_or(0) + 1);
    entry["tokens"] = json!(entry["tokens"].as_u64().unwrap_or(0) + tokens);
    entry["cost"] = json!(entry["cost"].as_f64().unwrap_or(0.0) + cost);
}

fn stats_value(snap: &Snapshot, period: Option<&str>, runtime: &[Value]) -> Value {
    let mut rows = filtered(snap, period);
    let start = period_start(period);
    rows.extend(runtime.iter().filter(|row| row_in_period(row, start)));
    let mut total_requests = 0u64;
    let mut total_prompt = 0u64;
    let mut total_completion = 0u64;
    let mut total_cached = 0u64;
    let mut total_cost = 0.0f64;
    let mut by_provider = Map::new();
    let mut by_model = Map::new();
    let mut by_account = Map::new();
    let mut by_api_key = Map::new();
    let mut by_endpoint = Map::new();
    let mut errors = Map::new();
    let ten_min_ago = now_ms() - 600_000;

    for row in &rows {
        let prompt = count_val(row, &["promptTokens", "prompt_tokens"]);
        let completion = count_val(row, &["completionTokens", "completion_tokens"]);
        let cached = count_val(row, &["cachedTokens", "cached_tokens"]);
        let cost = num_val(row, &["cost"]);
        let tokens = prompt + completion;
        total_requests += 1;
        total_prompt += prompt;
        total_completion += completion;
        total_cached += cached;
        total_cost += cost;

        let provider = str_val(row, &["provider"], "unknown");
        let model = str_val(row, &["model"], "unknown");
        let account = str_val(
            row,
            &["account", "connectionId", "connection_id"],
            "unknown",
        );
        let api_key = str_val(row, &["apiKey", "api_key"], "unknown");
        let endpoint = str_val(row, &["endpoint"], "unknown");

        bump(&mut by_provider, provider, tokens, cost);
        bump(&mut by_model, model, tokens, cost);
        bump(&mut by_account, account, tokens, cost);
        let api_key = match api_key {
            "unknown" => api_key.to_owned(),
            key => crate::secrets::mask(key),
        };
        bump(&mut by_api_key, &api_key, tokens, cost);
        bump(&mut by_endpoint, endpoint, tokens, cost);

        let status = count_val(row, &["status"]);
        if status >= 400 {
            let entry = errors
                .entry(provider.to_owned())
                .or_insert_with(|| json!(0));
            *entry = json!(entry.as_u64().unwrap_or(0) + 1);
        }
    }

    let last10 = rows
        .iter()
        .filter(|row| ts_ms(row).is_some_and(|ts| ts >= ten_min_ago))
        .count();
    let recent: Vec<Value> = rows
        .iter()
        .rev()
        .take(10)
        .map(|v| (*v).clone())
        .collect();

    json!({
        "totalRequests": total_requests,
        "totalPromptTokens": total_prompt,
        "totalCompletionTokens": total_completion,
        "totalCachedTokens": total_cached,
        "totalCost": total_cost,
        "byProvider": by_provider,
        "byModel": by_model,
        "byAccount": by_account,
        "byApiKey": by_api_key,
        "byEndpoint": by_endpoint,
        "last10Minutes": last10,
        "pending": 0,
        "activeRequests": 0,
        "recentRequests": recent,
        "errorProvider": errors,
    })
}

/// GET /api/usage/stats.
pub async fn stats(
    State(state): State<Arc<Components>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let snap = state.loader.snapshot();
    let runtime: Vec<Value> = read_events(&state.usage_path)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|event| serde_json::to_value(event).ok())
        .collect();
    json_response(stats_value(
        &snap,
        query.get("period").map(String::as_str),
        &runtime,
    ))
}

/// GET /api/usage/history — sama seperti stats.
pub async fn history(
    State(state): State<Arc<Components>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    stats(State(state), Query(query)).await
}

/// GET /api/usage/chart — group per hari, default 7d.
pub async fn chart(
    State(state): State<Arc<Components>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let snap = state.loader.snapshot();
    let period = query.get("period").map(String::as_str).unwrap_or("7d");
    let mut days: BTreeMap<String, (u64, f64, u64)> = BTreeMap::new();
    for row in filtered(&snap, Some(period)) {
        let tokens = count_val(&row, &["promptTokens", "prompt_tokens"])
            + count_val(&row, &["completionTokens", "completion_tokens"]);
        let cost = num_val(&row, &["cost"]);
        let entry = days.entry(day_key(&row)).or_insert((0, 0.0, 0));
        entry.0 += tokens;
        entry.1 += cost;
        entry.2 += 1;
    }
    let out: Vec<Value> = days
        .into_iter()
        .map(|(label, (tokens, cost, requests))| {
            json!({ "label": label, "tokens": tokens, "cost": cost, "requests": requests })
        })
        .collect();
    json_response(json!(out))
}

/// GET /api/usage/logs dan /api/usage/request-logs.
pub async fn logs(State(state): State<Arc<Components>>) -> Response {
    let snap = state.loader.snapshot();
    let lines: Vec<String> = snap
        .usage_history
        .iter()
        .rev()
        .take(200)
        .map(|row| {
            let ts = match row.get("timestamp") {
                Some(v) => match v.as_str() {
                    Some(s) => s.to_owned(),
                    None => v.to_string(),
                },
                None => String::new(),
            };
            format!(
                "{} | {} | {} | {} | {} | {} | {}",
                ts,
                str_val(row, &["model"], ""),
                str_val(row, &["provider"], "").to_uppercase(),
                str_val(
                    row,
                    &["account", "connectionId", "connection_id"],
                    ""
                ),
                count_val(row, &["promptTokens", "prompt_tokens"]),
                count_val(row, &["completionTokens", "completion_tokens"]),
                count_val(row, &["status"]),
            )
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    json_response(json!(lines))
}

/// GET /api/usage/request-logs — alias logs.
pub async fn request_logs(State(state): State<Arc<Components>>) -> Response {
    logs(State(state)).await
}

/// GET /api/usage/providers.
pub async fn providers(State(state): State<Arc<Components>>) -> Response {
    let snap = state.loader.snapshot();
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for node in &snap.nodes {
        let id = node.id.as_str();
        if id.is_empty() {
            continue;
        }
        let name = node.name.as_deref().unwrap_or(id);
        found.insert(id.to_owned(), name.to_owned());
    }
    for row in &snap.usage_history {
        let id = str_val(row, &["provider"], "");
        if id.is_empty() {
            continue;
        }
        found.entry(id.to_owned()).or_insert_with(|| id.to_owned());
    }
    let out: Vec<Value> = found
        .into_iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect();
    json_response(json!({ "providers": out }))
}

/// GET /api/usage/request-details.
pub async fn request_details(
    State(state): State<Arc<Components>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let snap = state.loader.snapshot();
    let page = query
        .get("page")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let page_size = query
        .get("pageSize")
        .or_else(|| query.get("page_size"))
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 200);

    let matches = |row: &Value| {
        ["provider", "model", "connectionId", "status"]
            .iter()
            .all(|field| {
                query.get(*field).map_or(true, |wanted| {
                    str_val(row, &[*field], "") == wanted
                        || count_val(row, &[*field]).to_string() == *wanted
                })
            })
    };
    let total = snap.request_details.iter().filter(|r| matches(r)).count();
    let total_pages = if total == 0 {
        0
    } else {
        (total - 1) / page_size + 1
    };
    let start = (page - 1).saturating_mul(page_size);
    let details: Vec<Value> = snap
        .request_details
        .iter()
        .filter(|r| matches(r))
        .skip(start)
        .take(page_size)
        .map(|row| {
            let mut detail = crate::secrets::mask_secrets(row);
            if let Some(obj) = detail.as_object_mut() {
                for field in ["request", "providerRequest", "providerResponse", "response"] {
                    if obj.contains_key(field) {
                        obj.insert(field.into(), json!({ "redacted": true }));
                    }
                }
            }
            detail
        })
        .collect();

    json_response(json!({
        "details": details,
        "pagination": {
            "page": page,
            "pageSize": page_size,
            "totalItems": total,
            "totalPages": total_pages,
            "hasNext": page < total_pages,
            "hasPrev": page > 1 && total_pages > 0,
        }
    }))
}
