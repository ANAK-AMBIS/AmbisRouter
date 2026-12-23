//! Test `chat_core`: extract_usage_from_response (4 format) + canonicalize_usage.
//! Konstantan dari `open-sse/handlers/chatCore/requestDetail.js` dan `utils/usageTracking.js`.

use ambis_engine::chat_core::{canonicalize_usage, extract_usage_from_response};
use ambis_engine::stream::canonicalize_usage as stream_canonicalize;
use serde_json::json;

#[test]
fn claude_usage_input_output_and_cache() {
    let body = json!({
        "usage": {
            "input_tokens": 10,
            "output_tokens": 5,
            "cache_read_input_tokens": 7,
            "cache_creation_input_tokens": 3,
        }
    });
    let u = extract_usage_from_response(&body).expect("claude usage");
    assert_eq!(u["prompt_tokens"], json!(10));
    assert_eq!(u["completion_tokens"], json!(5));
    assert_eq!(u["cache_read_input_tokens"], json!(7));
    assert_eq!(u["cache_creation_input_tokens"], json!(3));
}

#[test]
fn openai_responses_usage_input_tokens() {
    let body = json!({
        "usage": {
            "input_tokens": 20,
            "output_tokens": 8,
            "input_tokens_details": { "cached_tokens": 4 },
        }
    });
    let u = extract_usage_from_response(&body).expect("openai responses usage");
    assert_eq!(u["prompt_tokens"], json!(20));
    assert_eq!(u["completion_tokens"], json!(8));
    assert_eq!(u["cached_tokens"], json!(4));
}

#[test]
fn openai_chat_usage_prompt_tokens() {
    let body = json!({
        "usage": {
            "prompt_tokens": 33,
            "completion_tokens": 12,
            "prompt_tokens_details": { "cached_tokens": 5 },
            "completion_tokens_details": { "reasoning_tokens": 2 },
        }
    });
    let u = extract_usage_from_response(&body).expect("openai chat usage");
    assert_eq!(u["prompt_tokens"], json!(33));
    assert_eq!(u["completion_tokens"], json!(12));
    assert_eq!(u["cached_tokens"], json!(5));
    assert_eq!(u["reasoning_tokens"], json!(2));
}

#[test]
fn gemini_usage_top_level_and_wrapped() {
    let meta = json!({
        "promptTokenCount": 14,
        "candidatesTokenCount": 6,
        "cachedContentTokenCount": 2,
        "thoughtsTokenCount": 1,
    });
    // Top-level.
    let top = extract_usage_from_response(&json!({ "usageMetadata": meta })).expect("gemini top");
    assert_eq!(top["prompt_tokens"], json!(14));
    assert_eq!(top["completion_tokens"], json!(6));
    assert_eq!(top["cached_tokens"], json!(2));
    assert_eq!(top["reasoning_tokens"], json!(1));
    // Wrapped di response (Antigravity/gemini-cli).
    let wrapped = extract_usage_from_response(&json!({ "response": { "usageMetadata": meta } })).expect("gemini wrapped");
    assert_eq!(wrapped["prompt_tokens"], json!(14));
}

#[test]
fn ollama_usage_done_counts() {
    let body = json!({
        "done": true,
        "prompt_eval_count": 9,
        "eval_count": 4,
        "prompt_eval_cached_count": 3,
    });
    let u = extract_usage_from_response(&body).expect("ollama usage");
    assert_eq!(u["prompt_tokens"], json!(9));
    assert_eq!(u["completion_tokens"], json!(4));
    assert_eq!(u["total_tokens"], json!(13));
    assert_eq!(u["cached_tokens"], json!(3));
}

#[test]
fn usage_returns_none_for_non_object_or_empty() {
    assert!(extract_usage_from_response(&json!({})).is_none());
    assert!(extract_usage_from_response(&json!(null)).is_none());
    assert!(extract_usage_from_response(&json!([1, 2])).is_none());
    assert!(extract_usage_from_response(&json!({ "done": true })).is_none());
}

#[test]
fn canonicalize_claude_folds_cache_into_prompt() {
    let u = json!({
        "prompt_tokens": 100,
        "completion_tokens": 50,
        "cache_read_input_tokens": 20,
        "cache_creation_input_tokens": 5,
    });
    let c = canonicalize_usage(&u).expect("canonical");
    assert_eq!(c["prompt_tokens"], json!(125));
    assert_eq!(c["cached_tokens"], json!(20));
    assert_eq!(c["cache_creation_input_tokens"], json!(5));
    assert_eq!(c["total_tokens"], json!(175));
}

#[test]
fn canonicalize_openai_passes_through_cached_tokens() {
    let u = json!({
        "prompt_tokens": 100,
        "completion_tokens": 50,
        "cached_tokens": 20,
    });
    let c = canonicalize_usage(&u).expect("canonical");
    assert_eq!(c["prompt_tokens"], json!(100));
    assert_eq!(c["cached_tokens"], json!(20));
    // Idempotent: menjalankan ulang tidak melipat cache dua kali.
    let again = canonicalize_usage(&c).expect("canonical idempotent");
    assert_eq!(again["prompt_tokens"], json!(100));
    assert_eq!(again["cached_tokens"], json!(20));
}

#[test]
fn canonicalize_is_idempotent_across_chat_core_and_stream() {
    let u = json!({
        "prompt_tokens": 5,
        "completion_tokens": 2,
        "cached_tokens": 1,
    });
    // Kedua jalur memakai implementasi sama (chat_core re-export stream::canonicalize_usage).
    assert_eq!(canonicalize_usage(&u), stream_canonicalize(&u));
}

#[test]
fn canonicalize_returns_none_for_non_object() {
    assert!(canonicalize_usage(&json!(null)).is_none());
    assert!(canonicalize_usage(&json!([1])).is_none());
    assert!(canonicalize_usage(&json!("x")).is_none());
}