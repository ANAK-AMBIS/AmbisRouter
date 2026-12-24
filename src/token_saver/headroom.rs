//! Headroom: kompresi lewat layanan Headroom di komputer ini (`POST {alamat}/v1/compress`).
//!
//! Alamatnya dari setelan `headroomUrl` atau env `HEADROOM_URL`, dan kuncinya, bila perlu, dari
//! env `HEADROOM_API_KEY`. Semua kegagalan (belum terpasang, timeout, respons aneh) membuat body
//! asli dipakai.

use std::time::Duration;

use ambis_engine::wire::Format;
use serde_json::{json, Value};

use crate::outbound;

pub const DEFAULT_URL: &str = "http://localhost:8787";

/// Setelan pengguna, lalu env, lalu alamat bawaan Headroom.
pub fn address(setting: Option<&str>) -> String {
    let env = std::env::var("HEADROOM_URL").ok();
    let clean = |url: &str| Some(url.trim().trim_end_matches('/').to_string()).filter(|url| !url.is_empty());
    setting.and_then(clean).or_else(|| env.as_deref().and_then(clean)).unwrap_or_else(|| DEFAULT_URL.into())
}

/// Kirim `messages` ke Headroom dan ganti dengan hasilnya kalau lebih kecil.
/// Hanya untuk body bergaya OpenAI Chat (`messages[]`), format yang dipahami Headroom.
pub async fn compress(url: &str, body: &Value, source: Format, timeout_ms: u64) -> Option<Value> {
    if !matches!(source, Format::Openai | Format::Ollama) {
        return None;
    }
    let messages = body.get("messages").filter(|m| m.as_array().is_some_and(|a| !a.is_empty()))?;
    let mut request = outbound::client()
        .post(format!("{url}/v1/compress"))
        .timeout(Duration::from_millis(timeout_ms))
        .json(&json!({ "messages": messages, "model": body["model"] }));
    if let Ok(key) = std::env::var("HEADROOM_API_KEY") {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.and_then(|r| r.error_for_status());
    let answer: Value = match response {
        Ok(response) => response.json().await.ok()?,
        Err(error) => {
            tracing::debug!(%error, "Headroom tidak menjawab, body asli dipakai");
            return None;
        }
    };
    merge_response(body, messages, &answer)
}

/// Pasang `messages` hasil Headroom ke body bila valid dan lebih kecil dari aslinya.
fn merge_response(body: &Value, original: &Value, response: &Value) -> Option<Value> {
    let new_messages = response.get("messages")?;
    let list = new_messages.as_array()?;
    if list.is_empty() || !list.iter().all(|m| m.get("role").and_then(Value::as_str).is_some()) {
        return None;
    }
    let before = serde_json::to_string(original).ok()?.len();
    let after = serde_json::to_string(new_messages).ok()?.len();
    if after >= before {
        return None;
    }
    let mut out = body.clone();
    out["messages"] = new_messages.clone();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_wins_over_the_default() {
        assert_eq!(address(Some(" http://127.0.0.1:9000/ ")), "http://127.0.0.1:9000");
    }

    #[test]
    fn merge_takes_smaller_valid_messages() {
        let body = json!({ "model": "m", "messages": [{ "role": "tool", "content": "x".repeat(500) }] });
        let resp = json!({ "messages": [{ "role": "tool", "content": "short" }], "tokens_before": 100, "tokens_after": 5 });
        let out = merge_response(&body, &body["messages"], &resp).unwrap();
        assert_eq!(out["messages"][0]["content"], json!("short"));
        assert_eq!(out["model"], json!("m"));
    }

    #[test]
    fn merge_rejects_bigger_or_broken_responses() {
        let body = json!({ "messages": [{ "role": "user", "content": "hi" }] });
        let bigger = json!({ "messages": [{ "role": "user", "content": "hi there, much longer" }] });
        assert!(merge_response(&body, &body["messages"], &bigger).is_none());
        assert!(merge_response(&body, &body["messages"], &json!({ "messages": [] })).is_none());
        assert!(merge_response(&body, &body["messages"], &json!({ "messages": [{ "content": "" }] })).is_none());
        assert!(merge_response(&body, &body["messages"], &json!({ "error": "x" })).is_none());
    }

    #[tokio::test]
    async fn a_missing_service_leaves_the_body_alone() {
        // Port 9 (discard) di localhost: koneksi ditolak.
        let body = json!({ "model": "m", "messages": [{ "role": "user", "content": "hi" }] });
        assert!(compress("http://127.0.0.1:9", &body, Format::Openai, 500).await.is_none());
    }
}
