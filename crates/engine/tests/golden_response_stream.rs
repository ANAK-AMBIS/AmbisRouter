//! Test emas mesin stream SSE (Fase 4A) — port `stream.js`.
//!
//! Feed baris SSE upstream via `push_chunk` → bandingkan frame output yang
//! di-emit (translate + passthrough). Deterministik, tanpa jaringan.
//!
//! Fixture translate diambil dari referensi `golden-response-stream.test.js`
//! (gemini→openai) dan snapshot-nya. Karena mesin stream menambah buffer usage
//! (`addBufferToUsage`, +2000) pada chunk finish, angka prompt/total di sini
//! = snapshot + 2000.

use std::collections::HashMap;

use ambis_engine::stream::usage::{add_buffer_to_usage, estimate_usage, filter_usage_for_format};
use ambis_engine::stream::{SSEStream, StreamMode, StreamOptions, SSEOut};
use ambis_engine::wire::Format;
use serde_json::{json, Value};

fn f(s: &str) -> Format {
    s.parse().unwrap()
}

/// Parse satu frame SSE output → Value data. `None` untuk sentinel [DONE] dan
/// frame tanpa payload `data:`.
fn sse_value(out: &str) -> Option<Value> {
    let out = out.trim_end_matches('\n');
    if out.contains("data: ") {
        let data = out.rsplit("data: ").next().unwrap_or("").trim();
        if data == "[DONE]" {
            return Some(json!({ "done": true }));
        }
        return serde_json::from_str(data).ok();
    }
    None
}

/// Proses banyak baris SSE translate; tiap baris diberi `\n` supaya lengkap.
fn run_translate(target: &str, source: &str, sse_lines: &[&str]) -> Vec<SSEOut> {
    let mut stream = SSEStream::translate(f(target), f(source));
    let mut out = Vec::new();
    for line in sse_lines {
        out.extend(stream.push_chunk(line.as_bytes()));
        out.extend(stream.push_chunk(b"\n"));
    }
    out.extend(stream.finish());
    out
}

#[test]
fn gemini_to_openai_stream_matches_reference_chunks_with_buffer_usage() {
    let lines = [
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"thinking part\",\"thought\":true}]}}],\"responseId\":\"resp_1\",\"modelVersion\":\"gemini-3-pro\"}",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Answer\"}]}}]}",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"search\",\"args\":{\"q\":\"x\"}}}]}}]}",
        "data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":8,\"candidatesTokenCount\":4,\"thoughtsTokenCount\":2,\"totalTokenCount\":14,\"cachedContentTokenCount\":1}}",
    ];
    let out = run_translate("gemini", "openai", &lines);
    let vals: Vec<Value> = out.iter().filter_map(|s| sse_value(s)).collect();

    // Snapshot referensi: role, reasoning, content, tool_calls, finish. Sengaja beda dari
    // referensi: klien OpenAI selalu menerima `[DONE]`, apa pun provider di belakangnya.
    assert_eq!(vals.len(), 6, "frames: {out:#?}");
    assert_eq!(vals[5], json!({ "done": true }));
    assert_eq!(vals[0]["choices"][0]["delta"]["role"], json!("assistant"));
    assert_eq!(vals[1]["choices"][0]["delta"]["reasoning_content"], json!("thinking part"));
    assert_eq!(vals[2]["choices"][0]["delta"]["content"], json!("Answer"));
    assert_eq!(
        vals[3]["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
        json!("search")
    );
    assert_eq!(vals[3]["choices"][0]["delta"]["tool_calls"][0]["id"], json!("search-0"));

    // Finish chunk + usage (buffer: 8+2000, 14+2000).
    let finish = &vals[4];
    assert_eq!(finish["choices"][0]["finish_reason"], json!("tool_calls"));
    let usage = &finish["usage"];
    assert_eq!(usage["prompt_tokens"], json!(8 + 2000));
    assert_eq!(usage["completion_tokens"], json!(6));
    assert_eq!(usage["total_tokens"], json!(14 + 2000));
    assert_eq!(usage["prompt_tokens_details"]["cached_tokens"], json!(1));
    assert_eq!(usage["completion_tokens_details"]["reasoning_tokens"], json!(2));
}

#[test]
fn translate_accumulates_content_and_thinking() {
    let mut stream = SSEStream::translate(f("gemini"), f("openai"));
    stream.push_chunk(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"think\",\"thought\":true}]}}],\"responseId\":\"resp_x\"}\n");
    stream.push_chunk(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hello\"}]}}]}\n");
    assert_eq!(stream.accumulated_thinking(), "think");
    assert_eq!(stream.accumulated_content(), "Hello");
}

#[test]
fn passthrough_normalizes_and_injects_usage_on_finish() {
    let mut stream = SSEStream::passthrough();
    // Missing object/created → inject; azure field strip; empty tool_calls strip.
    let out = stream.push_chunk(
        b"data: {\"id\":\"chatcmpl-abc12345\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\",\"tool_calls\":[]},\"finish_reason\":null}],\"prompt_filter_results\":{\"x\":1}}\n",
    );
    let v = sse_value(&out[0]).unwrap();
    assert_eq!(v["object"], json!("chat.completion.chunk"));
    assert!(v.get("created").is_some());
    assert!(v.get("prompt_filter_results").is_none());
    let delta = &v["choices"][0]["delta"];
    assert!(delta.get("tool_calls").is_none(), "got {delta:?}");

    // Finish chunk tanpa usage → usage estimasi + buffer di-suntik.
    let out2 = stream.push_chunk(
        b"data: {\"id\":\"chatcmpl-abc12345\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n",
    );
    let v2 = sse_value(&out2[0]).unwrap();
    assert_eq!(v2["choices"][0]["finish_reason"], json!("stop"));
    assert!(v2["usage"].is_object(), "usage harus ada: {v2}");

    // finish() emit sentinel [DONE].
    let fin = stream.finish();
    assert_eq!(fin.last().map(|s| s.as_str()), Some("data: [DONE]\n\n"));
}

#[test]
fn passthrough_rejects_non_json_data_lines() {
    let mut stream = SSEStream::passthrough();
    // Baris data non-JSON (HTML error) dibuang, bukan diforward.
    let out = stream.push_chunk(b"data: <html>error</html>\n");
    assert!(out.is_empty(), "tidak boleh forward garbage: {out:?}");
}

#[test]
fn responses_same_format_passthrough_emits_failure_when_no_terminal() {
    let mut stream = SSEStream::new(StreamOptions {
        mode: StreamMode::Translate,
        target_format: f("openai-responses"),
        source_format: f("openai-responses"),
        ..Default::default()
    });
    // Ditutup tanpa terminal → synthesize response.failed + [DONE].
    let fin = stream.finish();
    let joined = fin.join("");
    assert!(joined.starts_with("event: response.failed\n"), "got {joined}");
    assert!(joined.contains("data: [DONE]\n\n"));
}

#[test]
fn usage_injection_adds_buffer_on_finish_chunk() {
    let mut stream = SSEStream::translate(f("gemini"), f("openai"));
    stream.push_chunk(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"x\"}]}}],\"responseId\":\"r\",\"modelVersion\":\"m\"}\n");
    let out = stream.push_chunk(
        b"data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":10,\"candidatesTokenCount\":5,\"totalTokenCount\":15}}\n",
    );
    let vals: Vec<Value> = out.iter().filter_map(|s| sse_value(s)).collect();
    let last = vals.last().unwrap();
    let usage = &last["usage"];
    assert_eq!(usage["prompt_tokens"], json!(10 + 2000));
    assert_eq!(usage["completion_tokens"], json!(5));
    assert_eq!(usage["total_tokens"], json!(15 + 2000));
}

#[test]
fn split_multibyte_utf8_across_chunks_is_decoded() {
    let mut stream = SSEStream::translate(f("gemini"), f("openai"));
    // "é" = bytes 0xC3 0xA9; pecah di tengah.
    let mut bytes1: Vec<u8> = b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"".to_vec();
    bytes1.push(0xC3);
    let mut bytes2: Vec<u8> = vec![0xA9];
    bytes2.extend_from_slice(b"\"}]}}],\"responseId\":\"r\"}\n");
    let _ = stream.push_chunk(&bytes1);
    let _ = stream.push_chunk(&bytes2);
    assert_eq!(stream.accumulated_content(), "é");
}

#[test]
fn estimate_and_filter_usage_are_format_aware() {
    let body = json!({ "messages": [{ "role": "user", "content": "abcd" }] });
    let est = estimate_usage(Some(&body), 20, &f("claude"));
    let filtered = filter_usage_for_format(est, &f("claude"));
    assert!(filtered.get("input_tokens").is_some(), "claude input_tokens: {filtered}");
    assert!(filtered.get("prompt_tokens").is_none());

    let est = estimate_usage(Some(&body), 20, &f("openai"));
    let filtered = filter_usage_for_format(est, &f("openai"));
    assert!(filtered.get("prompt_tokens").is_some());
}

#[test]
fn reference_usage_constants_match() {
    assert_eq!(ambis_engine::stream::usage::BUFFER_TOKENS, 2000);
    let buffered = add_buffer_to_usage(json!({ "prompt_tokens": 3, "completion_tokens": 4 }));
    assert_eq!(buffered["prompt_tokens"], json!(2003));
    assert_eq!(buffered["total_tokens"], json!(2007));
}

#[allow(dead_code)]
fn _tool_name_map() -> HashMap<String, String> {
    HashMap::new()
}