//! Test `chat_core` non-streaming translate: openai↔claude, openai→responses,
//! ollama→openai. Bandingkan struktur JSON.

use ambis_engine::chat_core::non_streaming::translate_non_streaming_response;
use ambis_engine::chat_core::response_translate::{
    chat_completion_to_responses, extract_reasoning_text, ollama_body_to_openai,
};
use ambis_engine::wire::Format;
use serde_json::json;

fn no_custom() -> std::collections::HashSet<String> {
    std::collections::HashSet::new()
}

#[test]
fn openai_to_claude_non_stream_body() {
    let body = json!({
        "id": "chatcmpl-123",
        "model": "gpt-4o",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "Hello there",
                "reasoning_content": "thinking step",
                "tool_calls": [{
                    "id": "call_1",
                    "function": { "name": "get_weather", "arguments": "{\"city\":\"Jakarta\"}" }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
    });
    let out = translate_non_streaming_response(&body, Format::Openai, Format::Claude, &no_custom());
    assert_eq!(out["type"], json!("message"));
    assert_eq!(out["role"], json!("assistant"));
    assert_eq!(out["stop_reason"], json!("tool_use"));
    let blocks = out["content"].as_array().expect("content array");
    // thinking + text + tool_use
    assert_eq!(blocks[0]["type"], json!("thinking"));
    assert_eq!(blocks[0]["thinking"], json!("thinking step"));
    assert_eq!(blocks[1]["type"], json!("text"));
    assert_eq!(blocks[1]["text"], json!("Hello there"));
    assert_eq!(blocks[2]["type"], json!("tool_use"));
    assert_eq!(blocks[2]["name"], json!("get_weather"));
    assert_eq!(blocks[2]["input"]["city"], json!("Jakarta"));
    assert_eq!(out["usage"]["input_tokens"], json!(10));
    assert_eq!(out["usage"]["output_tokens"], json!(5));
}

#[test]
fn openai_to_claude_passthrough_when_same_format() {
    let body = json!({ "type": "message", "content": [] });
    let out = translate_non_streaming_response(&body, Format::Claude, Format::Claude, &no_custom());
    assert_eq!(out, body);
}

#[test]
fn claude_to_openai_non_stream_body() {
    let body = json!({
        "id": "msg_abc",
        "model": "claude-sonnet",
        "content": [
            { "type": "thinking", "thinking": "reason here" },
            { "type": "text", "text": "Result text" }
        ],
        "stop_reason": "end_turn",
        "usage": { "input_tokens": 8, "output_tokens": 3 }
    });
    let out = translate_non_streaming_response(&body, Format::Claude, Format::Openai, &no_custom());
    assert_eq!(out["object"], json!("chat.completion"));
    let msg = &out["choices"][0]["message"];
    assert_eq!(msg["content"], json!("Result text"));
    assert_eq!(msg["reasoning_content"], json!("reason here"));
    assert_eq!(out["choices"][0]["finish_reason"], json!("stop"));
    assert_eq!(out["usage"]["prompt_tokens"], json!(8));
    assert_eq!(out["usage"]["completion_tokens"], json!(3));
}

#[test]
fn chat_completion_to_responses_shape() {
    let body = json!({
        "id": "chatcmpl-1",
        "model": "gpt-4o",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "answer",
                "reasoning_content": "think"
            },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 4, "completion_tokens": 2 }
    });
    let out = chat_completion_to_responses(&body, &no_custom());
    assert_eq!(out["object"], json!("response"));
    let output = out["output"].as_array().expect("output array");
    assert_eq!(output[0]["type"], json!("reasoning"));
    assert_eq!(output[0]["summary"][0]["text"], json!("think"));
    assert_eq!(output[1]["type"], json!("message"));
    assert_eq!(output[1]["content"][0]["text"], json!("answer"));
    assert_eq!(output[1]["content"][0]["type"], json!("output_text"));
    assert_eq!(out["usage"]["input_tokens"], json!(4));
    assert_eq!(out["usage"]["output_tokens"], json!(2));
}

#[test]
fn ollama_body_to_openai_shape() {
    let body = json!({
        "model": "llama3",
        "message": {
            "role": "assistant",
            "content": "hi",
            "thinking": "hmm"
        },
        "done": true,
        "done_reason": "stop",
        "prompt_eval_count": 7,
        "eval_count": 3
    });
    let out = ollama_body_to_openai(&body);
    assert_eq!(out["object"], json!("chat.completion"));
    assert_eq!(out["model"], json!("llama3"));
    assert_eq!(out["choices"][0]["message"]["content"], json!("hi"));
    assert_eq!(out["choices"][0]["message"]["reasoning_content"], json!("hmm"));
    assert_eq!(out["choices"][0]["finish_reason"], json!("stop"));
    assert_eq!(out["usage"]["prompt_tokens"], json!(7));
    assert_eq!(out["usage"]["completion_tokens"], json!(3));
    assert_eq!(out["usage"]["total_tokens"], json!(10));
}

#[test]
fn ollama_body_to_openai_via_non_stream_dispatch() {
    let body = json!({
        "model": "m",
        "message": { "role": "assistant", "content": "ok" },
        "done": true,
        "prompt_eval_count": 2,
        "eval_count": 1
    });
    let out = translate_non_streaming_response(&body, Format::Ollama, Format::Openai, &no_custom());
    assert_eq!(out["object"], json!("chat.completion"));
    assert_eq!(out["choices"][0]["message"]["content"], json!("ok"));
}

#[test]
fn extract_reasoning_text_aliases() {
    assert_eq!(extract_reasoning_text(&json!({ "reasoning_content": "a" })), "a");
    assert_eq!(extract_reasoning_text(&json!({ "reasoning": "b" })), "b");
    assert_eq!(
        extract_reasoning_text(&json!({ "reasoning_details": [{ "text": "c" }, { "content": "d" }] })),
        "cd"
    );
    assert_eq!(extract_reasoning_text(&json!({})), "");
}

#[test]
fn claude_to_responses_goes_through_the_openai_hub() {
    let body = json!({
        "id": "msg_1", "model": "claude-x", "type": "message",
        "content": [
            { "type": "text", "text": "ok" },
            { "type": "tool_use", "id": "t1", "name": "f", "input": { "a": 1 } },
            { "type": "tool_use", "id": "t2", "name": "apply_patch", "input": { "input": "*** Begin" } }
        ],
        "stop_reason": "tool_use",
        "usage": { "input_tokens": 5, "cache_read_input_tokens": 100, "output_tokens": 2 }
    });
    let custom = std::collections::HashSet::from(["apply_patch".to_string()]);
    let out = translate_non_streaming_response(&body, Format::Claude, Format::OpenaiResponses, &custom);
    assert_eq!(out["object"], json!("response"));
    assert_eq!(out["status"], json!("completed"));
    assert_eq!(out["output"][1]["type"], json!("function_call"));
    assert_eq!(out["output"][1]["arguments"], json!("{\"a\":1}"));
    assert_eq!(out["output"][2]["type"], json!("custom_tool_call"));
    assert_eq!(out["output"][2]["input"], json!("*** Begin"));
    // Token cache Claude dihitung sebagai input, seperti konvensi OpenAI.
    assert_eq!(out["usage"]["input_tokens"], json!(105));
    assert_eq!(out["usage"]["input_tokens_details"]["cached_tokens"], json!(100));
}

#[test]
fn responses_to_claude_maps_tools_and_length() {
    let body = json!({
        "id": "resp_1", "model": "gpt-x", "status": "incomplete",
        "incomplete_details": { "reason": "max_output_tokens" },
        "output": [
            { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "hm" }] },
            { "type": "message", "content": [{ "type": "output_text", "text": "potong" }] }
        ],
        "usage": { "input_tokens": 3, "output_tokens": 4 }
    });
    let out = translate_non_streaming_response(&body, Format::OpenaiResponses, Format::Claude, &no_custom());
    assert_eq!(out["stop_reason"], json!("max_tokens"));
    assert_eq!(out["content"][0]["thinking"], json!("hm"));
    assert_eq!(out["content"][1]["text"], json!("potong"));
    assert_eq!(out["usage"]["output_tokens"], json!(4));
}
