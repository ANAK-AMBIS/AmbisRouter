//! Test emas translator claude→openai stream (Fase 4 golden-response-stream).
//!
//! Feed event Claude API SSE → `translate_frame(Claude, Openai)` per frame,
//! kumpulkan chunk OpenAI → bandingkan JSON-ekivalen dgn snapshot referensi
//! `golden-response-stream.test.js` (`text + thinking + tool_use + usage + finish`).
//! Deterministik tanpa jaringan (`created=0`, id dari message.id).

use ambis_engine::translator::{StreamState, Translator};
use ambis_engine::wire::Format;
use serde_json::{json, Value};

fn f(s: &str) -> Format {
    s.parse().unwrap()
}

/// Jalankan urutan event via translate_frame, gomong semua chunk OpenAI yang keluar.
fn run_events(events: &[Value]) -> Vec<Value> {
    let translator = Translator::builtin();
    let mut state = StreamState::default();
    let mut out = Vec::new();
    for ev in events {
        if let Some(chunks) = translator.translate_frame(f("claude"), f("openai"), &mut state, ev) {
            out.extend(chunks);
        }
    }
    out
}

#[test]
fn claude_to_openai_matches_reference_snapshot() {
    let events = [
        json!({ "type": "message_start", "message": { "id": "msg_1", "model": "claude-opus-4-6" } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "let me think" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text" } }),
        json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Hello" } }),
        json!({ "type": "content_block_stop", "index": 1 }),
        json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "tu_1", "name": "get_weather" } }),
        json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"city\":\"NYC\"}" } }),
        json!({ "type": "content_block_stop", "index": 2 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 3 } }),
        json!({ "type": "message_stop" }),
    ];

    let chunks = run_events(&events);

    let expected: Vec<Value> = vec![
        // message_start → role assistant
        json!({
            "choices": [{ "delta": { "role": "assistant" }, "finish_reason": null, "index": 0 }],
            "created": 0, "id": "chatcmpl-msg_1", "model": "claude-opus-4-6", "object": "chat.completion.chunk"
        }),
        // thinking_delta → reasoning_content
        json!({
            "choices": [{ "delta": { "reasoning_content": "let me think" }, "finish_reason": null, "index": 0 }],
            "created": 0, "id": "chatcmpl-msg_1", "model": "claude-opus-4-6", "object": "chat.completion.chunk"
        }),
        // text_delta → content
        json!({
            "choices": [{ "delta": { "content": "Hello" }, "finish_reason": null, "index": 0 }],
            "created": 0, "id": "chatcmpl-msg_1", "model": "claude-opus-4-6", "object": "chat.completion.chunk"
        }),
        // tool_use start → tool_call (name + empty arguments)
        json!({
            "choices": [{
                "delta": { "tool_calls": [{ "function": { "arguments": "", "name": "get_weather" }, "id": "tu_1", "index": 0, "type": "function" }] },
                "finish_reason": null, "index": 0
            }],
            "created": 0, "id": "chatcmpl-msg_1", "model": "claude-opus-4-6", "object": "chat.completion.chunk"
        }),
        // input_json_delta → tool_call arguments
        json!({
            "choices": [{
                "delta": { "tool_calls": [{ "function": { "arguments": "{\"city\":\"NYC\"}" }, "id": "tu_1", "index": 0 }] },
                "finish_reason": null, "index": 0
            }],
            "created": 0, "id": "chatcmpl-msg_1", "model": "claude-opus-4-6", "object": "chat.completion.chunk"
        }),
        // message_delta (stop_reason + usage) → finish chunk + usage
        json!({
            "choices": [{ "delta": {}, "finish_reason": "tool_calls", "index": 0 }],
            "created": 0, "id": "chatcmpl-msg_1", "model": "claude-opus-4-6", "object": "chat.completion.chunk",
            "usage": {
                "completion_tokens": 5,
                "prompt_tokens": 13,
                "prompt_tokens_details": { "cached_tokens": 3 },
                "total_tokens": 18
            }
        }),
    ];

    assert_eq!(chunks.len(), expected.len(), "chunks: {chunks:#?}");
    for (i, (got, exp)) in chunks.iter().zip(expected.iter()).enumerate() {
        assert_eq!(got, exp, "chunk[{i}] mismatch:\n got: {got:#?}\n exp: {exp:#?}");
    }
}

#[test]
fn message_stop_without_delta_finish_emits_stop() {
    // text-only, finish_reason tidak datang di message_delta → message_stop.
    let events = [
        json!({ "type": "message_start", "message": { "id": "msg_2", "model": "claude-3" } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Hi" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_stop" }),
    ];
    let chunks = run_events(&events);
    assert_eq!(chunks.len(), 3);
    // role, content, finish(stop)
    assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(chunks[1]["choices"][0]["delta"]["content"], "Hi");
    assert_eq!(chunks[2]["choices"][0]["finish_reason"], "stop");
}

#[test]
fn refusal_surfaces_explanation_as_content() {
    let events = [
        json!({ "type": "message_start", "message": { "id": "msg_3", "model": "claude-3" } }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "refusal", "stop_details": { "explanation": "blocked by policy" } } }),
        json!({ "type": "message_stop" }),
    ];
    let chunks = run_events(&events);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[1]["choices"][0]["delta"]["content"], "blocked by policy");
    assert_eq!(chunks[2]["choices"][0]["finish_reason"], "content_filter");
}

#[test]
fn multiple_tool_calls_use_incrementing_index() {
    let events = [
        json!({ "type": "message_start", "message": { "id": "msg_4", "model": "claude-3" } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "tu_a", "name": "f1" } }),
        json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "tu_b", "name": "f2" } }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
        json!({ "type": "message_stop" }),
    ];
    let chunks = run_events(&events);
    assert_eq!(chunks[1]["choices"][0]["delta"]["tool_calls"][0]["index"], 0);
    assert_eq!(chunks[2]["choices"][0]["delta"]["tool_calls"][0]["index"], 1);
    assert_eq!(chunks[3]["choices"][0]["finish_reason"], "tool_calls");
}

#[test]
fn builtin_translator_has_claude_openai_pair() {
    let translator = Translator::builtin();
    assert!(translator.has(f("claude"), f("openai")));
    assert!(translator.has(f("openai"), f("claude")));
}