//! Request detail + usage — port `open-sse/handlers/chatCore/requestDetail.js` (Fase 4C-A).
//!
//! Murni (tanpa DB): `extract_usage_from_response`, `build_request_detail`,
//! `format_done_line`, `save_usage_stats` mengembalikan struct [`UsageStats`].
//! DB persistence ditunda Fase 6.

use serde_json::{json, Map, Value};

pub use crate::stream::canonicalize_usage;

/// `OPTIONAL_PARAMS` dari `open-sse/handlers/chatCore/requestDetail.js`.
const OPTIONAL_PARAMS: &[&str] = &[
    "temperature",
    "top_p",
    "top_k",
    "max_tokens",
    "max_completion_tokens",
    "thinking",
    "reasoning",
    "enable_thinking",
    "presence_penalty",
    "frequency_penalty",
    "seed",
    "stop",
    "tools",
    "tool_choice",
    "response_format",
    "prediction",
    "store",
    "metadata",
    "n",
    "logprobs",
    "top_logprobs",
    "logit_bias",
    "user",
    "parallel_tool_calls",
];

/// `extractRequestConfig(body, stream)` — messages/model/stream + optional params.
pub fn extract_request_config(body: &Value, stream: bool) -> Value {
    let mut config = Map::new();
    config.insert(
        "messages".into(),
        body.get("messages").cloned().unwrap_or_else(|| json!([])),
    );
    config.insert(
        "model".into(),
        body.get("model").cloned().unwrap_or_else(|| json!(null)),
    );
    config.insert("stream".into(), json!(stream));
    if let Some(obj) = body.as_object() {
        for param in OPTIONAL_PARAMS {
            if let Some(v) = obj.get(*param) {
                if !v.is_null() {
                    config.insert((*param).to_string(), v.clone());
                }
            }
        }
    }
    Value::Object(config)
}

/// `extractUsageFromResponse(responseBody)` — port EMPAT cabang.
pub fn extract_usage_from_response(response_body: &Value) -> Option<Value> {
    if !response_body.is_object() {
        return None;
    }

    // Claude / OpenAI Responses (input_tokens + output_tokens).
    if let Some(usage) = response_body.get("usage") {
        if usage.get("input_tokens").is_some() {
            return Some(json!({
                "prompt_tokens": usage["input_tokens"].as_u64().unwrap_or(0),
                "completion_tokens": usage["output_tokens"].as_u64().unwrap_or(0),
                "cached_tokens": usage.get("cached_tokens")
                    .cloned()
                    .unwrap_or_else(|| usage.get("input_tokens_details").map(|d| d["cached_tokens"].clone()).unwrap_or(json!(null))),
                "cache_read_input_tokens": usage.get("cache_read_input_tokens").cloned().unwrap_or(json!(null)),
                "cache_creation_input_tokens": usage.get("cache_creation_input_tokens").cloned().unwrap_or(json!(null)),
            }));
        }

        // OpenAI format.
        if usage.get("prompt_tokens").is_some() {
            return Some(json!({
                "prompt_tokens": usage["prompt_tokens"].as_u64().unwrap_or(0),
                "completion_tokens": usage["completion_tokens"].as_u64().unwrap_or(0),
                "cached_tokens": usage.get("cached_tokens")
                    .cloned()
                    .unwrap_or_else(|| usage.get("prompt_tokens_details").map(|d| d["cached_tokens"].clone()).unwrap_or(json!(null))),
                "reasoning_tokens": usage.get("completion_tokens_details")
                    .and_then(|d| d.get("reasoning_tokens"))
                    .cloned()
                    .unwrap_or(json!(null)),
            }));
        }
    }

    // Gemini (wrapped dalam response bila Antigravity/gemini-cli).
    let usage_metadata = response_body
        .get("usageMetadata")
        .or_else(|| response_body.get("response").and_then(|r| r.get("usageMetadata")));
    if let Some(meta) = usage_metadata {
        if meta.is_object() {
            return Some(json!({
                "prompt_tokens": meta["promptTokenCount"].as_u64().unwrap_or(0),
                "completion_tokens": meta["candidatesTokenCount"].as_u64().unwrap_or(0),
                "cached_tokens": meta["cachedContentTokenCount"].as_u64().unwrap_or(0),
                "reasoning_tokens": meta["thoughtsTokenCount"].as_u64().unwrap_or(0),
            }));
        }
    }

    // Ollama: done:true dengan prompt_eval_count/eval_count di top level.
    if response_body.get("done").and_then(serde_json::Value::as_bool) == Some(true)
        && (response_body.get("prompt_eval_count").is_some() || response_body.get("eval_count").is_some())
    {
        let prompt = response_body["prompt_eval_count"].as_u64().unwrap_or(0);
        let completion = response_body["eval_count"].as_u64().unwrap_or(0);
        return Some(json!({
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt + completion,
            "cached_tokens": response_body["prompt_eval_cached_count"].as_u64().unwrap_or(0),
        }));
    }

    None
}

/// `buildRequestDetail(base, overrides)` — gabung map base + overrides.
pub fn build_request_detail(base: Value, overrides: Value) -> Value {
    let mut result = match base {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if let Value::Object(ov) = overrides {
        for (k, v) in ov {
            result.insert(k, v);
        }
    }
    Value::Object(result)
}

/// `formatDoneLine({usage, latency})` — ringkasan "done".
pub fn format_done_line(usage: Option<&Value>, latency_total_ms: u64, latency_ttft_ms: Option<u64>) -> String {
    let u = usage.cloned().unwrap_or_else(|| json!({}));
    let in_tok = u.get("prompt_tokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let out_tok = u.get("completion_tokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read = u.get("cache_read_input_tokens")
        .or_else(|| u.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_create = u.get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut in_str = format!("IN {in_tok}");
    if cache_read > 0 || cache_create > 0 {
        let mut parts = Vec::new();
        if cache_read > 0 {
            parts.push(format!("↻{cache_read}"));
        }
        if cache_create > 0 {
            parts.push(format!("+{cache_create}"));
        }
        in_str += &format!(" (CACHE {})", parts.join(" "));
    }
    let ttft_str = match latency_ttft_ms {
        Some(ttft) if ttft > 0 => format!(" · TTFT {ttft}ms"),
        _ => String::new(),
    };
    format!("DONE {latency_total_ms}ms{ttft_str} · {in_str} · OUT {out_tok}")
}

/// `saveUsageStats` — struct MURNI (DB ditunda Fase 6).
#[derive(Debug, Clone)]
pub struct UsageStats {
    pub provider: String,
    pub model: String,
    /// Token kanonik (prompt_tokens cache-inclusive).
    pub tokens: Option<Value>,
    pub connection_id: Option<String>,
    pub api_key: Option<String>,
    pub endpoint: Option<String>,
    pub label: String,
}

/// `saveUsageStats` — normalisasi + kanonikalisasi token jadi [`UsageStats`].
/// Mengembalikan `None` bila tidak ada token atau semuanya nol (padanan early return).
pub fn save_usage_stats(
    provider: &str,
    model: &str,
    tokens: Option<Value>,
    connection_id: Option<String>,
    api_key: Option<String>,
    endpoint: Option<String>,
) -> Option<UsageStats> {
    let tokens = tokens?;
    if !tokens.is_object() {
        return None;
    }
    let in_tokens = tokens.get("input_tokens")
        .or_else(|| tokens.get("prompt_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let out_tokens = tokens.get("output_tokens")
        .or_else(|| tokens.get("completion_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if in_tokens == 0 && out_tokens == 0 {
        return None;
    }
    // Kanonikalkan ke satu konvensi penyimpanan (prompt_tokens cache-inclusive).
    let normalized = canonicalize_usage(&tokens).unwrap_or_else(|| {
        json!({
            "prompt_tokens": tokens.get("prompt_tokens").or_else(|| tokens.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0),
            "completion_tokens": tokens.get("completion_tokens").or_else(|| tokens.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0),
        })
    });
    Some(UsageStats {
        provider: provider.to_string(),
        model: model.to_string(),
        tokens: Some(normalized),
        connection_id,
        api_key,
        endpoint,
        label: "USAGE".to_string(),
    })
}

/// `RequestDetail` — bentuk murni `buildRequestDetail` (subset).
#[derive(Debug, Clone)]
pub struct RequestDetail {
    pub provider: String,
    pub model: String,
    pub connection_id: Option<String>,
    pub latency_total_ms: u64,
    pub latency_ttft_ms: u64,
    pub tokens: Value,
    pub request: Value,
    pub provider_request: Option<Value>,
    pub provider_response: Option<Value>,
    pub response: Value,
    pub status: String,
    pub endpoint: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_request_config_keeps_only_optional_params() {
        let body = json!({
            "messages": [{"role": "user", "content": "hi"}],
            "model": "m",
            "temperature": 0.7,
            "bogus": 1,
            "tools": [],
        });
        let cfg = extract_request_config(&body, true);
        assert_eq!(cfg["model"], json!("m"));
        assert_eq!(cfg["stream"], json!(true));
        assert_eq!(cfg["temperature"], json!(0.7));
        assert!(cfg.get("bogus").is_none());
        assert!(cfg.get("tools").is_some());
    }
}