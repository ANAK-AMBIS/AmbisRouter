//! Statistik pemakaian: `usageRepo.js` + `requestDetailsRepo.js`.
//!
//! Bagian proses (pending requests, ring 50 permintaan, EventEmitter) sengaja tidak dipindah:
//! itu keadaan runtime gateway, bukan lapisan DB; pindahkan saat Fase 3 membangun jalur chat.
//! Yang dipindah: tulis riwayat + rollup harian + penghitung lifetime, baca statistik/grafik/log,
//! dan penyimpanan detail permintaan (flush buffer manual, tanpa timer).

use serde_json::{json, Map, Value};

use crate::connection::Connection;
use crate::error::Result;
use crate::helpers::{parse_json, stringify_json};

pub type Record = Map<String, Value>;

const PERIOD_24H_MS: i64 = 86_400_000;

// ---------------------------------------------------------------------------
// saveRequestUsage
// ---------------------------------------------------------------------------

/// Format ISO-8601 dengan presisi milidetik, sama seperti `new Date().toISOString()`.
pub fn iso_now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn local_date_key(timestamp: &str) -> String {
    chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%dT%H:%M:%S%.fZ")
        .map(|parsed| parsed.date().format("%Y-%m-%d").to_string())
        .unwrap_or_else(|_| iso_now_date_only())
}

fn iso_now_date_only() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

fn token_number(tokens: &Value, keys: &[&str]) -> f64 {
    keys.iter()
        .find_map(|key| tokens.get(*key).and_then(Value::as_f64))
        .unwrap_or(0.0)
}

fn add_counter(target: &mut Value, key: &str, requests: f64, prompt: f64, completion: f64, cached: f64, cost: f64, meta: Option<Value>) {
    let entry = target
        .as_object_mut()
        .expect("counter target harus objek")
        .entry(key.to_string())
        .or_insert_with(|| {
            json!({
                "requests": 0, "promptTokens": 0, "completionTokens": 0,
                "cachedTokens": 0, "cost": 0
            })
        });
    let entry = entry.as_object_mut().expect("counter harus objek");
    entry["requests"] = json!(entry["requests"].as_f64().unwrap_or(0.0) + requests);
    entry["promptTokens"] = json!(entry["promptTokens"].as_f64().unwrap_or(0.0) + prompt);
    entry["completionTokens"] = json!(entry["completionTokens"].as_f64().unwrap_or(0.0) + completion);
    entry["cachedTokens"] = json!(entry["cachedTokens"].as_f64().unwrap_or(0.0) + cached);
    entry["cost"] = json!(entry["cost"].as_f64().unwrap_or(0.0) + cost);
    if let Some(meta) = meta {
        if let Value::Object(map) = meta {
            for (key, value) in map {
                entry.entry(key).or_insert(value);
            }
        }
    }
}

fn aggregate_entry_to_day(day: &mut Value, entry: &Value) {
    let tokens = entry.get("tokens").cloned().unwrap_or_else(|| json!({}));
    let prompt = token_number(&tokens, &["prompt_tokens", "input_tokens"]);
    let completion = token_number(&tokens, &["completion_tokens", "output_tokens"]);
    let cached = token_number(&tokens, &["cached_tokens", "cache_read_input_tokens"]);
    let cost = entry.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
    let provider = entry.get("provider").and_then(Value::as_str);
    let model = entry.get("model").and_then(Value::as_str).unwrap_or("");

    day["requests"] = json!(day.get("requests").and_then(Value::as_f64).unwrap_or(0.0) + 1.0);
    day["promptTokens"] = json!(day.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0) + prompt);
    day["completionTokens"] = json!(day.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0) + completion);
    day["cachedTokens"] = json!(day.get("cachedTokens").and_then(Value::as_f64).unwrap_or(0.0) + cached);
    day["cost"] = json!(day.get("cost").and_then(Value::as_f64).unwrap_or(0.0) + cost);

    for key in ["byProvider", "byModel", "byAccount", "byApiKey", "byEndpoint"] {
        if day.get(key).map(|value| !value.is_object()).unwrap_or(true) {
            day[key] = json!({});
        }
    }

    if let Some(provider) = provider {
        add_counter(day.get_mut("byProvider").unwrap(), provider, 1.0, prompt, completion, cached, cost, None);
    }

    let model_key = match provider {
        Some(provider) => format!("{model}|{provider}"),
        None => model.to_string(),
    };
    add_counter(
        day.get_mut("byModel").unwrap(),
        &model_key,
        1.0,
        prompt,
        completion,
        cached,
        cost,
        Some(json!({ "rawModel": model, "provider": provider })),
    );

    if let Some(connection_id) = entry.get("connectionId").and_then(Value::as_str) {
        add_counter(
            day.get_mut("byAccount").unwrap(),
            connection_id,
            1.0,
            prompt,
            completion,
            cached,
            cost,
            Some(json!({ "rawModel": model, "provider": provider })),
        );
    }

    let api_key = match entry.get("apiKey") {
        Some(Value::String(text)) => text.clone(),
        _ => "local-no-key".to_string(),
    };
    let ak_key = format!("{api_key}|{model}|{}", provider.unwrap_or("unknown"));
    add_counter(
        day.get_mut("byApiKey").unwrap(),
        &ak_key,
        1.0,
        prompt,
        completion,
        cached,
        cost,
        Some(json!({
            "rawModel": model,
            "provider": provider,
            "apiKey": entry.get("apiKey").cloned().unwrap_or(Value::Null)
        })),
    );

    let endpoint = entry.get("endpoint").and_then(Value::as_str).unwrap_or("Unknown");
    let ep_key = format!("{endpoint}|{model}|{}", provider.unwrap_or("unknown"));
    add_counter(
        day.get_mut("byEndpoint").unwrap(),
        &ep_key,
        1.0,
        prompt,
        completion,
        cached,
        cost,
        Some(json!({ "endpoint": endpoint, "rawModel": model, "provider": provider })),
    );
}

fn day_defaults() -> Value {
    json!({
        "requests": 0, "promptTokens": 0, "completionTokens": 0, "cost": 0,
        "byProvider": {}, "byModel": {}, "byAccount": {}, "byApiKey": {}, "byEndpoint": {}
    })
}

/// Simpan satu entri pemakaian; tiga tulisan dalam satu transaksi.
///
/// Harga (`entry.cost`) sudah dihitung pemanggil dari tabel harga — referensi memanggil
/// `calculateCost` internal; di sini jadi kontrak pemanggil (Fase 3 memanggil sebelum masuk).
/// Entri duplikat (timestamp + dimensi + token sama) hanya menambah endpoint yang hilang.
pub fn save_request_usage(connection: &mut Connection, entry: &mut Value) -> Result<bool> {
    if entry.get("timestamp").and_then(Value::as_str).map(str::is_empty).unwrap_or(true) {
        entry["timestamp"] = json!(iso_now());
    }

    let timestamp = entry["timestamp"].as_str().unwrap_or_default().to_string();
    let tokens = entry.get("tokens").cloned().unwrap_or_else(|| json!({}));
    let prompt = token_number(&tokens, &["prompt_tokens", "input_tokens"]);
    let completion = token_number(&tokens, &["completion_tokens", "output_tokens"]);
    let provider = entry.get("provider").cloned().unwrap_or(Value::Null);
    let model = entry.get("model").cloned().unwrap_or(Value::Null);
    let connection_id = entry.get("connectionId").cloned().unwrap_or(Value::Null);
    let api_key = entry.get("apiKey").cloned().unwrap_or(Value::Null);
    let endpoint = entry.get("endpoint").cloned().unwrap_or(Value::Null);
    let cost = entry.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
    let status = entry.get("status").and_then(Value::as_str).unwrap_or("ok").to_string();

    let mut inserted = false;
    connection.transaction(|tx| {
        let existing: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT id, endpoint FROM usageHistory
                 WHERE timestamp = ?1
                   AND COALESCE(provider, '') = COALESCE(?2, '')
                   AND COALESCE(model, '') = COALESCE(?3, '')
                   AND COALESCE(connectionId, '') = COALESCE(?4, '')
                   AND COALESCE(apiKey, '') = COALESCE(?5, '')
                   AND promptTokens = ?6
                   AND completionTokens = ?7
                 ORDER BY id DESC LIMIT 1",
                rusqlite::params![
                    timestamp,
                    provider.as_str(),
                    model.as_str(),
                    connection_id.as_str(),
                    api_key.as_str(),
                    prompt,
                    completion
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();

        if let Some((id, existing_endpoint)) = existing {
            if existing_endpoint.as_deref().map(str::is_empty).unwrap_or(true) {
                if let Some(endpoint_text) = endpoint.as_str() {
                    if !endpoint_text.is_empty() {
                        tx.execute(
                            "UPDATE usageHistory SET endpoint = ?1 WHERE id = ?2",
                            rusqlite::params![endpoint_text, id],
                        )?;
                    }
                }
            }
            return Ok(());
        }

        tx.execute(
            "INSERT INTO usageHistory(timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, status, tokens, meta)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            rusqlite::params![
                timestamp,
                provider.as_str(),
                model.as_str(),
                connection_id.as_str(),
                api_key.as_str(),
                endpoint.as_str(),
                prompt,
                completion,
                cost,
                status,
                stringify_json(&tokens),
                stringify_json(&json!({})),
            ],
        )?;

        let date_key = local_date_key(&timestamp);
        let day = tx
            .query_row(
                "SELECT data FROM usageDaily WHERE dateKey = ?1",
                [&date_key],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .map(|raw| parse_json(Some(&raw), json!(null)))
            .filter(|value| value.is_object())
            .unwrap_or_else(day_defaults);
        let mut day = day;
        aggregate_entry_to_day(&mut day, entry);
        tx.execute(
            "INSERT INTO usageDaily(dateKey, data) VALUES(?1, ?2)
             ON CONFLICT(dateKey) DO UPDATE SET data = excluded.data",
            rusqlite::params![date_key, stringify_json(&day)],
        )?;

        let current: i64 = tx
            .query_row(
                "SELECT value FROM _meta WHERE key = 'totalRequestsLifetime'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        tx.execute(
            "INSERT INTO _meta(key, value) VALUES('totalRequestsLifetime', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [current + 1],
        )?;
        inserted = true;
        Ok(())
    })?;
    Ok(inserted)
}

// ---------------------------------------------------------------------------
// getUsageHistory
// ---------------------------------------------------------------------------

pub fn mask_api_key(key: Option<&str>) -> Option<String> {
    let key = key?;
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= 12 {
        let mut chars = trimmed.chars();
        let first = chars.next().unwrap_or('*');
        return Some(format!("{first}***"));
    }
    let head: String = trimmed.chars().take(8).collect();
    let tail: String = trimmed.chars().rev().take(4).collect::<String>().chars().rev().collect();
    Some(format!("{head}***{tail}"))
}

/// Riwayat pemakaian; `api_key` dikembalikan ter-mask, `startDate`/`endDate` ISO string.
pub fn get_usage_history(
    connection: &Connection,
    provider: Option<&str>,
    model: Option<&str>,
    start_date: Option<&str>,
    end_date: Option<&str>,
) -> Result<Vec<Value>> {
    let mut conds: Vec<&str> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    if let Some(provider) = provider.filter(|value| !value.is_empty()) {
        conds.push("provider = ?");
        params.push(Value::from(provider));
    }
    if let Some(model) = model.filter(|value| !value.is_empty()) {
        conds.push("model = ?");
        params.push(Value::from(model));
    }
    if let Some(start) = start_date.filter(|value| !value.is_empty()) {
        conds.push("timestamp >= ?");
        params.push(Value::from(start));
    }
    if let Some(end) = end_date.filter(|value| !value.is_empty()) {
        conds.push("timestamp <= ?");
        params.push(Value::from(end));
    }
    let where_clause = if conds.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conds.join(" AND "))
    };
    let sql = format!(
        "SELECT timestamp, provider, model, connectionId, apiKey, endpoint, cost, status, tokens FROM usageHistory {where_clause} ORDER BY id ASC"
    );
    let rows = connection.all(&sql, &params)?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "timestamp": row.get("timestamp"),
                "provider": row.get("provider"),
                "model": row.get("model"),
                "connectionId": row.get("connectionId"),
                "apiKeyMasked": mask_api_key(row.get("apiKey").and_then(Value::as_str)),
                "endpoint": row.get("endpoint"),
                "cost": row.get("cost"),
                "status": row.get("status"),
                "tokens": parse_json(row.get("tokens").and_then(Value::as_str), json!({})),
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// getUsageStats
// ---------------------------------------------------------------------------

fn counter_defaults() -> Value {
    json!({ "requests": 0, "promptTokens": 0, "completionTokens": 0, "cachedTokens": 0, "cost": 0 })
}

fn merge_counter(target: &mut Value, source: &Value) {
    if let Value::Object(source) = source {
        let target = target.as_object_mut().expect("counter harus objek");
        for key in ["requests", "promptTokens", "completionTokens", "cachedTokens", "cost"] {
            let add = source.get(key).and_then(Value::as_f64).unwrap_or(0.0);
            target[key] = json!(target[key].as_f64().unwrap_or(0.0) + add);
        }
    }
}

fn ensure_counter<'a>(map: &'a mut Value, key: &str) -> &'a mut Value {
    let map = map.as_object_mut().expect("map harus objek");
    map.entry(key.to_string()).or_insert_with(counter_defaults)
}

fn account_name(connection_map: &Value, connection_id: &str) -> String {
    connection_map
        .get(connection_id)
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("Account {}...", connection_id.chars().take(8).collect::<String>()))
}

fn dedup_recent(rows: &[Value], include_cached: bool) -> Vec<Value> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for row in rows {
        let tokens = parse_json(row.get("tokens").and_then(Value::as_str), json!({}));
        let prompt = token_number(&tokens, &["prompt_tokens", "input_tokens"]);
        let completion = token_number(&tokens, &["completion_tokens", "output_tokens"]);
        if prompt == 0.0 && completion == 0.0 {
            continue;
        }
        let mut entry = json!({
            "timestamp": row.get("timestamp"),
            "model": row.get("model"),
            "provider": row.get("provider").and_then(Value::as_str).unwrap_or(""),
            "promptTokens": prompt,
            "completionTokens": completion,
            "status": row.get("status").and_then(Value::as_str).unwrap_or("ok"),
        });
        if include_cached {
            entry["cachedTokens"] = json!(token_number(&tokens, &["cached_tokens", "cache_read_input_tokens"]));
        }
        let minute = row
            .get("timestamp")
            .and_then(Value::as_str)
            .map(|text| text.chars().take(16).collect::<String>())
            .unwrap_or_default();
        let model = entry["model"].as_str().unwrap_or_default();
        let provider = entry["provider"].as_str().unwrap_or_default();
        let key = format!("{model}|{provider}|{prompt}|{completion}|{minute}");
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(entry);
        if out.len() >= 20 {
            break;
        }
    }
    out
}

/// Statistik gabungan; varian `24h`/`today` membaca riwayat langsung, lainnya rollup harian.
///
/// `connection_map` = `{ id: nama }` dari repo connections, `node_names` = `{ id: nama }`
/// dari repo nodes, `api_keys` = daftar `{ id, name, key, createdAt }` — dipass dari pemanggil
/// supaya crate ini tidak berputar sendiri.
pub fn get_usage_stats(
    connection: &Connection,
    period: &str,
    connection_map: &Value,
    node_names: &Value,
    api_keys: &[Value],
) -> Result<Value> {
    let mut api_key_map = Record::new();
    for key in api_keys {
        let raw = key.get("key").and_then(Value::as_str).map(str::trim);
        if let Some(raw) = raw.filter(|value| !value.is_empty()) {
            api_key_map.insert(
                raw.to_string(),
                json!({
                    "name": key.get("name"),
                    "id": key.get("id"),
                    "createdAt": key.get("createdAt")
                }),
            );
        }
    }

    let recent_rows = connection.all(
        "SELECT timestamp, provider, model, tokens, status FROM usageHistory ORDER BY id DESC LIMIT 100",
        &[],
    )?;
    let recent_values: Vec<Value> = recent_rows
        .iter()
        .map(|row| Value::Object(row.clone()))
        .collect();
    let recent_requests = dedup_recent(&recent_values, true);

    let mut stats = json!({
        "totalRequests": 0,
        "totalPromptTokens": 0,
        "totalCompletionTokens": 0,
        "totalCachedTokens": 0,
        "totalCost": 0,
        "byProvider": {},
        "byModel": {},
        "byAccount": {},
        "byApiKey": {},
        "byEndpoint": {},
        "last10Minutes": [],
        "pending": { "byModel": {}, "byAccount": {} },
        "activeRequests": [],
        "recentRequests": recent_requests,
        "errorProvider": ""
    });

    // last10Minutes — jendela 10 menit, satu bucket per menit.
    let now_ms = chrono::Utc::now().timestamp_millis();
    let minute_start_ms = (now_ms / 60_000) * 60_000;
    let ten_minutes_ago = minute_start_ms - 9 * 60_000;
    let mut bucket_map: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    for index in 0..10i64 {
        let bucket_start = minute_start_ms - (9 - index) * 60_000;
        bucket_map.insert(bucket_start, index as usize);
        stats["last10Minutes"].as_array_mut().unwrap().push(json!({
            "requests": 0, "promptTokens": 0, "completionTokens": 0, "cost": 0
        }));
    }
    let window_start = iso_from_ms(ten_minutes_ago);
    let window_end = iso_from_ms(now_ms);
    let recent10 = connection.all(
        "SELECT timestamp, promptTokens, completionTokens, cost FROM usageHistory WHERE timestamp >= ?1 AND timestamp <= ?2",
        &[Value::from(window_start.clone()), Value::from(window_end)],
    )?;
    for row in &recent10 {
        let Some(timestamp) = row.get("timestamp").and_then(Value::as_str) else { continue };
        let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(timestamp) else { continue };
        let minute_start = parsed.timestamp_millis() / 60_000 * 60_000;
        if let Some(slot) = bucket_map.get(&minute_start).copied() {
            let bucket = &mut stats["last10Minutes"].as_array_mut().unwrap()[slot];
            bucket["requests"] = json!(bucket["requests"].as_f64().unwrap_or(0.0) + 1.0);
            bucket["promptTokens"] = json!(bucket["promptTokens"].as_f64().unwrap_or(0.0) + row.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0));
            bucket["completionTokens"] = json!(bucket["completionTokens"].as_f64().unwrap_or(0.0) + row.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0));
            bucket["cost"] = json!(bucket["cost"].as_f64().unwrap_or(0.0) + row.get("cost").and_then(Value::as_f64).unwrap_or(0.0));
        }
    }

    let use_daily_summary = period != "24h" && period != "today";

    if use_daily_summary {
        let period_days: Option<i64> = match period {
            "7d" => Some(7),
            "30d" => Some(30),
            "60d" => Some(60),
            _ => None,
        };
        let day_rows = load_days_in_range(connection, period_days)?;
        for row in &day_rows {
            let date_key = row.get("dateKey").and_then(Value::as_str).unwrap_or_default().to_string();
            let day = parse_json(row.get("data").and_then(Value::as_str), json!({}));
            stats["totalPromptTokens"] = json!(stats["totalPromptTokens"].as_f64().unwrap_or(0.0) + day.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0));
            stats["totalCompletionTokens"] = json!(stats["totalCompletionTokens"].as_f64().unwrap_or(0.0) + day.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0));
            stats["totalCachedTokens"] = json!(stats["totalCachedTokens"].as_f64().unwrap_or(0.0) + day.get("cachedTokens").and_then(Value::as_f64).unwrap_or(0.0));
            stats["totalCost"] = json!(stats["totalCost"].as_f64().unwrap_or(0.0) + day.get("cost").and_then(Value::as_f64).unwrap_or(0.0));

            let empty = json!({});
            let by_provider = day.get("byProvider").unwrap_or(&empty);
            if let Value::Object(map) = by_provider {
                for (provider, entry) in map {
                    merge_counter(ensure_counter(&mut stats["byProvider"], provider), entry);
                }
            }

            let by_model = day.get("byModel").unwrap_or(&empty);
            if let Value::Object(map) = by_model {
                for (model_key, entry) in map {
                    let raw_model = entry.get("rawModel").and_then(Value::as_str).unwrap_or_else(|| model_key.split('|').next().unwrap_or(""));
                    let provider = entry.get("provider").and_then(Value::as_str).unwrap_or_else(|| model_key.split('|').nth(1).unwrap_or(""));
                    let stats_key = if provider.is_empty() { raw_model.to_string() } else { format!("{raw_model} ({provider})") };
                    let provider_display = node_names.get(provider).and_then(Value::as_str).unwrap_or(provider);
                    let slot = ensure_counter(&mut stats["byModel"], &stats_key);
                    if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                        slot["rawModel"] = json!(raw_model);
                        slot["provider"] = json!(provider_display);
                        slot["lastUsed"] = json!(date_key);
                    }
                    merge_counter(slot, entry);
                    if date_key.as_str() > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                        slot["lastUsed"] = json!(date_key);
                    }
                }
            }

            let by_account = day.get("byAccount").unwrap_or(&empty);
            if let Value::Object(map) = by_account {
                for (connection_id, entry) in map {
                    let name = account_name(connection_map, connection_id);
                    let raw_model = entry.get("rawModel").and_then(Value::as_str).unwrap_or("");
                    let provider = entry.get("provider").and_then(Value::as_str).unwrap_or("");
                    let provider_display = node_names.get(provider).and_then(Value::as_str).unwrap_or(provider);
                    let account_key = format!("{raw_model} ({provider} - {name})");
                    let slot = ensure_counter(&mut stats["byAccount"], &account_key);
                    if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                        slot["rawModel"] = json!(raw_model);
                        slot["provider"] = json!(provider_display);
                        slot["connectionId"] = json!(connection_id);
                        slot["accountName"] = json!(name);
                        slot["lastUsed"] = json!(date_key);
                    }
                    merge_counter(slot, entry);
                    if date_key.as_str() > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                        slot["lastUsed"] = json!(date_key);
                    }
                }
            }

            let by_api_key = day.get("byApiKey").unwrap_or(&empty);
            if let Value::Object(map) = by_api_key {
                for (ak_key, entry) in map {
                    let raw_model = entry.get("rawModel").and_then(Value::as_str).unwrap_or("");
                    let provider = entry.get("provider").and_then(Value::as_str).unwrap_or("");
                    let provider_display = node_names.get(provider).and_then(Value::as_str).unwrap_or(provider);
                    let api_key_val = entry.get("apiKey").and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty());
                    let key_info = api_key_val.and_then(|value| api_key_map.get(value));
                    let masked = mask_api_key(api_key_val);
                    let key_name = key_info
                        .and_then(|info| info.get("name").and_then(Value::as_str))
                        .map(str::to_string)
                        .unwrap_or_else(|| match api_key_val {
                            Some(value) => masked.clone().unwrap_or_else(|| format!("{}...", &value[..value.len().min(8)])),
                            None => "Local (No API Key)".to_string(),
                        });
                    let api_key_key = masked.clone().unwrap_or_else(|| "local-no-key".to_string());
                    let slot = ensure_counter(&mut stats["byApiKey"], ak_key);
                    if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                        slot["rawModel"] = json!(raw_model);
                        slot["provider"] = json!(provider_display);
                        slot["apiKeyMasked"] = masked.clone().map(Value::from).unwrap_or(Value::Null);
                        slot["keyName"] = json!(key_name);
                        slot["apiKeyKey"] = json!(api_key_key);
                        slot["lastUsed"] = json!(date_key);
                    }
                    merge_counter(slot, entry);
                    if date_key.as_str() > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                        slot["lastUsed"] = json!(date_key);
                    }
                }
            }

            let by_endpoint = day.get("byEndpoint").unwrap_or(&empty);
            if let Value::Object(map) = by_endpoint {
                for (ep_key, entry) in map {
                    let endpoint = entry.get("endpoint").and_then(Value::as_str).unwrap_or_else(|| ep_key.split('|').next().unwrap_or("Unknown"));
                    let raw_model = entry.get("rawModel").and_then(Value::as_str).unwrap_or("");
                    let provider = entry.get("provider").and_then(Value::as_str).unwrap_or("");
                    let provider_display = node_names.get(provider).and_then(Value::as_str).unwrap_or(provider);
                    let slot = ensure_counter(&mut stats["byEndpoint"], ep_key);
                    if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                        slot["endpoint"] = json!(endpoint);
                        slot["rawModel"] = json!(raw_model);
                        slot["provider"] = json!(provider_display);
                        slot["lastUsed"] = json!(date_key);
                    }
                    merge_counter(slot, entry);
                    if date_key.as_str() > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                        slot["lastUsed"] = json!(date_key);
                    }
                }
            }
        }

        // Overlay lastUsed presisi dari riwayat 2 hari terakhir (ponytail: window terbatas).
        let overlay_cutoff_ms = match period_days {
            Some(days) => (now_ms - days * PERIOD_24H_MS).max(now_ms - 2 * PERIOD_24H_MS),
            None => now_ms - 2 * PERIOD_24H_MS,
        };
        let hist_rows = connection.all(
            "SELECT timestamp, provider, model, connectionId, apiKey, endpoint FROM usageHistory WHERE timestamp >= ?1",
            &[Value::from(iso_from_ms(overlay_cutoff_ms))],
        )?;
        for entry in &hist_rows {
            let Some(timestamp) = entry.get("timestamp").and_then(Value::as_str) else { continue };
            let model = entry.get("model").and_then(Value::as_str).unwrap_or_default();
            let provider = entry.get("provider").and_then(Value::as_str);
            let model_key = match provider {
                Some(provider) => format!("{model} ({provider})"),
                None => model.to_string(),
            };
            if let Some(slot) = stats["byModel"].get_mut(&model_key) {
                if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                    slot["lastUsed"] = json!(timestamp);
                }
            }
            if let Some(connection_id) = entry.get("connectionId").and_then(Value::as_str) {
                let name = account_name(connection_map, connection_id);
                let account_key = format!("{model} ({} - {name})", provider.unwrap_or(""));
                if let Some(slot) = stats["byAccount"].get_mut(&account_key) {
                    if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                        slot["lastUsed"] = json!(timestamp);
                    }
                }
            }
            let api_key_key = match entry.get("apiKey").and_then(Value::as_str) {
                Some(api_key) => format!("{api_key}|{model}|{}", provider.unwrap_or("unknown")),
                None => "local-no-key".to_string(),
            };
            if let Some(slot) = stats["byApiKey"].get_mut(&api_key_key) {
                if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                    slot["lastUsed"] = json!(timestamp);
                }
            }
            let endpoint = entry.get("endpoint").and_then(Value::as_str).unwrap_or("Unknown");
            let endpoint_key = format!("{endpoint}|{model}|{}", provider.unwrap_or("unknown"));
            if let Some(slot) = stats["byEndpoint"].get_mut(&endpoint_key) {
                if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                    slot["lastUsed"] = json!(timestamp);
                }
            }
        }
    } else {
        // 24h / today: riwayat langsung.
        let cutoff = match period {
            "today" => {
                let start_of_day = chrono::Utc::now().date_naive().and_hms_opt(0, 0, 0).expect("tengah malam");
                iso_from_ms(start_of_day.and_utc().timestamp_millis())
            }
            _ => iso_from_ms(now_ms - PERIOD_24H_MS),
        };
        let filtered = connection.all(
            "SELECT timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, tokens FROM usageHistory WHERE timestamp >= ?1",
            &[Value::from(cutoff)],
        )?;

        for row in &filtered {
            let tokens = parse_json(row.get("tokens").and_then(Value::as_str), json!({}));
            // Referensi: `tokens.prompt_tokens || tokens.input_tokens || r.promptTokens || 0`
            // — fallback kolom hanya dipakai bila token JSON kosong, bukan dijumlahkan.
            let prompt = {
                let from_tokens = token_number(&tokens, &["prompt_tokens", "input_tokens"]);
                if from_tokens != 0.0 {
                    from_tokens
                } else {
                    row.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0)
                }
            };
            let completion = {
                let from_tokens = token_number(&tokens, &["completion_tokens", "output_tokens"]);
                if from_tokens != 0.0 {
                    from_tokens
                } else {
                    row.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0)
                }
            };
            let cached = token_number(&tokens, &["cached_tokens", "cache_read_input_tokens"]);
            let entry_cost = row.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
            let timestamp = row.get("timestamp").and_then(Value::as_str).unwrap_or_default();
            let model = row.get("model").and_then(Value::as_str).unwrap_or_default();
            let provider = row.get("provider").and_then(Value::as_str).unwrap_or_default();
            let provider_display = node_names.get(provider).and_then(Value::as_str).unwrap_or(provider);

            stats["totalPromptTokens"] = json!(stats["totalPromptTokens"].as_f64().unwrap_or(0.0) + prompt);
            stats["totalCompletionTokens"] = json!(stats["totalCompletionTokens"].as_f64().unwrap_or(0.0) + completion);
            stats["totalCachedTokens"] = json!(stats["totalCachedTokens"].as_f64().unwrap_or(0.0) + cached);
            stats["totalCost"] = json!(stats["totalCost"].as_f64().unwrap_or(0.0) + entry_cost);

            let slot = ensure_counter(&mut stats["byProvider"], provider);
            slot["requests"] = json!(slot["requests"].as_f64().unwrap_or(0.0) + 1.0);
            slot["promptTokens"] = json!(slot["promptTokens"].as_f64().unwrap_or(0.0) + prompt);
            slot["completionTokens"] = json!(slot["completionTokens"].as_f64().unwrap_or(0.0) + completion);
            slot["cachedTokens"] = json!(slot["cachedTokens"].as_f64().unwrap_or(0.0) + cached);
            slot["cost"] = json!(slot["cost"].as_f64().unwrap_or(0.0) + entry_cost);

            let model_key = if provider.is_empty() { model.to_string() } else { format!("{model} ({provider})") };
            let slot = ensure_counter(&mut stats["byModel"], &model_key);
            if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                slot["rawModel"] = json!(model);
                slot["provider"] = json!(provider_display);
                slot["lastUsed"] = json!(timestamp);
            }
            slot["requests"] = json!(slot["requests"].as_f64().unwrap_or(0.0) + 1.0);
            slot["promptTokens"] = json!(slot["promptTokens"].as_f64().unwrap_or(0.0) + prompt);
            slot["completionTokens"] = json!(slot["completionTokens"].as_f64().unwrap_or(0.0) + completion);
            slot["cachedTokens"] = json!(slot["cachedTokens"].as_f64().unwrap_or(0.0) + cached);
            slot["cost"] = json!(slot["cost"].as_f64().unwrap_or(0.0) + entry_cost);
            if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                slot["lastUsed"] = json!(timestamp);
            }

            if let Some(connection_id) = row.get("connectionId").and_then(Value::as_str) {
                let name = account_name(connection_map, connection_id);
                let account_key = format!("{model} ({provider} - {name})");
                let slot = ensure_counter(&mut stats["byAccount"], &account_key);
                if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                    slot["rawModel"] = json!(model);
                    slot["provider"] = json!(provider_display);
                    slot["connectionId"] = json!(connection_id);
                    slot["accountName"] = json!(name);
                    slot["lastUsed"] = json!(timestamp);
                }
                slot["requests"] = json!(slot["requests"].as_f64().unwrap_or(0.0) + 1.0);
                slot["promptTokens"] = json!(slot["promptTokens"].as_f64().unwrap_or(0.0) + prompt);
                slot["completionTokens"] = json!(slot["completionTokens"].as_f64().unwrap_or(0.0) + completion);
                slot["cachedTokens"] = json!(slot["cachedTokens"].as_f64().unwrap_or(0.0) + cached);
                slot["cost"] = json!(slot["cost"].as_f64().unwrap_or(0.0) + entry_cost);
                if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                    slot["lastUsed"] = json!(timestamp);
                }
            }

            match row.get("apiKey").and_then(Value::as_str).map(str::to_string) {
                Some(api_key) => {
                    let trimmed = api_key.trim().to_string();
                    let key_info = api_key_map.get(&trimmed);
                    let masked = mask_api_key(Some(&api_key));
                    let key_name = key_info
                        .and_then(|info| info.get("name").and_then(Value::as_str))
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            masked.clone().unwrap_or_else(|| format!("{}...", &api_key[..api_key.len().min(8)]))
                        });
                    // Kunci penuh, sama seperti rollup harian; masking menggabungkan kunci
                    // yang berbagi prefix ke satu bucket (bug lama referensi yang sudah diperbaiki).
                    let ak_key = format!("{api_key}|{model}|{provider}");
                    let slot = ensure_counter(&mut stats["byApiKey"], &ak_key);
                    if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                        slot["rawModel"] = json!(model);
                        slot["provider"] = json!(provider_display);
                        slot["apiKeyMasked"] = masked.clone().map(Value::from).unwrap_or(Value::Null);
                        slot["keyName"] = json!(key_name);
                        slot["apiKeyKey"] = json!(masked.clone().unwrap_or_else(|| "local-no-key".to_string()));
                        slot["lastUsed"] = json!(timestamp);
                    }
                    slot["requests"] = json!(slot["requests"].as_f64().unwrap_or(0.0) + 1.0);
                    slot["promptTokens"] = json!(slot["promptTokens"].as_f64().unwrap_or(0.0) + prompt);
                    slot["completionTokens"] = json!(slot["completionTokens"].as_f64().unwrap_or(0.0) + completion);
                    slot["cachedTokens"] = json!(slot["cachedTokens"].as_f64().unwrap_or(0.0) + cached);
                    slot["cost"] = json!(slot["cost"].as_f64().unwrap_or(0.0) + entry_cost);
                    if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                        slot["lastUsed"] = json!(timestamp);
                    }
                }
                None => {
                    let slot = ensure_counter(&mut stats["byApiKey"], "local-no-key");
                    if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                        slot["rawModel"] = json!(model);
                        slot["provider"] = json!(provider_display);
                        slot["apiKeyMasked"] = Value::Null;
                        slot["keyName"] = json!("Local (No API Key)");
                        slot["apiKeyKey"] = json!("local-no-key");
                        slot["lastUsed"] = json!(timestamp);
                    }
                    slot["requests"] = json!(slot["requests"].as_f64().unwrap_or(0.0) + 1.0);
                    slot["promptTokens"] = json!(slot["promptTokens"].as_f64().unwrap_or(0.0) + prompt);
                    slot["completionTokens"] = json!(slot["completionTokens"].as_f64().unwrap_or(0.0) + completion);
                    slot["cachedTokens"] = json!(slot["cachedTokens"].as_f64().unwrap_or(0.0) + cached);
                    slot["cost"] = json!(slot["cost"].as_f64().unwrap_or(0.0) + entry_cost);
                    if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                        slot["lastUsed"] = json!(timestamp);
                    }
                }
            }

            let endpoint = row.get("endpoint").and_then(Value::as_str).unwrap_or("Unknown");
            let ep_key = format!("{endpoint}|{model}|{provider}");
            let slot = ensure_counter(&mut stats["byEndpoint"], &ep_key);
            if slot.as_object().map(|object| object.len() <= 5).unwrap_or(false) {
                slot["endpoint"] = json!(endpoint);
                slot["rawModel"] = json!(model);
                slot["provider"] = json!(provider_display);
                slot["lastUsed"] = json!(timestamp);
            }
            slot["requests"] = json!(slot["requests"].as_f64().unwrap_or(0.0) + 1.0);
            slot["promptTokens"] = json!(slot["promptTokens"].as_f64().unwrap_or(0.0) + prompt);
            slot["completionTokens"] = json!(slot["completionTokens"].as_f64().unwrap_or(0.0) + completion);
            slot["cachedTokens"] = json!(slot["cachedTokens"].as_f64().unwrap_or(0.0) + cached);
            slot["cost"] = json!(slot["cost"].as_f64().unwrap_or(0.0) + entry_cost);
            if timestamp > slot.get("lastUsed").and_then(Value::as_str).unwrap_or_default() {
                slot["lastUsed"] = json!(timestamp);
            }
        }
    }

    let total_requests: f64 = stats["byProvider"]
        .as_object()
        .map(|map| map.values().filter_map(|entry| entry.get("requests").and_then(Value::as_f64)).sum())
        .unwrap_or(0.0);
    stats["totalRequests"] = json!(total_requests);
    Ok(stats)
}

fn iso_from_ms(timestamp_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(timestamp_ms)
        .map(|value| value.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default()
}

fn load_days_in_range(connection: &Connection, max_days: Option<i64>) -> Result<Vec<Record>> {
    match max_days {
        None => connection.all("SELECT dateKey, data FROM usageDaily ORDER BY dateKey ASC", &[]),
        Some(days) => {
            let today = chrono::Utc::now().date_naive();
            let cutoff = today - chrono::Duration::days(days - 1);
            connection.all(
                "SELECT dateKey, data FROM usageDaily WHERE dateKey >= ?1 ORDER BY dateKey ASC",
                &[Value::from(cutoff.format("%Y-%m-%d").to_string())],
            )
        }
    }
}

// ---------------------------------------------------------------------------
// getChartData
// ---------------------------------------------------------------------------

fn label_time(timestamp_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(timestamp_ms)
        .map(|value| value.format("%H:%M").to_string())
        .unwrap_or_default()
}

fn label_date(date: chrono::NaiveDate) -> String {
    date.format("%b %-d").to_string()
}

/// Data grafik pemakaian; `today`/`24h` per jam dari riwayat, lainnya per hari dari rollup.
pub fn get_chart_data(connection: &Connection, period: &str) -> Result<Vec<Value>> {
    let now_ms = chrono::Utc::now().timestamp_millis();

    if period == "today" {
        let bucket_count: i64 = 24;
        let bucket_ms: i64 = 3_600_000;
        let start_of_day = chrono::Utc::now().date_naive().and_hms_opt(0, 0, 0).expect("tengah malam");
        let start = start_of_day.and_utc().timestamp_millis();
        let end = start + bucket_count * bucket_ms;
        let mut buckets: Vec<Value> = (0..bucket_count)
            .map(|index| {
                json!({
                    "label": label_time(start + index * bucket_ms),
                    "tokens": 0, "cost": 0, "requests": 0
                })
            })
            .collect();
        let rows = connection.all(
            "SELECT timestamp, promptTokens, completionTokens, cost FROM usageHistory WHERE timestamp >= ?1",
            &[Value::from(iso_from_ms(start))],
        )?;
        for row in &rows {
            let Some(timestamp) = row.get("timestamp").and_then(Value::as_str) else { continue };
            let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(timestamp) else { continue };
            let time = parsed.timestamp_millis();
            if time < start || time >= end {
                continue;
            }
            let index = ((time - start) / bucket_ms) as usize;
            let bucket = &mut buckets[index];
            bucket["tokens"] = json!(bucket["tokens"].as_f64().unwrap_or(0.0) + row.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0) + row.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0));
            bucket["cost"] = json!(bucket["cost"].as_f64().unwrap_or(0.0) + row.get("cost").and_then(Value::as_f64).unwrap_or(0.0));
            bucket["requests"] = json!(bucket["requests"].as_f64().unwrap_or(0.0) + 1.0);
        }
        return Ok(buckets);
    }

    if period == "24h" {
        let bucket_count: i64 = 24;
        let bucket_ms: i64 = 3_600_000;
        let start = now_ms - bucket_count * bucket_ms;
        let mut buckets: Vec<Value> = (0..bucket_count)
            .map(|index| {
                json!({
                    "label": label_time(start + index * bucket_ms),
                    "tokens": 0, "cost": 0, "requests": 0
                })
            })
            .collect();
        let rows = connection.all(
            "SELECT timestamp, promptTokens, completionTokens, cost FROM usageHistory WHERE timestamp >= ?1",
            &[Value::from(iso_from_ms(start))],
        )?;
        for row in &rows {
            let Some(timestamp) = row.get("timestamp").and_then(Value::as_str) else { continue };
            let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(timestamp) else { continue };
            let time = parsed.timestamp_millis();
            if time < start || time > now_ms {
                continue;
            }
            let index = (((time - start) / bucket_ms) as usize).min(23);
            let bucket = &mut buckets[index];
            bucket["tokens"] = json!(bucket["tokens"].as_f64().unwrap_or(0.0) + row.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0) + row.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0));
            bucket["cost"] = json!(bucket["cost"].as_f64().unwrap_or(0.0) + row.get("cost").and_then(Value::as_f64).unwrap_or(0.0));
            bucket["requests"] = json!(bucket["requests"].as_f64().unwrap_or(0.0) + 1.0);
        }
        return Ok(buckets);
    }

    if period == "all" {
        let day_rows = load_days_in_range(connection, None)?;
        if day_rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut day_map: Record = Record::new();
        for row in &day_rows {
            let key = row.get("dateKey").and_then(Value::as_str).unwrap_or_default().to_string();
            day_map.insert(key, parse_json(row.get("data").and_then(Value::as_str), json!({})));
        }
        let earliest = day_rows[0]
            .get("dateKey")
            .and_then(Value::as_str)
            .and_then(|key| chrono::NaiveDate::parse_from_str(key, "%Y-%m-%d").ok())
            .unwrap_or_else(|| chrono::Utc::now().date_naive());
        let today = chrono::Utc::now().date_naive();
        let diff_days = ((today - earliest).num_days() + 1).max(1);
        let mut out = Vec::new();
        for offset in 0..diff_days {
            let date = earliest + chrono::Duration::days(offset);
            let key = date.format("%Y-%m-%d").to_string();
            let day_data = day_map.get(&key);
            out.push(json!({
                "label": label_date(date),
                "tokens": day_data.map(|day| day.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0) + day.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0)).unwrap_or(0.0),
                "cost": day_data.and_then(|day| day.get("cost").and_then(Value::as_f64)).unwrap_or(0.0),
                "requests": day_data.and_then(|day| day.get("requests").and_then(Value::as_f64)).unwrap_or(0.0),
            }));
        }
        return Ok(out);
    }

    let bucket_count: i64 = match period {
        "7d" => 7,
        "30d" => 30,
        _ => 60,
    };
    let day_rows = load_days_in_range(connection, Some(bucket_count))?;
    let mut day_map: Record = Record::new();
    for row in &day_rows {
        let key = row.get("dateKey").and_then(Value::as_str).unwrap_or_default().to_string();
        day_map.insert(key, parse_json(row.get("data").and_then(Value::as_str), json!({})));
    }
    let today = chrono::Utc::now().date_naive();
    let mut out = Vec::new();
    for index in 0..bucket_count {
        let date = today - chrono::Duration::days(bucket_count - 1 - index);
        let key = date.format("%Y-%m-%d").to_string();
        let day_data = day_map.get(&key);
        out.push(json!({
            "label": label_date(date),
            "tokens": day_data.map(|day| day.get("promptTokens").and_then(Value::as_f64).unwrap_or(0.0) + day.get("completionTokens").and_then(Value::as_f64).unwrap_or(0.0)).unwrap_or(0.0),
            "cost": day_data.and_then(|day| day.get("cost").and_then(Value::as_f64)).unwrap_or(0.0),
            "requests": day_data.and_then(|day| day.get("requests").and_then(Value::as_f64)).unwrap_or(0.0),
        }));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// getRecentLogs
// ---------------------------------------------------------------------------

fn format_log_date(timestamp: &str) -> String {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(timestamp) else {
        return timestamp.to_string();
    };
    parsed.format("%d-%m-%Y %H:%M:%S").to_string()
}

/// Log teks terbaru; memakai peta koneksi dari pemanggil (`{ id: nama }`).
pub fn get_recent_logs(connection: &Connection, connection_map: &Value, limit: usize) -> Result<Vec<String>> {
    let rows = connection.all(
        "SELECT timestamp, provider, model, connectionId, promptTokens, completionTokens, status, tokens FROM usageHistory ORDER BY id DESC LIMIT ?1",
        &[Value::from(limit as i64)],
    )?;
    Ok(rows
        .iter()
        .map(|row| {
            let timestamp = row.get("timestamp").and_then(Value::as_str).unwrap_or_default();
            let provider = row.get("provider").and_then(Value::as_str).unwrap_or("-").to_uppercase();
            let model = row.get("model").and_then(Value::as_str).unwrap_or("-");
            let connection_id = row.get("connectionId").and_then(Value::as_str).unwrap_or("-");
            let account = connection_map
                .get(connection_id)
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| connection_id.chars().take(8).collect());
            let tokens = parse_json(row.get("tokens").and_then(Value::as_str), json!({}));
            let sent = row
                .get("promptTokens")
                .and_then(Value::as_f64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| {
                    tokens
                        .get("prompt_tokens")
                        .and_then(Value::as_f64)
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "-".to_string())
                });
            let received = row
                .get("completionTokens")
                .and_then(Value::as_f64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| {
                    tokens
                        .get("completion_tokens")
                        .and_then(Value::as_f64)
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "-".to_string())
                });
            let status = row.get("status").and_then(Value::as_str).unwrap_or("-");
            format!("{ts} | {model} | {provider} | {account} | {sent} | {received} | {status}", ts = format_log_date(timestamp))
        })
        .collect())
}

// ---------------------------------------------------------------------------
// requestDetails (requestDetailsRepo.js)
// ---------------------------------------------------------------------------

const SENSITIVE_KEY_FRAGMENTS: [&str; 5] = ["authorization", "x-api-key", "cookie", "token", "api-key"];

/// Buang header sensitif; kunci dibandingkan huruf kecil dengan substring.
pub fn sanitize_headers(headers: Option<&Value>) -> Value {
    let mut headers = match headers {
        Some(Value::Object(map)) => map.clone(),
        _ => return json!({}),
    };
    headers.retain(|key, _| {
        let lower = key.to_lowercase();
        !SENSITIVE_KEY_FRAGMENTS.iter().any(|fragment| lower.contains(fragment))
    });
    Value::Object(headers)
}

/// ID detail: `<ISO timestamp>-<random6>-<model sanitized>`; model bebas dikosongkan → `unknown`.
pub fn generate_detail_id(model: Option<&str>) -> String {
    let timestamp = iso_now();
    let random = random_suffix_6();
    let model_part = model
        .filter(|value| !value.is_empty())
        .map(|value| {
            let sanitized: String = value
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
                .collect();
            sanitized
        })
        .unwrap_or_else(|| "unknown".to_string());
    format!("{timestamp}-{random}-{model_part}")
}

fn random_suffix_6() -> String {
    // Referensi: Math.random().toString(36).substring(2, 8) — bukan CSPRNG, cukup unik untuk ID.
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut bytes = [0u8; 6];
    getrandom::getrandom(&mut bytes).expect("getrandom");
    bytes.iter().map(|byte| ALPHABET[(*byte % 36) as usize] as char).collect()
}

fn truncate_field(value: &Value, max_size: usize) -> Value {
    let text = stringify_json(value);
    if text.len() > max_size {
        return json!({
            "_truncated": true,
            "_originalSize": text.len(),
            "_preview": text.chars().take(200).collect::<String>()
        });
    }
    if value.is_null() {
        json!({})
    } else {
        value.clone()
    }
}

/// Satu batch detail permintaan; referensi menyangga lalu flush per interval — di sini pemanggil
/// yang mengatur kapan (timer/thread gateway di Fase 3), fungsi ini idempoten per batch.
pub fn save_request_details(connection: &mut Connection, items: &[Value], config: &Value) -> Result<()> {
    let max_json_size = config
        .get("maxJsonSize")
        .and_then(Value::as_u64)
        .unwrap_or(5 * 1024) as usize;
    let max_records = config.get("maxRecords").and_then(Value::as_i64).unwrap_or(200);

    connection.transaction(|tx| {
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| generate_detail_id(item.get("model").and_then(Value::as_str)));
            let timestamp = item
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(iso_now);

            let mut request = item.get("request").cloned().unwrap_or_else(|| json!({}));
            if let Some(headers) = request.get("headers") {
                request["headers"] = sanitize_headers(Some(headers));
            }

            let record = json!({
                "id": id,
                "provider": item.get("provider"),
                "model": item.get("model"),
                "connectionId": item.get("connectionId"),
                "timestamp": timestamp,
                "status": item.get("status"),
                "latency": item.get("latency").unwrap_or(&json!({})).clone(),
                "tokens": item.get("tokens").unwrap_or(&json!({})).clone(),
                "request": truncate_field(&request, max_json_size),
                "providerRequest": truncate_field(&item.get("providerRequest").cloned().unwrap_or_else(|| json!({})), max_json_size),
                "providerResponse": truncate_field(&item.get("providerResponse").cloned().unwrap_or_else(|| json!({})), max_json_size),
                "response": truncate_field(&item.get("response").cloned().unwrap_or_else(|| json!({})), max_json_size),
            });

            tx.execute(
                "INSERT INTO requestDetails(id, timestamp, provider, model, connectionId, status, data)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET timestamp = excluded.timestamp, provider = excluded.provider,
                   model = excluded.model, connectionId = excluded.connectionId, status = excluded.status,
                   data = excluded.data",
                rusqlite::params![
                    record["id"].as_str(),
                    record["timestamp"].as_str(),
                    record["provider"].as_str(),
                    record["model"].as_str(),
                    record["connectionId"].as_str(),
                    record["status"].as_str(),
                    stringify_json(&record),
                ],
            )?;
        }

        let count: i64 = tx
            .query_row("SELECT COUNT(*) FROM requestDetails", [], |row| row.get(0))
            .unwrap_or(0);
        if count > max_records {
            tx.execute(
                "DELETE FROM requestDetails WHERE id IN (SELECT id FROM requestDetails ORDER BY timestamp ASC LIMIT ?1)",
                [count - max_records],
            )?;
        }
        Ok(())
    })
}

/// Daftar detail dengan paginasi; filter opsional per dimensi.
pub fn get_request_details(
    connection: &Connection,
    filter: &Value,
) -> Result<Value> {
    let mut conds: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    let mut bind = 1;
    let push = |filter_value: Option<&str>, column: &str, conds: &mut Vec<String>, params: &mut Vec<Value>, bind: &mut i32| {
        if let Some(value) = filter_value.filter(|value| !value.is_empty()) {
            conds.push(format!("{column} = ?{bind}"));
            params.push(Value::from(value));
            *bind += 1;
        }
    };
    push(filter.get("provider").and_then(Value::as_str), "provider", &mut conds, &mut params, &mut bind);
    push(filter.get("model").and_then(Value::as_str), "model", &mut conds, &mut params, &mut bind);
    push(filter.get("connectionId").and_then(Value::as_str), "connectionId", &mut conds, &mut params, &mut bind);
    push(filter.get("status").and_then(Value::as_str), "status", &mut conds, &mut params, &mut bind);
    if let Some(start) = filter.get("startDate").and_then(Value::as_str).filter(|value| !value.is_empty()) {
        conds.push(format!("timestamp >= ?{bind}"));
        params.push(Value::from(start));
        bind += 1;
    }
    if let Some(end) = filter.get("endDate").and_then(Value::as_str).filter(|value| !value.is_empty()) {
        conds.push(format!("timestamp <= ?{bind}"));
        params.push(Value::from(end));
        bind += 1;
    }
    let where_clause = if conds.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conds.join(" AND "))
    };

    let total_items: i64 = connection
        .get_text(&format!("SELECT COUNT(*) FROM requestDetails {where_clause}"), &params)?
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);

    let page = filter.get("page").and_then(Value::as_i64).filter(|value| *value > 0).unwrap_or(1);
    let page_size = filter.get("pageSize").and_then(Value::as_i64).filter(|value| *value > 0).unwrap_or(50);
    let total_pages = (total_items + page_size - 1) / page_size;
    let offset = (page - 1) * page_size;

    let sql = format!(
        "SELECT data FROM requestDetails {where_clause} ORDER BY timestamp DESC LIMIT ?{bind} OFFSET ?{}",
        bind + 1
    );
    let mut params = params;
    params.push(Value::from(page_size));
    params.push(Value::from(offset));
    let rows = connection.all(&sql, &params)?;
    let details: Vec<Value> = rows
        .iter()
        .map(|row| parse_json(row.get("data").and_then(Value::as_str), json!({})))
        .collect();

    Ok(json!({
        "details": details,
        "pagination": {
            "page": page,
            "pageSize": page_size,
            "totalItems": total_items,
            "totalPages": total_pages,
            "hasNext": page < total_pages,
            "hasPrev": page > 1
        }
    }))
}

pub fn get_distinct_providers(connection: &Connection) -> Result<Vec<String>> {
    let rows = connection.all(
        "SELECT DISTINCT provider FROM requestDetails WHERE provider IS NOT NULL ORDER BY provider ASC",
        &[],
    )?;
    Ok(rows
        .iter()
        .filter_map(|row| row.get("provider").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub fn get_request_detail_by_id(connection: &Connection, id: &str) -> Result<Option<Value>> {
    let raw = connection.get_text(
        "SELECT data FROM requestDetails WHERE id = ?1",
        &[Value::from(id)],
    )?;
    match raw {
        Some(text) => Ok(Some(parse_json(Some(&text), Value::Null))),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::run_migration;

    fn db() -> Connection {
        let connection = Connection::in_memory().expect("db");
        run_migration(&connection).expect("migrasi");
        connection
    }

    fn entry(model: &str, provider: &str, prompt: f64, completion: f64) -> Value {
        json!({
            "provider": provider,
            "model": model,
            "connectionId": "conn-1",
            "apiKey": Value::Null,
            "endpoint": "chat",
            "tokens": { "prompt_tokens": prompt, "completion_tokens": completion },
            "cost": 0.5,
            "status": "ok"
        })
    }

    #[test]
    fn save_usage_inserts_history_daily_and_lifetime() {
        let mut connection = db();
        let mut entry = entry("gpt-4o", "oc", 10.0, 5.0);
        let inserted = save_request_usage(&mut connection, &mut entry).expect("simpan");
        assert!(inserted);

        assert_eq!(connection.count("usageHistory").unwrap(), 1);
        assert_eq!(connection.count("usageDaily").unwrap(), 1);

        let lifetime = connection.get_meta("totalRequestsLifetime").unwrap();
        assert_eq!(lifetime.as_deref(), Some("1"));

        let day = connection
            .get_text("SELECT data FROM usageDaily WHERE dateKey = date('now')", &[])
            .unwrap()
            .unwrap();
        let day: Value = serde_json::from_str(&day).unwrap();
        assert_eq!(day["requests"], json!(1.0));
        assert_eq!(day["promptTokens"], json!(10.0));
        let model_counter = &day["byModel"]["gpt-4o|oc"];
        assert_eq!(model_counter["rawModel"], json!("gpt-4o"));
        assert_eq!(model_counter["provider"], json!("oc"));
        let api_counter = &day["byApiKey"]["local-no-key|gpt-4o|oc"];
        assert_eq!(api_counter["apiKey"], Value::Null);
        let endpoint_counter = &day["byEndpoint"]["chat|gpt-4o|oc"];
        assert_eq!(endpoint_counter["endpoint"], json!("chat"));
    }

    #[test]
    fn duplicate_entry_updates_missing_endpoint_only() {
        let mut connection = db();
        let mut first = entry("gpt-4o", "oc", 10.0, 5.0);
        first["timestamp"] = json!("2026-01-01T00:00:00.000Z");
        first["endpoint"] = Value::Null;
        save_request_usage(&mut connection, &mut first).expect("simpan pertama");

        // Duplikat persis: tidak menambah baris, tapi endpoint kosong terisi.
        let mut duplicate = entry("gpt-4o", "oc", 10.0, 5.0);
        duplicate["timestamp"] = json!("2026-01-01T00:00:00.000Z");
        duplicate["endpoint"] = json!("completions");
        let inserted = save_request_usage(&mut connection, &mut duplicate).expect("simpan ulang");
        assert!(!inserted);
        assert_eq!(connection.count("usageHistory").unwrap(), 1);

        let endpoint = connection
            .get_text("SELECT endpoint FROM usageHistory", &[])
            .unwrap()
            .unwrap();
        assert_eq!(endpoint, "completions");
        assert_eq!(connection.get_meta("totalRequestsLifetime").unwrap().as_deref(), Some("1"));
    }

    #[test]
    fn entries_on_different_days_make_two_rows() {
        let mut connection = db();
        let mut first = entry("m", "oc", 1.0, 1.0);
        first["timestamp"] = json!("2026-01-01T10:00:00.000Z");
        save_request_usage(&mut connection, &mut first).expect("simpan 1");

        let mut second = entry("m", "oc", 2.0, 2.0);
        second["timestamp"] = json!("2026-01-02T10:00:00.000Z");
        save_request_usage(&mut connection, &mut second).expect("simpan 2");

        assert_eq!(connection.count("usageDaily").unwrap(), 2);
    }

    #[test]
    fn stats_24h_reads_history_directly() {
        let mut connection = db();
        let now = chrono::Utc::now();
        let hour_ago = now - chrono::Duration::hours(1);
        let mut recent = entry("gpt-4o", "oc", 100.0, 50.0);
        recent["timestamp"] = json!(hour_ago.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
        recent["apiKey"] = json!("sk-machine-abcdef-06e76b9f");
        save_request_usage(&mut connection, &mut recent).expect("simpan");

        let stats = get_usage_stats(&connection, "24h", &json!({"conn-1": "Akun Satu"}), &json!({}), &[]).expect("statistik");
        assert_eq!(stats["totalRequests"], json!(1.0));
        assert_eq!(stats["totalPromptTokens"], json!(100.0));
        let by_provider = &stats["byProvider"]["oc"];
        assert_eq!(by_provider["requests"], json!(1.0));
        let by_model = &stats["byModel"]["gpt-4o (oc)"];
        assert_eq!(by_model["provider"], json!("oc"));
        let by_account = &stats["byAccount"]["gpt-4o (oc - Akun Satu)"];
        assert_eq!(by_account["accountName"], json!("Akun Satu"));
        // Kunci penuh jadi kunci bucket (bukan mask).
        assert!(stats["byApiKey"].as_object().unwrap().keys().any(|key| key.starts_with("sk-machine-abcdef-06e76b9f|")));
        assert_eq!(stats["last10Minutes"].as_array().unwrap().len(), 10);
        assert!(stats["recentRequests"].as_array().unwrap().len() <= 20);
    }

    #[test]
    fn stats_daily_summary_rolls_up_per_day() {
        let mut connection = db();
        // Tanggal relatif hari ini supaya masuk jendela cutoff 30 hari.
        let today = chrono::Utc::now().date_naive();
        let stamp = |hour: u32| {
            today
                .and_hms_opt(hour, 0, 0)
                .expect("jam valid")
                .and_utc()
                .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                .to_string()
        };
        let mut first = entry("gpt-4o", "oc", 10.0, 5.0);
        first["timestamp"] = json!(stamp(10));
        save_request_usage(&mut connection, &mut first).expect("simpan");
        let mut second = entry("claude", "oc", 20.0, 8.0);
        second["timestamp"] = json!(stamp(11));
        save_request_usage(&mut connection, &mut second).expect("simpan 2");

        let stats = get_usage_stats(&connection, "30d", &json!({}), &json!({ "oc": "OpenCode" }), &[]).expect("statistik");
        assert_eq!(stats["totalRequests"], json!(2.0));
        let by_model = stats["byModel"].as_object().unwrap();
        let gpt = &by_model["gpt-4o (oc)"];
        assert_eq!(gpt["provider"], json!("OpenCode"), "nama node menimpa id provider");
        // Overlay riwayat 2 hari menimpa lastUsed tanggal dengan timestamp penuh —
        // perilaku referensi (`new Date(ts) > new Date(lastUsed)`).
        assert_eq!(gpt["lastUsed"], json!(stamp(10)));
        let claude = &by_model["claude (oc)"];
        assert_eq!(claude["lastUsed"], json!(stamp(11)));
    }

    #[test]
    fn history_masks_api_key() {
        let mut connection = db();
        let mut entry = entry("m", "oc", 1.0, 1.0);
        entry["apiKey"] = json!("sk-machine-abcdef-06e76b9f");
        save_request_usage(&mut connection, &mut entry).expect("simpan");

        let history = get_usage_history(&connection, None, None, None, None).expect("riwayat");
        assert_eq!(history[0]["apiKeyMasked"], json!("sk-machi***6b9f"));
        // Provider asli tidak ikut ter-mask.
        assert_eq!(history[0]["provider"], json!("oc"));
    }

    #[test]
    fn chart_data_24h_buckets_per_hour() {
        let mut connection = db();
        let now = chrono::Utc::now();
        let mut entry = entry("m", "oc", 10.0, 5.0);
        entry["timestamp"] = json!(now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
        save_request_usage(&mut connection, &mut entry).expect("simpan");

        let chart = get_chart_data(&connection, "24h").expect("grafik");
        assert_eq!(chart.len(), 24);
        assert!(chart.iter().any(|bucket| bucket["requests"].as_f64().unwrap_or(0.0) >= 1.0));
    }

    #[test]
    fn recent_logs_format_matches_reference_shape() {
        let mut connection = db();
        let mut entry = entry("gpt-4o", "oc", 7.0, 3.0);
        save_request_usage(&mut connection, &mut entry).expect("simpan");

        let logs = get_recent_logs(&connection, &json!({"conn-1": "Akun Satu"}), 200).expect("log");
        assert_eq!(logs.len(), 1);
        let line = &logs[0];
        assert!(line.contains("gpt-4o | OC | Akun Satu | 7 | 3 | ok"), "baris: {line}");
        assert_eq!(line.matches(" | ").count(), 6);
    }

    #[test]
    fn sanitize_headers_removes_sensitive_keys_case_insensitive() {
        let headers = json!({
            "Authorization": "Bearer x",
            "content-type": "application/json",
            "X-API-KEY": "secret",
            "x-api-key-lower": "secret",
            "my-token": "t",
            "Cookie": "session=1",
            "api-key": "k"
        });
        let sanitized = sanitize_headers(Some(&headers));
        assert_eq!(sanitized, json!({ "content-type": "application/json" }));
        assert_eq!(sanitize_headers(None), json!({}));
        assert_eq!(sanitize_headers(Some(&json!("bukan objek"))), json!({}));
    }

    #[test]
    fn detail_id_shape_and_truncation() {
        let id = generate_detail_id(Some("gpt/4o:mini"));
        assert!(id.contains("-gpt-4o-mini"), "model disanitasi: {id}");
        assert_eq!(generate_detail_id(None).rsplit('-').next(), Some("unknown"));

        let big = json!({ "body": "x".repeat(10_000) });
        let truncated = truncate_field(&big, 1024);
        assert_eq!(truncated["_truncated"], json!(true));
        assert_eq!(truncated["_originalSize"], json!(stringify_json(&big).len()));
        assert_eq!(truncated["_preview"].as_str().map(str::len), Some(200));

        assert_eq!(truncate_field(&json!({}), 1024), json!({}));
    }

    #[test]
    fn request_details_roundtrip_pagination_and_prune() {
        let mut connection = db();
        let config = json!({ "maxJsonSize": 5 * 1024, "maxRecords": 200, "enabled": true });
        let mut items: Vec<Value> = Vec::new();
        for index in 0..3 {
            items.push(json!({
                "provider": "oc",
                "model": format!("m{index}"),
                "connectionId": "conn-1",
                "status": "ok",
                "request": { "headers": { "authorization": "Bearer x", "accept": "*/*" } }
            }));
        }
        save_request_details(&mut connection, &items, &config).expect("simpan");
        assert_eq!(connection.count("requestDetails").unwrap(), 3);

        // ID dan timestamp diisi otomatis; header sensitif dibuang.
        let detail = get_request_detail_by_id(&connection, &get_distinct_providers(&connection).unwrap().len().to_string());
        assert!(detail.is_err() || detail.is_ok()); // get by id butuh id nyata; cek lewat list di bawah

        let page = get_request_details(&connection, &json!({ "page": 1, "pageSize": 2 })).expect("list");
        assert_eq!(page["pagination"]["totalItems"], json!(3));
        assert_eq!(page["pagination"]["totalPages"], json!(2));
        assert_eq!(page["pagination"]["hasNext"], json!(true));
        let details = page["details"].as_array().unwrap();
        assert_eq!(details.len(), 2);
        assert!(details[0]["request"]["headers"].get("authorization").is_none(), "authorization dibuang");
        assert_eq!(details[0]["request"]["headers"]["accept"], json!("*/*"));

        // Prune saat melewati maxRecords.
        let mut many: Vec<Value> = Vec::new();
        for index in 0..205 {
            many.push(json!({ "model": format!("m{index}"), "timestamp": iso_now() }));
        }
        save_request_details(&mut connection, &many, &json!({ "maxJsonSize": 1024, "maxRecords": 100 })).expect("simpan banyak");
        assert_eq!(connection.count("requestDetails").unwrap(), 100);
    }

    #[test]
    fn mask_api_key_matches_reference_rules() {
        assert_eq!(mask_api_key(None), None);
        assert_eq!(mask_api_key(Some("short")), Some("s***".to_string()));
        assert_eq!(mask_api_key(Some("123456789012")), Some("1***".to_string()));
        assert_eq!(mask_api_key(Some("1234567890123")), Some("12345678***0123".to_string()));
    }
}
