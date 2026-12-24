//! Apa yang boleh dilakukan sebuah API key `/v1`: masa berlaku, batas pemakaian, dan daftar model.
//! Aturannya sama dengan 9router (`src/sse/services/keyAccess.js`).

use crate::{model, ApiError, ApiKey, BridgeError, Components, KeyLimit, LimitKind, LimitReset, Snapshot};
use axum::http::{header::RETRY_AFTER, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Datelike, Days, Duration, Local, Months, NaiveDate, NaiveTime, TimeZone, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::future::Future;

const MAX_ENTRIES: usize = 200;
const MAX_ENTRY_CHARS: usize = 256;

tokio::task_local! {
    /// API key terdaftar yang dipakai request `/v1` yang sedang dikerjakan.
    static CALLER: Option<ApiKey>;
}

/// Jalankan satu request `/v1` atas nama `key`.
pub(crate) async fn acting_as<F: Future>(key: Option<ApiKey>, work: F) -> F::Output {
    CALLER.scope(key, work).await
}

fn caller() -> Option<ApiKey> {
    CALLER.try_with(Clone::clone).ok().flatten()
}

/// Isi key untuk catatan pemakaian. Hanya key terdaftar: string asing bisa jadi rahasia lain.
pub(crate) fn caller_key() -> Option<String> {
    caller().map(|key| key.key)
}

fn restricted_caller() -> Option<ApiKey> {
    caller().filter(|key| key.access_restricted)
}

// ===== masa berlaku dan batas =====

/// Awal dan akhir periode yang memuat `now`, menurut jam komputer ini; minggu mulai hari Senin.
fn period<Tz: TimeZone>(reset: LimitReset, now: &DateTime<Tz>) -> Option<(DateTime<Tz>, DateTime<Tz>)> {
    let today = now.date_naive();
    let (start, end) = match reset {
        LimitReset::Never => return None,
        LimitReset::Daily => (today, today + Days::new(1)),
        LimitReset::Weekly => {
            let monday = today - Days::new(today.weekday().num_days_from_monday().into());
            (monday, monday + Days::new(7))
        }
        LimitReset::Monthly => {
            let first = today.with_day(1)?;
            (first, first + Months::new(1))
        }
    };
    let zone = now.timezone();
    let midnight = |day: NaiveDate| {
        let time = day.and_time(NaiveTime::MIN);
        // Tengah malam bisa tidak ada saat jam dimajukan.
        zone.from_local_datetime(&time)
            .earliest()
            .or_else(|| zone.from_local_datetime(&(time + Duration::hours(1))).earliest())
    };
    Some((midnight(start)?, midnight(end)?))
}

fn iso<Tz: TimeZone>(time: &DateTime<Tz>) -> String {
    crate::usage::iso(time.timestamp_millis())
}

pub(crate) fn expired(key: &ApiKey) -> bool {
    let at = key.expires_at.as_deref().and_then(|at| DateTime::parse_from_rfc3339(at).ok());
    at.is_some_and(|at| at <= Utc::now())
}

struct Meter {
    used: f64,
    resets_at: Option<DateTime<Local>>,
}

fn meter(state: &Components, key: &str, limit: &KeyLimit) -> Result<Meter, BridgeError> {
    let bounds = period(limit.reset, &Local::now());
    let since = bounds.as_ref().map(|(start, _)| iso(start));
    let (cost, tokens) = state.db.key_spend(key, since.as_deref())?;
    let used = if limit.kind == LimitKind::Tokens { tokens } else { cost };
    Ok(Meter { used, resets_at: bounds.map(|(_, end)| end) })
}

/// Keadaan batas untuk dashboard; `null` bila key tidak punya batas maupun masa berlaku.
pub(crate) fn status(state: &Components, key: &ApiKey) -> Result<Value, BridgeError> {
    if key.limit.is_none() && key.expires_at.is_none() {
        return Ok(Value::Null);
    }
    let mut out = json!({ "expired": expired(key), "expiresAt": key.expires_at, "limit": key.limit });
    if let Some(limit) = &key.limit {
        let meter = meter(state, &key.key, limit)?;
        out["used"] = json!(meter.used);
        out["ratio"] = json!(meter.used / limit.value);
        out["blocked"] = json!(meter.used >= limit.value);
        out["resetsAt"] = json!(meter.resets_at.as_ref().map(iso));
    }
    Ok(out)
}

/// `$3.20` atau `1.2M tokens`.
fn amount(kind: LimitKind, value: f64) -> String {
    if kind == LimitKind::Usd {
        return format!("${value:.2}");
    }
    let (scaled, unit) = match value {
        v if v >= 1e12 => (v / 1e12, "T"),
        v if v >= 1e9 => (v / 1e9, "B"),
        v if v >= 1e6 => (v / 1e6, "M"),
        v if v >= 1e3 => (v / 1e3, "K"),
        v => (v, ""),
    };
    let number = format!("{scaled:.1}");
    format!("{}{unit} tokens", number.strip_suffix(".0").unwrap_or(&number))
}

/// Tolak key yang sudah lewat masa berlakunya (401) atau habis jatahnya (429). `spends` salah untuk
/// request yang tidak memakai jatah, misalnya daftar model.
pub(crate) fn check_limits(state: &Components, key: &ApiKey, spends: bool) -> Result<(), Response> {
    let name = key.name.as_deref().filter(|name| !name.is_empty()).unwrap_or(&key.id);
    if expired(key) {
        let at = key.expires_at.as_deref().unwrap_or_default();
        let message = format!("API key \"{name}\" expired at {at}.");
        return Err(refuse(StatusCode::UNAUTHORIZED, "authentication_error", "key_expired", &message, None));
    }
    let Some(limit) = key.limit.as_ref().filter(|_| spends) else {
        return Ok(());
    };
    let meter = match meter(state, &key.key, limit) {
        Ok(meter) => meter,
        // Batas yang tidak bisa diperiksa tidak boleh dianggap longgar.
        Err(e) => return Err(ApiError::internal(format!("usage limit check failed: {e}")).into_response()),
    };
    if meter.used < limit.value {
        return Ok(());
    }
    let period = match limit.reset {
        LimitReset::Never => "total",
        LimitReset::Daily => "daily",
        LimitReset::Weekly => "weekly",
        LimitReset::Monthly => "monthly",
    };
    let tail = match &meter.resets_at {
        Some(at) => format!("Resets at {}.", iso(at)),
        None => "Raise the limit in the dashboard to continue.".to_owned(),
    };
    let message = format!(
        "API key \"{name}\" reached its {period} limit of {} ({} used). {tail}",
        amount(limit.kind, limit.value),
        amount(limit.kind, meter.used),
    );
    let wait = meter.resets_at.map(|at| (at.with_timezone(&Utc) - Utc::now()).num_seconds().max(1));
    Err(refuse(StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", "quota_exceeded", &message, wait))
}

/// Bentuk error yang dipahami SDK OpenAI maupun Anthropic, dengan tanda supaya tidak dicoba lagi.
fn refuse(status: StatusCode, kind: &str, code: &str, message: &str, wait: Option<i64>) -> Response {
    tracing::warn!(status = status.as_u16(), "{message}");
    let body = json!({ "type": "error", "error": { "type": kind, "code": code, "message": message } });
    let mut response = (status, Json(body)).into_response();
    response.headers_mut().insert("x-should-retry", HeaderValue::from_static("false"));
    if let Some(wait) = wait {
        response.headers_mut().insert(RETRY_AFTER, HeaderValue::from(wait));
    }
    response
}

// ===== daftar model =====

/// Isi daftar izin setelah alias dibuka, jadi semua ejaan dari model yang sama berlaku sama.
struct Allowed {
    targets: HashSet<model::Target>,
    providers: HashSet<String>,
}

impl Allowed {
    fn of(snap: &Snapshot, key: &ApiKey) -> Self {
        let mut out = Self { targets: HashSet::new(), providers: HashSet::new() };
        for entry in &key.access_allow {
            let entry = entry.trim();
            // Nama combo di daftar tidak membedakan huruf besar; nama yang diminta tetap harus persis.
            if let Some(combo) = snap.combos.iter().find(|c| c.name.eq_ignore_ascii_case(entry)) {
                out.targets.insert(model::Target::Combo(combo.name.clone()));
                continue;
            }
            out.targets.extend(model::target(snap, entry));
            if !entry.contains('/') {
                out.providers.insert(model::canonical_provider(snap, entry));
            }
        }
        out
    }

    fn model(&self, snap: &Snapshot, requested: &str) -> bool {
        model::target(snap, requested).is_some_and(|target| self.targets.contains(&target))
    }

    fn any_model_of(&self, provider: &str) -> bool {
        let prefix = format!("{provider}/");
        self.targets.iter().any(|t| matches!(t, model::Target::Model(id) if id.starts_with(&prefix)))
    }
}

fn verdict(allowed: bool, requested: &str) -> Result<(), String> {
    if allowed {
        return Ok(());
    }
    Err(format!("This API key is not allowed to use model \"{requested}\""))
}

/// Diperiksa sekali pada nama yang diminta klien, sebelum combo dibuka: combo yang diizinkan
/// membawa anggotanya, tapi anggota itu tidak otomatis boleh dipanggil langsung.
pub(crate) fn check_model(snap: &Snapshot, requested: &str) -> Result<(), String> {
    let Some(key) = restricted_caller() else { return Ok(()) };
    verdict(Allowed::of(snap, &key).model(snap, requested), requested)
}

/// Pencarian dan pengambilan web: providernya sendiri yang menjadi "model".
pub(crate) fn check_provider(snap: &Snapshot, provider: &str) -> Result<(), String> {
    let Some(key) = restricted_caller() else { return Ok(()) };
    let id = model::canonical_provider(snap, provider);
    verdict(Allowed::of(snap, &key).providers.contains(&id), provider)
}

/// Permintaan yang hanya menyebut akun, seperti status video: cukup satu model provider itu diizinkan.
pub(crate) fn check_account(snap: &Snapshot, provider: &str) -> Result<(), String> {
    let Some(key) = restricted_caller() else { return Ok(()) };
    let (id, allowed) = (model::canonical_provider(snap, provider), Allowed::of(snap, &key));
    verdict(allowed.providers.contains(&id) || allowed.any_model_of(&id), provider)
}

/// `/v1/models` hanya memperlihatkan yang boleh dipakai.
pub(crate) fn visible(snap: &Snapshot, ids: &mut Vec<String>) {
    if let Some(key) = restricted_caller() {
        let allowed = Allowed::of(snap, &key);
        ids.retain(|id| allowed.model(snap, id));
    }
}

// ===== masukan dari dashboard =====

/// `{ restricted, allow }`. Masukan yang salah ditolak, bukan diperbaiki diam-diam.
pub(crate) fn parse_access(input: &Value) -> Result<(bool, Vec<String>), ApiError> {
    let restricted = input["restricted"].as_bool().ok_or_else(|| ApiError::bad("access.restricted harus true atau false"))?;
    let empty = Vec::new();
    let list = match &input["allow"] {
        Value::Null => &empty,
        Value::Array(list) => list,
        _ => return Err(ApiError::bad("access.allow harus berupa daftar teks")),
    };
    if list.len() > MAX_ENTRIES {
        return Err(ApiError::bad(format!("daftar model paling banyak {MAX_ENTRIES}")));
    }
    let (mut seen, mut allow) = (HashSet::new(), Vec::new());
    for entry in list {
        let entry = entry.as_str().ok_or_else(|| ApiError::bad("access.allow harus berupa daftar teks"))?.trim();
        if entry.chars().count() > MAX_ENTRY_CHARS {
            return Err(ApiError::bad(format!("nama model paling panjang {MAX_ENTRY_CHARS} karakter")));
        }
        if !entry.is_empty() && seen.insert(entry.to_lowercase()) {
            allow.push(entry.to_owned());
        }
    }
    // Daftar key yang tidak dibatasi tidak punya arti, sama seperti di 9router.
    Ok((restricted, if restricted { allow } else { Vec::new() }))
}

pub(crate) fn parse_limit(input: &Value) -> Result<Option<KeyLimit>, ApiError> {
    if input.is_null() {
        return Ok(None);
    }
    let limit: KeyLimit = serde_json::from_value(input.clone()).map_err(|e| ApiError::bad(format!("limit: {e}")))?;
    let max = if limit.kind == LimitKind::Tokens { 1e12 } else { 1e6 };
    if !(limit.value > 0.0 && limit.value <= max) {
        return Err(ApiError::bad(format!("batas harus lebih dari 0 dan paling banyak {max}")));
    }
    if limit.kind == LimitKind::Tokens && limit.value.fract() != 0.0 {
        return Err(ApiError::bad("batas token harus bilangan bulat"));
    }
    Ok(Some(limit))
}

pub(crate) fn parse_expiry(input: &Value) -> Result<Option<String>, ApiError> {
    match input {
        Value::Null => Ok(None),
        Value::String(text) if text.is_empty() => Ok(None),
        other => other
            .as_str()
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|at| Some(iso(&at)))
            .ok_or_else(|| ApiError::bad("expiresAt harus tanggal ISO 8601, misalnya 2026-12-31T00:00:00Z")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Combo;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn periods_follow_the_calendar() {
        let now = at("2026-12-24T15:30:00Z"); // Kamis
        let bounds = |reset| period(reset, &now).map(|(a, b)| (iso(&a)[..10].to_owned(), iso(&b)[..10].to_owned()));
        let want = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
        assert_eq!(bounds(LimitReset::Never), None);
        assert_eq!(bounds(LimitReset::Daily), want("2026-12-24", "2026-12-25"));
        assert_eq!(bounds(LimitReset::Weekly), want("2026-12-21", "2026-12-28"));
        assert_eq!(bounds(LimitReset::Monthly), want("2026-12-01", "2027-01-01"));
    }

    #[test]
    fn amounts_read_like_the_dashboard() {
        assert_eq!(amount(LimitKind::Usd, 3.2), "$3.20");
        assert_eq!(amount(LimitKind::Tokens, 1_200_000.0), "1.2M tokens");
        assert_eq!(amount(LimitKind::Tokens, 5_000.0), "5K tokens");
        assert_eq!(amount(LimitKind::Tokens, 12.0), "12 tokens");
    }

    #[test]
    fn bad_input_is_refused() {
        for bad in [
            json!({ "type": "usd", "value": 0, "reset": "daily" }),
            json!({ "type": "usd", "value": 1_000_001, "reset": "daily" }),
            json!({ "type": "tokens", "value": 1.5, "reset": "daily" }),
            json!({ "type": "euro", "value": 5, "reset": "daily" }),
            json!({ "type": "usd", "value": 5, "reset": "hourly" }),
            json!("5"),
        ] {
            assert!(parse_limit(&bad).is_err(), "{bad}");
        }
        assert!(parse_limit(&json!({ "type": "tokens", "value": 500, "reset": "never" })).unwrap().is_some());
        assert!(parse_expiry(&json!("besok")).is_err());
        assert_eq!(parse_expiry(&json!("2027-01-01T07:00:00+07:00")).unwrap().unwrap(), "2027-01-01T00:00:00.000Z");
        assert!(parse_access(&json!({ "restricted": "ya" })).is_err());
        assert!(parse_access(&json!({ "restricted": true, "allow": [1] })).is_err());
        let (_, allow) = parse_access(&json!({ "restricted": true, "allow": [" a/b ", "A/B", ""] })).unwrap();
        assert_eq!(allow, ["a/b"]);
    }

    #[tokio::test]
    async fn every_spelling_of_an_allowed_model_works_and_nothing_else() {
        let mut snap = Snapshot::default();
        snap.combos.push(Combo {
            id: "c".into(),
            name: "Main".into(),
            kind: None,
            models: vec!["openai/gpt-4o".into()],
        });
        snap.aliases.insert("cepat".into(), "cx/gpt-5".into());
        let key = ApiKey {
            access_restricted: true,
            access_allow: vec!["codex/gpt-5".into(), "main".into(), "tavily".into()],
            ..Default::default()
        };
        acting_as(Some(key), async {
            for ok in ["codex/gpt-5", "cx/gpt-5", "cepat", "Main"] {
                assert_eq!(check_model(&snap, ok), Ok(()), "{ok}");
            }
            // `MAIN` bukan nama combo, dan anggota combo tidak ikut diizinkan.
            for no in ["MAIN", "openai/gpt-4o", "codex/gpt-5-mini", ""] {
                assert!(check_model(&snap, no).is_err(), "{no}");
            }
            assert!(check_provider(&snap, "tavily").is_ok());
            assert!(check_provider(&snap, "codex").is_err());
            assert!(check_account(&snap, "codex").is_ok());
            let mut ids = vec!["Main".into(), "codex/gpt-5".into(), "openai/gpt-4o".into()];
            visible(&snap, &mut ids);
            assert_eq!(ids, ["Main", "codex/gpt-5"]);
        })
        .await;
        assert_eq!(check_model(&snap, "openai/gpt-4o"), Ok(()), "tanpa key tidak ada batas");
    }
}
