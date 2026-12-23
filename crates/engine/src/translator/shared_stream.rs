//! Helper streaming bersama: chunk OpenAI, pemetaan usage, finish reason.
//!
//! Port ringkas dari `concerns/chunk.js`, `concerns/usage.js`,
//! `concerns/finishReason.js`, `concerns/toolCall.js`, dan
//! `concerns/reasoning.js` — hanya bagian yang dipakai translator yang diport.

use serde_json::{json, Value};

use super::shared::first_present;

/// Bangun OpenAI `chat.completion.chunk`. Pemanggil yang menyediakan
/// id/created/model supaya tiap translator mempertahankan semantik id-nya
/// (tanpa `Date.now()` di translator).
pub fn build_chunk(meta: &Value, delta: Value, finish_reason: Option<&str>) -> Value {
    let mut chunk = json!({
        "id": meta.get("id").cloned().unwrap_or(Value::Null),
        "object": "chat.completion.chunk",
        "created": meta.get("created").cloned().unwrap_or(Value::Null),
        "model": meta.get("model").cloned().unwrap_or(Value::Null),
        "choices": [ { "index": 0, "delta": delta, "finish_reason": finish_reason.map(Value::from).unwrap_or(Value::Null) } ],
    });
    if chunk["id"].is_null() {
        chunk["id"] = json!("");
    }
    chunk
}

fn num(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Ekstraktor usage per provider → argumen `build_usage`.
/// `claude`/`gemini` melipat cache+reasoning ke prompt/completion, provider
/// lain tidak — semantik per provider dipertahankan persis.
fn usage_extractor(raw: &Value, kind: &str) -> Option<UsageArgs> {
    if !raw.is_object() {
        return None;
    }
    let n = |key: &str| num(raw.get(key));
    match kind {
        "claude" => {
            let input = n("input_tokens");
            let output = n("output_tokens");
            let cache_read = n("cache_read_input_tokens");
            let cache_create = n("cache_creation_input_tokens");
            let prompt = input + cache_read + cache_create;
            Some(UsageArgs {
                prompt_tokens: prompt,
                completion_tokens: output,
                total_tokens: prompt + output,
                cached_tokens: cache_read,
                cache_creation_tokens: cache_create,
                reasoning_tokens: 0.0,
            })
        }
        "gemini" => {
            let cached = n("cachedContentTokenCount");
            let prompt = n("promptTokenCount");
            let thoughts = n("thoughtsTokenCount");
            let total = n("totalTokenCount");
            let mut candidates = n("candidatesTokenCount");
            // Fallback: turunkan candidates dari total saat upstream tidak mengirimnya.
            if candidates == 0.0 && total > 0.0 {
                candidates = (total - prompt - thoughts).max(0.0);
            }
            Some(UsageArgs {
                prompt_tokens: prompt,
                completion_tokens: candidates + thoughts,
                total_tokens: total,
                cached_tokens: cached,
                cache_creation_tokens: 0.0,
                reasoning_tokens: thoughts,
            })
        }
        "kiro" => {
            let input = n("inputTokens");
            let output = n("outputTokens");
            // ponytail: Amazon Q (Kiro upstream) belum mengekspos field cache,
            // tapi bentuk event bisa bertambah — terima semua alias agar cost
            // tracking tetap jalan tanpa pass kedua.
            let cached = n("cache_read_input_tokens")
                .max(n("cachedTokens"))
                .max(n("cached_tokens"));
            let cache_creation = n("cache_creation_input_tokens");
            Some(UsageArgs {
                prompt_tokens: input,
                completion_tokens: output,
                total_tokens: input + output,
                cached_tokens: cached,
                cache_creation_tokens: cache_creation,
                reasoning_tokens: 0.0,
            })
        }
        "ollama" => {
            let input = n("prompt_eval_count");
            let output = n("eval_count");
            // prompt_eval_cached_count adalah subset cache-read dari
            // prompt_eval_count (Ollama melaporkan token prompt cache-INCLUSIVE,
            // selaras OpenAI/Gemini).
            Some(UsageArgs {
                prompt_tokens: input,
                completion_tokens: output,
                total_tokens: input + output,
                cached_tokens: n("prompt_eval_cached_count"),
                cache_creation_tokens: 0.0,
                reasoning_tokens: 0.0,
            })
        }
        "commandcode" => {
            let input = n("inputTokens");
            let output = n("outputTokens");
            let total = match raw.get("totalTokens") {
                Some(v) if v.is_number() => num(Some(v)),
                _ => input + output,
            };
            Some(UsageArgs {
                prompt_tokens: input,
                completion_tokens: output,
                total_tokens: total,
                cached_tokens: 0.0,
                cache_creation_tokens: 0.0,
                reasoning_tokens: 0.0,
            })
        }
        _ => None,
    }
}

struct UsageArgs {
    prompt_tokens: f64,
    completion_tokens: f64,
    total_tokens: f64,
    cached_tokens: f64,
    cache_creation_tokens: f64,
    reasoning_tokens: f64,
}

fn usage_number(args: &UsageArgs, key: &str) -> Value {
    let value = match key {
        "prompt" => args.prompt_tokens,
        "completion" => args.completion_tokens,
        "total" => args.total_tokens,
        "cached" => args.cached_tokens,
        "cache_creation" => args.cache_creation_tokens,
        "reasoning" => args.reasoning_tokens,
        _ => 0.0,
    };
    if value.fract() == 0.0 && value.abs() < i64::MAX as f64 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// Bangun object usage OpenAI. Detail hanya ditambahkan bila > 0.
fn build_usage(args: &UsageArgs) -> Value {
    let mut usage = json!({
        "prompt_tokens": usage_number(args, "prompt"),
        "completion_tokens": usage_number(args, "completion"),
        "total_tokens": usage_number(args, "total"),
    });
    if args.cached_tokens > 0.0 || args.cache_creation_tokens > 0.0 {
        let mut details = json!({});
        if args.cached_tokens > 0.0 {
            details["cached_tokens"] = usage_number(args, "cached");
        }
        if args.cache_creation_tokens > 0.0 {
            details["cache_creation_tokens"] = usage_number(args, "cache_creation");
        }
        usage["prompt_tokens_details"] = details;
    }
    if args.reasoning_tokens > 0.0 {
        usage["completion_tokens_details"] = json!({ "reasoning_tokens": usage_number(args, "reasoning") });
    }
    usage
}

/// Objek usage provider-native → usage OpenAI. `None` bila jenis tak dikenal.
pub fn to_openai_usage(raw: &Value, kind: &str) -> Option<Value> {
    usage_extractor(raw, kind).map(|args| build_usage(&args))
}

/// finish/stop reason upstream → `finish_reason` OpenAI. Jalur default
/// (`kro`/`ollama`): `tool_calls`/`length`, selain itu `stop`.
pub fn to_openai_finish(reason: &str, format: &str) -> String {
    match format {
        "claude" => match reason {
            "end_turn" | "stop_sequence" => "stop".into(),
            "max_tokens" => "length".into(),
            "tool_use" => "tool_calls".into(),
            // Refusal adalah turn terblokir, bukan stop bersih: dengan mapping
            // default klien OpenAI melihat "stop" + pesan kosong dan tidak bisa
            // membedakannya dari jawaban sungguhan.
            "refusal" => "content_filter".into(),
            _ => "stop".into(),
        },
        "commandcode" => match reason {
            "stop" => "stop".into(),
            "length" => "length".into(),
            "tool-calls" | "tool_use" => "tool_calls".into(),
            "content-filter" => "content_filter".into(),
            "error" => "stop".into(),
            _ => {
                if reason.is_empty() {
                    "stop".into()
                } else {
                    reason.to_string()
                }
            }
        },
        "gemini" => match reason.to_uppercase().as_str() {
            "STOP" => "stop".into(),
            "MAX_TOKENS" => "length".into(),
            "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" => "content_filter".into(),
            _ => "stop".into(),
        },
        "kiro" | "ollama" => match reason {
            "tool_calls" | "tool_use" => "tool_calls".into(),
            "length" | "max_tokens" => "length".into(),
            _ => "stop".into(),
        },
        _ => {
            if reason.is_empty() {
                "stop".into()
            } else {
                reason.to_string()
            }
        }
    }
}

/// `finish_reason` OpenAI → stop reason upstream (saat ini hanya Claude yang
/// butuh mapping; format lain lewat apa adanya).
pub fn from_openai_finish(reason: &str, format: &str) -> String {
    match format {
        "claude" => match reason {
            "stop" => "end_turn".into(),
            "length" => "max_tokens".into(),
            "tool_calls" => "tool_use".into(),
            "content_filter" => "refusal".into(),
            _ => "end_turn".into(),
        },
        _ => reason.to_string(),
    }
}

/// Id tool_call cadangan saat provider tidak mengirim id (tanpa `Date.now()`:
/// translator harus deterministik — timestamp dari pemanggil).
pub fn fallback_tool_call_id(seed: u64, index: Option<usize>) -> String {
    match index {
        Some(i) => format!("call_{i}_{seed}"),
        None => format!("call_{seed}"),
    }
}

/// Delta reasoning OpenAI (`reasoning_content`) dengan role opsional.
pub fn reasoning_delta(text: &str, with_role: bool) -> Value {
    if with_role {
        json!({ "role": "assistant", "reasoning_content": text })
    } else {
        json!({ "reasoning_content": text })
    }
}

/// Baca field usage fleksibel: `cache_read_input_tokens` atau
/// `prompt_tokens_details.cached_tokens`, dst. (dua bentuk ejaan dipakai
/// executor Kiro dan passthrough).
pub fn usage_cache_fields(usage: &Value) -> (Option<f64>, Option<f64>) {
    let detail = |key: &str, alt: &str| -> Option<f64> {
        let direct = usage.get(key).and_then(|v| v.as_f64());
        let nested = usage
            .get("prompt_tokens_details")
            .and_then(|d| d.get(alt))
            .and_then(|v| v.as_f64());
        direct.or(nested)
    };
    let cache_read = detail("cache_read_input_tokens", "cached_tokens");
    let cache_creation = detail("cache_creation_input_tokens", "cache_creation_tokens");
    (cache_read, cache_creation)
}

/// Ambil `delta` pertama dari chunk OpenAI (`choices[0].delta`).
pub fn openai_delta(chunk: &Value) -> Option<&Value> {
    chunk.get("choices")?.get(0)?.get("delta")
}

/// Ambil field pertama yang ada menurut urutan alias.
pub fn field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    first_present(value, keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_math_follows_reference() {
        // kiro: tanpa cache fields.
        let usage = to_openai_usage(&json!({ "inputTokens": 10, "outputTokens": 5 }), "kiro").unwrap();
        assert_eq!(usage, json!({ "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }));

        // claude: cache dilipat ke prompt.
        let usage = to_openai_usage(
            &json!({ "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 4, "cache_creation_input_tokens": 2 }),
            "claude",
        )
        .unwrap();
        assert_eq!(usage["prompt_tokens"], json!(16));
        assert_eq!(usage["prompt_tokens_details"], json!({ "cached_tokens": 4, "cache_creation_tokens": 2 }));

        // ollama: prompt_eval_count + eval_count + cached subset.
        let usage = to_openai_usage(
            &json!({ "prompt_eval_count": 12, "eval_count": 7, "prompt_eval_cached_count": 3 }),
            "ollama",
        )
        .unwrap();
        assert_eq!(usage, json!({ "prompt_tokens": 12, "completion_tokens": 7, "total_tokens": 19, "prompt_tokens_details": { "cached_tokens": 3 } }));

        // gemini: candidates fallback dari total (9 - 4 - 2 = 3) + thoughts 2 = 5.
        let usage = to_openai_usage(
            &json!({ "promptTokenCount": 4, "totalTokenCount": 9, "thoughtsTokenCount": 2 }),
            "gemini",
        )
        .unwrap();
        assert_eq!(usage["completion_tokens"], json!(5));
    }

    #[test]
    fn finish_reason_maps() {
        assert_eq!(to_openai_finish("tool_use", "kiro"), "tool_calls");
        assert_eq!(to_openai_finish("max_tokens", "ollama"), "length");
        assert_eq!(to_openai_finish("apa-aja", "kiro"), "stop");
        assert_eq!(from_openai_finish("tool_calls", "claude"), "tool_use");
        assert_eq!(from_openai_finish("apa-aja", "ollama"), "apa-aja");
    }

    #[test]
    fn chunk_shape_is_openai() {
        let meta = json!({ "id": "x", "created": 1, "model": "m" });
        let chunk = build_chunk(&meta, json!({ "content": "hi" }), None);
        assert_eq!(chunk["object"], json!("chat.completion.chunk"));
        assert_eq!(chunk["choices"][0]["delta"]["content"], json!("hi"));
        assert!(chunk["choices"][0]["finish_reason"].is_null());
    }
}
