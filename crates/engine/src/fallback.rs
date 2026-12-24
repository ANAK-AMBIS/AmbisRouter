//! Apa arti sebuah kegagalan bagi akun yang dipakai — port `config/errorConfig.js` dan
//! `services/accountFallback.js`.

use std::time::Duration;

use chrono::{DateTime, Datelike, TimeZone, Utc};
use serde_json::Value;

/// Batas atas jeda yang dilaporkan provider; Codex bisa menyebut 5–6 jam.
pub const MAX_REPORTED: Duration = Duration::from_secs(30 * 60);
const TRANSIENT: Duration = Duration::from_secs(30);
const LONG: Duration = Duration::from_secs(2 * 60);
const SHORT: Duration = Duration::from_secs(5);
const RESTRICTED: Duration = Duration::from_secs(2 * 60 * 60);
const BACKOFF_BASE: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(5 * 60);
const BACKOFF_LEVELS: u32 = 15;

/// Akun perlu diistirahatkan dan akun lain layak dicoba.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rest {
    pub cooldown: Duration,
    /// Tingkat backoff berikutnya; `None` untuk jeda tetap.
    pub level: Option<u32>,
    /// Berlaku untuk semua model akun ini, bukan hanya model yang gagal.
    pub whole_account: bool,
}

enum Pause {
    Fixed(Duration),
    Backoff,
    Restricted,
}

/// Teks di pesan error menang atas status. Urutannya penting.
const TEXT_RULES: &[(&str, &str, Pause)] = &[
    ("codex", "model is not supported when using codex with a chatgpt account", Pause::Fixed(MAX_REPORTED)),
    ("", "account restricted (11140)", Pause::Restricted),
    ("", "restricted due to unusual activity", Pause::Restricted),
    ("codebuddy-intl", "request illegal", Pause::Backoff),
    ("codebuddy-intl", "conversation id missing", Pause::Backoff),
    // Satu klaster model NVIDIA sedang sakit; key-nya tetap sehat untuk model lain.
    ("nvidia", "degraded", Pause::Fixed(Duration::from_secs(15 * 60))),
    ("", "no credentials", Pause::Fixed(LONG)),
    ("", "request not allowed", Pause::Fixed(SHORT)),
    ("", "improperly formed request", Pause::Fixed(LONG)),
    ("", "rate limit", Pause::Backoff),
    ("", "too many requests", Pause::Backoff),
    // Groq melaporkan kuota token per menit sebagai 413.
    ("", "rate_limit_exceeded", Pause::Backoff),
    ("", "tokens per minute", Pause::Backoff),
    ("", "requests per minute", Pause::Backoff),
    ("", "exceeded your current quota", Pause::Backoff),
    ("", "quota exceeded", Pause::Backoff),
    ("", "insufficient credit", Pause::Backoff),
    ("", "credit balance is too low", Pause::Backoff),
    ("", "capacity", Pause::Backoff),
    ("", "overloaded", Pause::Backoff),
];

/// `None` berarti request-nya yang ditolak: akunnya sehat, dan akun lain akan menolak juga.
pub fn classify(
    provider: &str,
    status: u16,
    message: &str,
    retry_after: Option<Duration>,
    level: u32,
) -> Option<Rest> {
    // 501 berasal dari gateway sendiri: provider ini belum didukung.
    if status == 501 {
        return None;
    }
    let message = message.to_lowercase();
    if provider == "github"
        && status == 402
        && message.contains("you've reached your additional usage limit for your plan")
    {
        return Some(Rest { cooldown: until_next_month(Utc::now()), level: Some(0), whole_account: true });
    }
    let rule = TEXT_RULES
        .iter()
        .find(|(only, text, _)| (only.is_empty() || *only == provider) && message.contains(text))
        .map(|(_, _, pause)| pause);
    let backoff = |level: u32| {
        let next = (level + 1).min(BACKOFF_LEVELS);
        (BACKOFF_BASE.saturating_mul(1 << (next - 1)).min(BACKOFF_MAX), Some(next))
    };
    let (cooldown, level) = match rule {
        Some(Pause::Restricted) => {
            return Some(Rest { cooldown: RESTRICTED, level: None, whole_account: true });
        }
        Some(Pause::Fixed(wait)) => (*wait, None),
        Some(Pause::Backoff) => backoff(level),
        None => match status {
            401..=404 => (LONG, None),
            429 => backoff(level),
            400..=499 if status != 408 => return None,
            _ => (TRANSIENT, None),
        },
    };
    // Waktu pulih yang disebut provider lebih tepat daripada tebakan.
    let (cooldown, level) = match retry_after {
        Some(wait) if !wait.is_zero() => (wait.min(MAX_REPORTED), Some(0)),
        _ => (cooldown, level),
    };
    Some(Rest { cooldown, level, whole_account: false })
}

/// `Retry-After`: detik, tanggal HTTP, atau ISO 8601.
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<f64>() {
        return Duration::try_from_secs_f64(seconds).ok();
    }
    let at = DateTime::parse_from_rfc2822(value).or_else(|_| DateTime::parse_from_rfc3339(value)).ok()?;
    (at.with_timezone(&Utc) - Utc::now()).to_std().ok()
}

/// Waktu pulih yang hanya ada di badan error: Codex (`resets_in_seconds`, `resets_at`) dan
/// Google (`retryDelay`). Hasilnya detik, seperti header `Retry-After`.
pub fn retry_after_in_body(body: &Value) -> Option<String> {
    let error = &body["error"];
    let seconds = error["resets_in_seconds"]
        .as_i64()
        .or_else(|| Some(error["resets_at"].as_i64()? - Utc::now().timestamp()))
        .or_else(|| {
            let delay = error["details"].as_array()?.iter().find_map(|d| d["retryDelay"].as_str())?;
            Some(delay.trim_end_matches('s').parse::<f64>().ok()?.ceil() as i64)
        })?;
    (seconds > 0).then(|| seconds.to_string())
}

fn until_next_month(now: DateTime<Utc>) -> Duration {
    let (year, month) = if now.month() == 12 { (now.year() + 1, 1) } else { (now.year(), now.month() + 1) };
    let next = Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0).single();
    next.and_then(|at| (at - now).to_std().ok()).unwrap_or(RESTRICTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wait(provider: &str, status: u16, message: &str) -> Option<u64> {
        classify(provider, status, message, None, 0).map(|r| r.cooldown.as_secs())
    }

    #[test]
    fn a_bad_request_is_not_the_accounts_fault() {
        assert_eq!(wait("openai", 400, "context_length_exceeded"), None);
        assert_eq!(wait("openai", 422, "unknown field"), None);
        assert_eq!(wait("kiro", 501, "belum didukung"), None);
        assert_eq!(wait("openai", 400, "Rate limit reached"), Some(2));
    }

    #[test]
    fn status_and_text_decide_the_pause() {
        assert_eq!(wait("openai", 401, ""), Some(120));
        assert_eq!(wait("openai", 503, ""), Some(30));
        assert_eq!(wait("openai", 408, ""), Some(30));
        assert_eq!(wait("codebuddy-intl", 403, "request illegal"), Some(2));
        assert_eq!(wait("codebuddy-cn", 403, "request illegal"), Some(120));
        let restricted = classify("workbuddy", 403, "account restricted (11140): request illegal", None, 0).unwrap();
        assert_eq!((restricted.cooldown, restricted.whole_account), (RESTRICTED, true));
        assert!(classify("github", 402, "You've reached your additional usage limit for your plan", None, 0)
            .is_some_and(|r| r.whole_account));
    }

    #[test]
    fn repeated_limits_wait_longer_up_to_five_minutes() {
        let mut level = 0;
        let mut waits = Vec::new();
        for _ in 0..10 {
            let rest = classify("openai", 429, "", None, level).unwrap();
            level = rest.level.unwrap();
            waits.push(rest.cooldown.as_secs());
        }
        assert_eq!(waits, [2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
        let last = classify("openai", 429, "", None, 99).unwrap();
        assert_eq!((last.cooldown, last.level), (BACKOFF_MAX, Some(15)));
    }

    #[test]
    fn the_providers_own_reset_time_wins_but_is_capped() {
        let rest = |s| classify("codex", 429, "", parse_retry_after(s), 4).unwrap();
        assert_eq!((rest("17").cooldown.as_secs(), rest("17").level), (17, Some(0)));
        assert_eq!(rest("20000").cooldown, MAX_REPORTED);
        assert_eq!(rest("0").cooldown.as_secs(), 32);
        let date = (Utc::now() + chrono::Duration::seconds(60)).to_rfc2822();
        assert!((55..=60).contains(&rest(&date).cooldown.as_secs()));
        assert_eq!(parse_retry_after("besok"), None);
        assert_eq!(parse_retry_after("-3"), None);
    }

    #[test]
    fn reset_time_hidden_in_the_body_is_found() {
        let at = Utc::now().timestamp() + 90;
        assert_eq!(retry_after_in_body(&json!({ "error": { "resets_in_seconds": 42 } })).as_deref(), Some("42"));
        assert!(matches!(
            retry_after_in_body(&json!({ "error": { "resets_at": at } })).as_deref(),
            Some("89" | "90")
        ));
        let google = json!({ "error": { "details": [{ "@type": "x" }, { "retryDelay": "33.4s" }] } });
        assert_eq!(retry_after_in_body(&google).as_deref(), Some("34"));
        assert_eq!(retry_after_in_body(&json!({ "error": "teks" })), None);
    }

    #[test]
    fn quota_wording_wins_over_the_status_code() {
        let groq = classify("groq", 413, "Limit 6000 tokens per minute: rate_limit_exceeded", None, 2).unwrap();
        assert_eq!(groq.level, Some(3));
        assert!(classify("groq", 413, "body too large", None, 0).is_none());
        assert!(classify("gemini", 503, "You exceeded your current quota", None, 0).unwrap().level.is_some());
        let sick = classify("nvidia", 400, "Function is DEGRADED", None, 0).unwrap();
        assert_eq!((sick.cooldown.as_secs(), sick.whole_account), (900, false));
        assert!(classify("openai", 400, "degraded", None, 0).is_none());
    }

    #[test]
    fn a_monthly_limit_ends_on_the_first() {
        let now = Utc.with_ymd_and_hms(2026, 12, 31, 23, 0, 0).unwrap();
        assert_eq!(until_next_month(now).as_secs(), 3600);
    }
}
