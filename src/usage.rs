//! Riwayat pemakaian di tabel `usageHistory`: satu baris per request `/v1`.

use crate::contracts::{BridgeError, UsageEvent};
use crate::database::{rows, Database};
use crate::{token_saver, Components};
use ambis_engine::pricing::{self, Rates};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter, Connection as Sqlite, Transaction};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Catatan satu request `/v1`: dibuat saat akun dipilih, diisi saat jawaban selesai.
pub struct Recorder {
    db: Arc<Database>,
    event: UsageEvent,
    started: Instant,
    rates: Option<Rates>,
    /// Taksiran token prompt sebelum dan sesudah dipadatkan.
    saving: Option<(u64, u64)>,
}

impl Recorder {
    pub fn new(
        state: &Components,
        model: &str,
        provider: &str,
        connection_id: Option<&str>,
        started: Instant,
    ) -> Self {
        let event = UsageEvent {
            ts_ms: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis()),
            model: model.to_owned(),
            provider: provider.to_owned(),
            connection_id: connection_id.map(str::to_owned),
            status: 0,
            latency_ms: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            cached_tokens: 0,
            saved_tokens: 0,
            cost: 0.0,
            api_key: crate::key_access::caller_key(),
        };
        let rates = pricing::rates(&state.loader.snapshot().pricing, provider, model);
        Self { db: state.db.clone(), event, started, rates, saving: None }
    }

    pub fn saving(mut self, estimate: Option<(u64, u64)>) -> Self {
        self.saving = estimate;
        self
    }

    /// `usage` dalam bentuk kanonik engine; `None` berarti tidak ada token yang terpakai.
    pub fn record(mut self, status: u16, usage: Option<&Value>) {
        let count = |key: &str| usage.and_then(|u| u[key].as_u64()).unwrap_or(0);
        self.event.status = status;
        self.event.latency_ms = self.started.elapsed().as_millis() as u64;
        self.event.prompt_tokens = count("prompt_tokens");
        self.event.completion_tokens = count("completion_tokens");
        self.event.cached_tokens = count("cached_tokens");
        if let Some(usage) = usage {
            self.event.cost = self.rates.map_or(0.0, |rates| rates.cost(usage));
            if let Some((before, after)) = self.saving {
                self.event.saved_tokens = token_saver::saved_tokens(before, after, self.event.prompt_tokens);
            }
        }
        let UsageEvent { model, provider, latency_ms, prompt_tokens, completion_tokens, .. } = &self.event;
        tracing::info!(%provider, %model, status, masuk = prompt_tokens, keluar = completion_tokens, ms = latency_ms, "request");
        if let Err(e) = self.db.record(&self.event) {
            tracing::warn!(error = %e, "catatan pemakaian gagal ditulis");
        }
    }
}

pub fn iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Bentuk baris yang sama dengan `usageHistory` 9router.
pub(crate) fn event_row(event: &UsageEvent) -> Value {
    json!({
        "timestamp": iso(event.ts_ms as i64),
        "provider": event.provider,
        "model": event.model,
        "connectionId": event.connection_id,
        "apiKey": event.api_key,
        "promptTokens": event.prompt_tokens,
        "completionTokens": event.completion_tokens,
        "status": event.status,
        "cost": event.cost,
        "tokens": {
            "prompt_tokens": event.prompt_tokens,
            "completion_tokens": event.completion_tokens,
            "cached_tokens": event.cached_tokens,
        },
        "meta": { "latencyMs": event.latency_ms, "savedTokens": event.saved_tokens },
    })
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Teks ISO dibiarkan; angka (detik atau milidetik) diubah ke ISO supaya bisa diurutkan.
fn timestamp(value: &Value) -> String {
    let number = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok());
    match number {
        Some(n) => iso(if n > 1e11 { n as i64 } else { (n * 1000.0) as i64 }),
        None => text(value).unwrap_or_else(|| iso(0)),
    }
}

/// 9router menulis "ok" atau pesan; di sini selalu kode HTTP.
fn status(value: &Value) -> String {
    let raw = text(value).unwrap_or_default();
    let first = raw.split_whitespace().next().unwrap_or("");
    match raw.to_ascii_lowercase().as_str() {
        "" | "ok" | "success" => "200".into(),
        _ if first.parse::<u16>().is_ok() => first.into(),
        _ => "500".into(),
    }
}

fn cells(row: &Value) -> [Sql; 12] {
    let count = |key: &str| Sql::from(row[key].as_f64().unwrap_or(0.0).max(0.0) as i64);
    let object = |key: &str| row[key].as_object().cloned().unwrap_or_default();
    let mut tokens = object("tokens");
    if !row["cachedTokens"].is_null() {
        tokens.entry("cached_tokens").or_insert_with(|| row["cachedTokens"].clone());
    }
    [
        timestamp(&row["timestamp"]).into(),
        text(&row["provider"]).into(),
        text(&row["model"]).into(),
        text(&row["connectionId"]).into(),
        text(&row["apiKey"]).into(),
        text(&row["endpoint"]).into(),
        count("promptTokens"),
        count("completionTokens"),
        row["cost"].as_f64().unwrap_or(0.0).into(),
        status(&row["status"]).into(),
        Value::Object(tokens).to_string().into(),
        Value::Object(object("meta")).to_string().into(),
    ]
}

/// Yang membedakan satu request dari yang lain; dasarnya sama dengan 9router.
type Print = [Option<String>; 6];

fn print(cells: &[Sql; 12]) -> Print {
    [0, 1, 2, 3, 6, 7].map(|i| match &cells[i] {
        Sql::Text(s) => Some(s.clone()),
        Sql::Integer(n) => Some(n.to_string()),
        _ => None,
    })
}

fn insert_cells<'a>(
    tx: &Transaction<'_>,
    all: impl IntoIterator<Item = &'a [Sql; 12]>,
) -> ambis_db::Result<()> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO usageHistory(timestamp, provider, model, connectionId, apiKey, endpoint,
           promptTokens, completionTokens, cost, status, tokens, meta)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    for cells in all {
        insert.execute(params_from_iter(cells))?;
    }
    Ok(())
}

pub(crate) fn insert_rows(tx: &Transaction<'_>, all: &[Value]) -> ambis_db::Result<()> {
    insert_cells(tx, &all.iter().map(cells).collect::<Vec<_>>())
}

/// Detail request hasil impor. Id yang sudah ada dilewati.
pub(crate) fn insert_details(tx: &Transaction<'_>, all: &[Value]) -> ambis_db::Result<()> {
    let mut insert = tx.prepare(
        "INSERT INTO requestDetails(id, timestamp, provider, model, connectionId, status, data)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(id) DO NOTHING",
    )?;
    for row in all {
        let Some(id) = text(&row["id"]) else { continue };
        let mut data = row["data"].as_object().or(row.as_object()).cloned().unwrap_or_default();
        for key in ["id", "timestamp", "provider", "model", "connectionId", "status"] {
            data.entry(key).or_insert_with(|| row[key].clone());
        }
        insert.execute(params![
            id,
            timestamp(&row["timestamp"]),
            text(&row["provider"]),
            text(&row["model"]),
            text(&row["connectionId"]),
            text(&row["status"]),
            Value::Object(data).to_string(),
        ])?;
    }
    Ok(())
}

const CACHED: &str =
    "COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0)";
const LATENCY: &str = "json_extract(meta, '$.latencyMs')";

impl Database {
    pub fn record(&self, event: &UsageEvent) -> Result<(), BridgeError> {
        self.write(|tx| insert_rows(tx, &[event_row(event)]))
    }

    /// Dolar dan token yang sudah dipakai sebuah API key sejak `since` (ISO).
    pub fn key_spend(&self, key: &str, since: Option<&str>) -> Result<(f64, f64), BridgeError> {
        self.read(|db| {
            let sql = "SELECT TOTAL(cost), TOTAL(promptTokens + completionTokens)
                       FROM usageHistory WHERE apiKey = ?1 AND timestamp >= ?2";
            Ok(db.query_row(sql, [key, since.unwrap_or("")], |r| Ok((r.get(0)?, r.get(1)?)))?)
        })
    }

    /// Pemakaian setiap API key yang terdaftar, termasuk yang belum pernah dipakai.
    pub fn usage_by_key(&self, since: Option<&str>, id: Option<&str>) -> Result<Vec<Value>, BridgeError> {
        self.read(|db| {
            let mut statement = db.prepare(
                "SELECT k.id, k.name, COUNT(h.id), TOTAL(h.promptTokens), TOTAL(h.completionTokens),
                   TOTAL(h.cost), MAX(h.timestamp)
                 FROM apiKeys k LEFT JOIN usageHistory h ON h.apiKey = k.key AND h.timestamp >= ?1
                 WHERE ?2 IS NULL OR k.id = ?2
                 GROUP BY k.id, k.name ORDER BY k.createdAt, k.id",
            )?;
            let found = statement.query_map(params![since.unwrap_or(""), id], |r| {
                Ok(json!({
                    "keyId": r.get::<_, String>(0)?,
                    "keyName": r.get::<_, Option<String>>(1)?,
                    "requests": r.get::<_, i64>(2)?,
                    "promptTokens": r.get::<_, f64>(3)? as i64,
                    "completionTokens": r.get::<_, f64>(4)? as i64,
                    "cost": r.get::<_, f64>(5)?,
                    "lastUsed": r.get::<_, Option<String>>(6)?,
                }))
            })?;
            Ok(found.collect::<Result<_, _>>()?)
        })
    }

    /// Baris terbaru lebih dulu, tanpa API key.
    pub fn recent_usage(&self, limit: usize) -> Result<Vec<Value>, BridgeError> {
        self.recent_usage_of(None, limit)
    }

    /// `key` = isi API key; `None` berarti semua.
    pub fn recent_usage_of(&self, key: Option<&str>, limit: usize) -> Result<Vec<Value>, BridgeError> {
        let sql = format!(
            "SELECT id, timestamp, provider, model, connectionId, endpoint, promptTokens,
               completionTokens, cost, CAST(status AS INTEGER), {CACHED}, {LATENCY},
               json_extract(meta, '$.savedTokens')
             FROM usageHistory WHERE ?1 IS NULL OR apiKey = ?1
             ORDER BY timestamp DESC, id DESC LIMIT {limit}"
        );
        self.read(|db| {
            let mut statement = db.prepare(&sql)?;
            let found = statement.query_map([key], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "timestamp": r.get::<_, String>(1)?,
                    "provider": r.get::<_, Option<String>>(2)?,
                    "model": r.get::<_, Option<String>>(3)?,
                    "connectionId": r.get::<_, Option<String>>(4)?,
                    "endpoint": r.get::<_, Option<String>>(5)?,
                    "promptTokens": r.get::<_, i64>(6)?,
                    "completionTokens": r.get::<_, i64>(7)?,
                    "cost": r.get::<_, f64>(8)?,
                    "status": r.get::<_, i64>(9)?,
                    "cachedTokens": r.get::<_, f64>(10)? as i64,
                    "latencyMs": r.get::<_, Option<f64>>(11)?.unwrap_or(0.0) as i64,
                    "savedTokens": r.get::<_, Option<f64>>(12)?.unwrap_or(0.0) as i64,
                }))
            })?;
            Ok(found.collect::<Result<_, _>>()?)
        })
    }

    /// Jumlah keseluruhan dan per kelompok sejak `since` (ISO); `None` berarti sejak awal.
    /// `key` = isi API key; `None` berarti semua.
    pub fn usage_stats(&self, since: Option<&str>, key: Option<&str>) -> Result<Value, BridgeError> {
        let since = since.unwrap_or("");
        let last10 = iso(Utc::now().timestamp_millis() - 600_000);
        self.read(|db| {
            let sql = format!(
                "SELECT COUNT(*), TOTAL(promptTokens), TOTAL(completionTokens), TOTAL({CACHED}),
                   TOTAL(cost), TOTAL(CAST(status AS INTEGER) >= 400), AVG({LATENCY}),
                   TOTAL(timestamp >= ?2),
                   TOTAL(json_extract(meta, '$.savedTokens'))
                 FROM usageHistory WHERE timestamp >= ?1 AND (?3 IS NULL OR apiKey = ?3)"
            );
            let mut out = db.query_row(&sql, params![since, last10, key], |r| {
                let whole = |i: usize| Ok::<_, rusqlite::Error>(r.get::<_, f64>(i)? as i64);
                Ok(json!({
                    "totalRequests": r.get::<_, i64>(0)?,
                    "totalPromptTokens": whole(1)?,
                    "totalCompletionTokens": whole(2)?,
                    "totalCachedTokens": whole(3)?,
                    "totalCost": r.get::<_, f64>(4)?,
                    "totalErrors": whole(5)?,
                    "averageLatencyMs": r.get::<_, Option<f64>>(6)?.unwrap_or(0.0).round() as i64,
                    "last10Minutes": whole(7)?,
                    "totalSavedTokens": whole(8)?,
                }))
            })?;
            for (name, column) in [
                ("byProvider", "provider"),
                ("byModel", "model"),
                ("byAccount", "connectionId"),
                ("byApiKey", "apiKey"),
                ("byEndpoint", "endpoint"),
            ] {
                out[name] = grouped(db, column, since, key)?;
            }
            let errors: Map<String, Value> = db
                .prepare(
                    "SELECT COALESCE(provider, 'unknown'), COUNT(*) FROM usageHistory
                     WHERE timestamp >= ?1 AND (?2 IS NULL OR apiKey = ?2)
                       AND CAST(status AS INTEGER) >= 400 GROUP BY 1",
                )?
                .query_map(params![since, key], |r| Ok((r.get(0)?, json!(r.get::<_, i64>(1)?))))?
                .collect::<Result<_, _>>()?;
            out["errorProvider"] = Value::Object(errors);
            Ok(out)
        })
    }

    /// Jumlah per hari (UTC), hari terlama lebih dulu.
    pub fn usage_by_day(&self, since: Option<&str>) -> Result<Vec<Value>, BridgeError> {
        self.read(|db| {
            Ok(db
                .prepare(
                    "SELECT substr(timestamp, 1, 10), SUM(promptTokens + completionTokens),
                       TOTAL(cost), COUNT(*)
                     FROM usageHistory WHERE timestamp >= ?1 GROUP BY 1 ORDER BY 1",
                )?
                .query_map([since.unwrap_or("")], |r| {
                    Ok(json!({
                        "label": r.get::<_, String>(0)?,
                        "tokens": r.get::<_, i64>(1)?,
                        "cost": r.get::<_, f64>(2)?,
                        "requests": r.get::<_, i64>(3)?,
                    }))
                })?
                .collect::<Result<_, _>>()?)
        })
    }

    pub fn used_providers(&self) -> Result<Vec<String>, BridgeError> {
        let sql = "SELECT DISTINCT provider FROM usageHistory WHERE provider IS NOT NULL ORDER BY 1";
        self.read(|db| rows(db, sql, |r| r.get(0)))
    }

    /// Tambahkan riwayat dari luar. Baris yang sudah ada dilewati, jadi impor boleh diulang.
    /// `dry_run` hanya menghitung.
    pub fn import_usage(&self, all: &[Value], dry_run: bool) -> Result<usize, BridgeError> {
        let all: Vec<[Sql; 12]> = all.iter().map(cells).collect();
        let fresh = |db: &Sqlite| -> ambis_db::Result<Vec<&[Sql; 12]>> {
            let sql = "SELECT timestamp, provider, model, connectionId, promptTokens, completionTokens
                       FROM usageHistory";
            let known: HashSet<Print> = rows(db, sql, |r| {
                Ok([
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    Some(r.get::<_, i64>(4)?.to_string()),
                    Some(r.get::<_, i64>(5)?.to_string()),
                ])
            })?
            .into_iter()
            .collect();
            Ok(all.iter().filter(|row| !known.contains(&print(row))).collect())
        };
        if dry_run {
            return self.read(|db| Ok(fresh(db)?.len()));
        }
        self.write(|tx| {
            let new = fresh(tx)?;
            let count = new.len();
            insert_cells(tx, new)?;
            Ok(count)
        })
    }

    pub fn import_details(&self, all: &[Value]) -> Result<(), BridgeError> {
        self.write(|tx| insert_details(tx, all))
    }
}

fn grouped(db: &Sqlite, column: &str, since: &str, key: Option<&str>) -> ambis_db::Result<Value> {
    // ponytail: `column` konstanta dari pemanggil di atas, bukan input pengguna.
    let sql = format!(
        "SELECT COALESCE({column}, 'unknown'), COUNT(*), SUM(promptTokens + completionTokens), TOTAL(cost)
         FROM usageHistory WHERE timestamp >= ?1 AND (?2 IS NULL OR apiKey = ?2) GROUP BY 1"
    );
    let mut out = Map::new();
    let mut statement = db.prepare(&sql)?;
    let mut found = statement.query(params![since, key])?;
    while let Some(row) = found.next()? {
        let mut name: String = row.get(0)?;
        if column == "apiKey" && name != "unknown" {
            name = crate::secrets::mask(&name);
        }
        let entry = out
            .entry(name)
            .or_insert_with(|| json!({ "requests": 0, "tokens": 0, "cost": 0.0 }));
        entry["requests"] = json!(entry["requests"].as_i64().unwrap_or(0) + row.get::<_, i64>(1)?);
        entry["tokens"] = json!(entry["tokens"].as_i64().unwrap_or(0) + row.get::<_, i64>(2)?);
        entry["cost"] = json!(entry["cost"].as_f64().unwrap_or(0.0) + row.get::<_, f64>(3)?);
    }
    Ok(Value::Object(out))
}
