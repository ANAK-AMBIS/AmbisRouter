//! Token usage tracking — port `open-sse/utils/usageTracking.js`.
//!
//! Fungsi murni: extract/normalize/merge/estimate/filter token usage. Semua angka
//! (buffer, estimasi per format) PERSIS referensi. `COLORS`/`logUsage` kosmetik
//! console + DB persistence tidak diport — mesin stream hanya butuh ekstraksi dan
//! penyuntikan usage ke frame.

use serde_json::{json, Map, Value};

/// `BUFFER_TOKENS` — buffer token untuk cegah error context.
pub const BUFFER_TOKENS: u64 = 2000;

/// Konstanta token field yang berarti valid (`hasValidUsage`).
const VALID_TOKEN_FIELDS: &[&str] = &[
    // OpenAI
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
    // Claude
    "input_tokens",
    "output_tokens",
    // Gemini
    "promptTokenCount",
    "candidatesTokenCount",
];

/// `hasValidUsage` — valid bila minimal satu field token bernilai angka > 0.
pub fn has_valid_usage(usage: Option<&Value>) -> bool {
    let Some(usage) = usage else { return false };
    if !usage.is_object() {
        return false;
    }
    VALID_TOKEN_FIELDS
        .iter()
        .any(|field| usage.get(*field).and_then(Value::as_f64).is_some_and(|v| v > 0.0))
}

/// `normalizeUsage` — salin field token angka + nested details, buang invalid.
/// Mengembalikan `null` bila hasil kosong (referensi mengembalikan `null`).
fn normalize_usage(usage: &Value) -> Option<Value> {
    if !usage.is_object() {
        return None;
    }
    let mut out = Map::new();
    let assign = |out: &mut Map<String, Value>, key: &str, value: &Value| {
        match value {
            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    if f.is_finite() {
                        out.insert(key.to_string(), token_number(f));
                    }
                }
            }
            Value::Null => {}
            _ => {}
        }
    };
    assign(&mut out, "prompt_tokens", &usage["prompt_tokens"]);
    assign(&mut out, "completion_tokens", &usage["completion_tokens"]);
    assign(&mut out, "total_tokens", &usage["total_tokens"]);
    assign(&mut out, "cache_read_input_tokens", &usage["cache_read_input_tokens"]);
    assign(&mut out, "cache_creation_input_tokens", &usage["cache_creation_input_tokens"]);
    assign(&mut out, "cached_tokens", &usage["cached_tokens"]);
    assign(&mut out, "reasoning_tokens", &usage["reasoning_tokens"]);

    // Preserve nested details objects for OpenAI forwarding.
    if usage["prompt_tokens_details"].is_object() {
        out.insert("prompt_tokens_details".to_string(), usage["prompt_tokens_details"].clone());
    }
    if usage["completion_tokens_details"].is_object() {
        out.insert("completion_tokens_details".to_string(), usage["completion_tokens_details"].clone());
    }

    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

/// `extractUsage` — ekstrak usage dari chunk format apa pun.
pub fn extract_usage(chunk: &Value) -> Option<Value> {
    if !chunk.is_object() {
        return None;
    }

    // Claude message_start: input + cache. message_delta: output. Caller MERGE.
    if chunk["type"].as_str() == Some("message_start")
        && chunk["message"]["usage"].is_object()
    {
        let u = &chunk["message"]["usage"];
        return normalize_usage(&json!({
            "prompt_tokens": u["input_tokens"].as_u64().unwrap_or(0),
            "completion_tokens": u["output_tokens"].as_u64().unwrap_or(0),
            "cache_read_input_tokens": u["cache_read_input_tokens"],
            "cache_creation_input_tokens": u["cache_creation_input_tokens"],
        }));
    }

    // Claude message_delta.
    if chunk["type"].as_str() == Some("message_delta") && chunk["usage"].is_object() {
        let u = &chunk["usage"];
        return normalize_usage(&json!({
            "prompt_tokens": u["input_tokens"].as_u64().unwrap_or(0),
            "completion_tokens": u["output_tokens"].as_u64().unwrap_or(0),
            "cache_read_input_tokens": u["cache_read_input_tokens"],
            "cache_creation_input_tokens": u["cache_creation_input_tokens"],
        }));
    }

    // OpenAI Responses: response.completed / response.done.
    let t = chunk["type"].as_str();
    if matches!(t, Some("response.completed" | "response.done" | "response.incomplete"))
        && chunk["response"]["usage"].is_object()
    {
        let usage = &chunk["response"]["usage"];
        let cached = usage["input_tokens_details"]["cached_tokens"].as_u64();
        let prompt = usage["input_tokens"].as_u64().or_else(|| usage["prompt_tokens"].as_u64()).unwrap_or(0);
        let completion = usage["output_tokens"].as_u64().or_else(|| usage["completion_tokens"].as_u64()).unwrap_or(0);
        let reasoning = usage["output_tokens_details"]["reasoning_tokens"].as_u64();
        let mut obj = json!({
            "prompt_tokens": prompt,
            "completion_tokens": completion,
        });
        if let Some(c) = cached {
            obj["cached_tokens"] = json!(c);
            obj["prompt_tokens_details"] = json!({ "cached_tokens": c });
        }
        if let Some(r) = reasoning {
            obj["reasoning_tokens"] = json!(r);
        }
        return normalize_usage(&obj);
    }

    // OpenAI format (juga DeepSeek: prompt_cache_hit_tokens).
    if chunk["usage"].is_object() && chunk["usage"]["prompt_tokens"].is_number() {
        let u = &chunk["usage"];
        let cached = u["prompt_tokens_details"]["cached_tokens"].clone();
        let cached = if cached.is_null() {
            u.get("prompt_cache_hit_tokens").cloned().unwrap_or(Value::Null)
        } else {
            cached
        };
        return normalize_usage(&json!({
            "prompt_tokens": u["prompt_tokens"],
            "completion_tokens": u["completion_tokens"].as_u64().unwrap_or(0),
            "cached_tokens": cached,
            "reasoning_tokens": u["completion_tokens_details"]["reasoning_tokens"].clone(),
            "prompt_tokens_details": u["prompt_tokens_details"].clone(),
            "completion_tokens_details": u["completion_tokens_details"].clone(),
        }));
    }

    // Gemini (Antigravity wraps usageMetadata inside response).
    let usage_meta = chunk.get("usageMetadata").or_else(|| chunk.get("response").and_then(|r| r.get("usageMetadata")));
    if let Some(meta) = usage_meta {
        if meta.is_object() {
            return normalize_usage(&json!({
                "prompt_tokens": meta["promptTokenCount"].as_u64().unwrap_or(0),
                "completion_tokens": meta["candidatesTokenCount"].as_u64().unwrap_or(0),
                "total_tokens": meta["totalTokenCount"],
                "cached_tokens": meta["cachedContentTokenCount"],
                "reasoning_tokens": meta["thoughtsTokenCount"],
            }));
        }
    }

    // Ollama NDJSON raw.
    if chunk["done"].as_bool() == Some(true) && chunk["prompt_eval_count"].is_number() {
        let prompt = chunk["prompt_eval_count"].as_u64().unwrap_or(0);
        let completion = chunk["eval_count"].as_u64().unwrap_or(0);
        return normalize_usage(&json!({
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt + completion,
            "cached_tokens": chunk["prompt_eval_cached_count"].as_u64().unwrap_or(0),
        }));
    }

    None
}

/// `mergeUsage` — max-merge dua usage per field; nested details diambil terbaru.
pub fn merge_usage(prev: Option<Value>, next: Option<Value>) -> Option<Value> {
    let prev = match prev {
        None => return next,
        Some(p) => p,
    };
    let next = match next {
        None => return Some(prev),
        Some(n) => n,
    };
    let mut merged = match prev {
        Value::Object(m) => m,
        _ => return Some(Value::Object(Map::new())),
    };
    if let Value::Object(next_map) = &next {
        for (k, v) in next_map {
            if v.is_number() {
                if let Some(f) = v.as_f64() {
                    if f.is_finite() {
                        let cur = merged.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                        merged.insert(k.clone(), token_number(cur.max(f)));
                    }
                }
            } else if v.is_object() {
                // Nested details objects: take latest.
                merged.insert(k.clone(), v.clone());
            }
        }
    }
    Some(Value::Object(merged))
}

/// Angka token sebagai integer JSON bila bulat (`125`, bukan `125.0`).
fn token_number(f: f64) -> Value {
    if f.fract() == 0.0 && f >= 0.0 && f <= u64::MAX as f64 {
        json!(f as u64)
    } else {
        json!(f)
    }
}

/// `canonicalizeUsage` dari `open-sse/utils/usageTracking.js` — kanonikalkan ke
/// SATU konvensi penyimpanan/biaya: prompt_tokens INKLUSIF cache read + cache
/// creation; cached_tokens = bagian cache-read; cache_creation_input_tokens =
/// bagian cache-write. Idempoten: output memakai cached_tokens (bukan
/// cache_read_input_tokens), sehingga menjalankan ulang memakai passthrough.
pub fn canonicalize_usage(usage: &Value) -> Option<Value> {
    if !usage.is_object() {
        return None;
    }
    let num = |v: &Value| -> f64 {
        match v.as_f64() {
            Some(f) if f.is_finite() => f,
            _ => 0.0,
        }
    };
    let completion = num(&usage["completion_tokens"])
        .max(num(&usage["output_tokens"]));
    let reasoning = num(&usage["reasoning_tokens"]);
    // Fallback ke nested prompt_tokens_details.cache_creation_tokens.
    let cache_creation = num(&usage["cache_creation_input_tokens"])
        .max(num(&usage["prompt_tokens_details"]["cache_creation_tokens"]));
    let mut prompt = num(&usage["prompt_tokens"]).max(num(&usage["input_tokens"]));
    let cached;

    // Claude path: prompt meng-eksklusi cache; cache_read/cache_creation terpisah.
    if usage.get("cached_tokens").is_none()
        && (usage.get("cache_read_input_tokens").is_some()
            || usage.get("cache_creation_input_tokens").is_some())
    {
        cached = num(&usage["cache_read_input_tokens"]);
        prompt = prompt + cached + cache_creation;
    } else {
        // OpenAI/Gemini path (atau input sudah kanonik).
        cached = num(&usage["cached_tokens"])
            .max(num(&usage["prompt_tokens_details"]["cached_tokens"]));
    }

    let mut result = serde_json::Map::new();
    result.insert("prompt_tokens".into(), token_number(prompt));
    result.insert("completion_tokens".into(), token_number(completion));
    result.insert("total_tokens".into(), token_number(prompt + completion));
    result.insert("cached_tokens".into(), token_number(cached));
    result.insert("cache_creation_input_tokens".into(), token_number(cache_creation));
    if reasoning > 0.0 {
        result.insert("reasoning_tokens".into(), token_number(reasoning));
    }
    Some(serde_json::Value::Object(result))
}

/// `addBufferToUsage` — tambah buffer token ke field input/prompt + total.
pub fn add_buffer_to_usage(usage: Value) -> Value {
    let mut result = match usage {
        Value::Object(m) => m,
        other => return other,
    };

    // Tambah buffer ke field angka bila ada.
    let bump = |result: &mut Map<String, Value>, key: &str| {
        if let Some(v) = result.get_mut(key) {
            if let Some(n) = v.as_u64() {
                *v = json!(n + BUFFER_TOKENS);
            }
        }
    };
    // Claude.
    bump(&mut result, "input_tokens");
    // OpenAI.
    bump(&mut result, "prompt_tokens");
    // total_tokens, atau hitung bila belum ada.
    if result.get("total_tokens").map(|v| v.is_u64()).unwrap_or(false) {
        bump(&mut result, "total_tokens");
    } else if result.get("prompt_tokens").map(Value::is_number).unwrap_or(false)
        && result.get("completion_tokens").map(Value::is_number).unwrap_or(false)
    {
        let prompt = result["prompt_tokens"].as_u64().unwrap_or(0);
        let completion = result["completion_tokens"].as_u64().unwrap_or(0);
        result.insert("total_tokens".to_string(), json!(prompt + completion));
    }
    Value::Object(result)
}

/// `filterUsageForFormat` — ambil field yang diizinkan untuk format target.
pub fn filter_usage_for_format(usage: Value, target_format: &crate::wire::Format) -> Value {
    if !usage.is_object() {
        return usage;
    }
    use crate::wire::Format;
    let fields: &[&str] = match target_format {
        Format::Claude => &[
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
            "estimated",
        ],
        Format::Gemini | Format::GeminiCli | Format::Antigravity | Format::Vertex => &[
            "promptTokenCount",
            "candidatesTokenCount",
            "totalTokenCount",
            "cachedContentTokenCount",
            "thoughtsTokenCount",
            "estimated",
        ],
        Format::OpenaiResponses => &[
            "input_tokens",
            "output_tokens",
            "input_tokens_details",
            "output_tokens_details",
            "estimated",
        ],
        // OpenAI default (openai, codex, kiro, dll).
        _ => &[
            "prompt_tokens",
            "completion_tokens",
            "total_tokens",
            "cached_tokens",
            "reasoning_tokens",
            "prompt_tokens_details",
            "completion_tokens_details",
            "estimated",
        ],
    };
    let mut out = Map::new();
    if let Value::Object(map) = &usage {
        for field in fields {
            if let Some(v) = map.get(*field) {
                out.insert((*field).to_string(), v.clone());
            }
        }
    }
    Value::Object(out)
}

/// `estimateInputTokens` — ~4 char per token dari body JSON.
pub fn estimate_input_tokens(body: Option<&Value>) -> u64 {
    let Some(body) = body else { return 0 };
    if !body.is_object() {
        return 0;
    }
    match serde_json::to_string(body) {
        Ok(s) => (s.len() as f64 / 4.0).ceil() as u64,
        Err(_) => 0,
    }
}

/// `estimateOutputTokens` — floor(length/4), min 1.
pub fn estimate_output_tokens(content_length: usize) -> u64 {
    if content_length == 0 {
        return 0;
    }
    ((content_length / 4) as u64).max(1)
}

/// `formatUsage` — bentuk usage untuk target format + buffer.
fn format_usage(input_tokens: u64, output_tokens: u64, target_format: &crate::wire::Format) -> Value {
    use crate::wire::Format;
    if *target_format == Format::Claude {
        add_buffer_to_usage(json!({
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "estimated": true,
        }))
    } else {
        add_buffer_to_usage(json!({
            "prompt_tokens": input_tokens,
            "completion_tokens": output_tokens,
            "total_tokens": input_tokens + output_tokens,
            "estimated": true,
        }))
    }
}

/// `estimateUsage` — estimasi penuh saat provider tidak kirim usage.
pub fn estimate_usage(
    body: Option<&Value>,
    content_length: usize,
    target_format: &crate::wire::Format,
) -> Value {
    format_usage(
        estimate_input_tokens(body),
        estimate_output_tokens(content_length),
        target_format,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(s: &str) -> crate::wire::Format {
        s.parse().unwrap()
    }

    #[test]
    fn add_buffer_updates_prompt_and_total() {
        let u = add_buffer_to_usage(json!({ "prompt_tokens": 10, "completion_tokens": 5 }));
        assert_eq!(u["prompt_tokens"], json!(10 + 2000));
        assert_eq!(u["completion_tokens"], json!(5));
        assert_eq!(u["total_tokens"], json!(10 + 2000 + 5));
    }

    #[test]
    fn add_buffer_claude_input() {
        let u = add_buffer_to_usage(json!({ "input_tokens": 3, "output_tokens": 4 }));
        assert_eq!(u["input_tokens"], json!(3 + 2000));
        assert_eq!(u["output_tokens"], json!(4));
    }

    #[test]
    fn has_valid_usage_requires_positive_token() {
        assert!(has_valid_usage(Some(&json!({ "prompt_tokens": 5 }))));
        assert!(!has_valid_usage(Some(&json!({ "prompt_tokens": 0 }))));
        assert!(!has_valid_usage(Some(&json!({}))));
        assert!(!has_valid_usage(None));
    }

    #[test]
    fn estimate_usage_counts_chars_over_4() {
        let u = estimate_usage(Some(&json!({ "messages": [{ "role": "user", "content": "hello world" }] })), 40, &f("openai"));
        assert!(u["estimated"] == json!(true));
        assert!(u["prompt_tokens"].as_u64().unwrap() >= 3);
        assert!(u["completion_tokens"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn filter_keeps_only_allowed_fields() {
        let u = filter_usage_for_format(
            json!({ "prompt_tokens": 1, "cached_tokens": 2, "bogus": 9, "estimated": true }),
            &f("openai"),
        );
        assert!(u.get("bogus").is_none());
        assert_eq!(u["prompt_tokens"], json!(1));
        assert_eq!(u["cached_tokens"], json!(2));
    }
}