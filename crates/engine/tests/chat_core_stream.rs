//! Test `chat_core` streaming: fake HttpFetch in-memory → handle_chat_core
//! → output OpenAI chunk (concat SSEOut), verifikasi `[DONE]` + usage.
//! Juga skenario openai-compatible upstream passthrough.

use std::collections::BTreeMap;

use ambis_engine::chat_core::{handle_chat_core, ChatCoreOptions};
use ambis_engine::executor::{Credentials, FetchError, FetchRequest, FetchResponse, HttpFetch};
use ambis_engine::wire::Format;
use serde_json::json;

/// Fake fetch in-memory: mengembalikan body SSE yang sudah diset.
struct FakeFetch {
    status: u16,
    body_text: String,
}

impl HttpFetch for FakeFetch {
    fn fetch(&self, _request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        Ok(FetchResponse {
            status: self.status,
            headers: BTreeMap::new(),
            body_text: self.body_text.clone(),
        })
    }
}

/// SSE Claude text-only (format valid untuk SSEStream claude→openai).
const CLAUDE_SSE: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello from Claude\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n"
);

#[test]
fn streaming_claude_upstream_translates_to_openai_chunks() {
    let body = json!({
        "model": "claude-sonnet-4-5",
        "stream": true,
        "messages": [{ "role": "user", "content": "hi" }]
    });
    let fetch = FakeFetch {
        status: 200,
        body_text: CLAUDE_SSE.to_string(),
    };
    let result = handle_chat_core(ChatCoreOptions {
        body: &body,
        provider: "anthropic",
        model: "claude-sonnet-4-5",
        credentials: Credentials::api_key("sk-test"),
        source_format_override: Some(Format::Openai),
        stream: Some(true),
        fetch: Some(&fetch),
    })
    .expect("handle_chat_core");

    assert!(result.success, "harus success");
    assert_eq!(result.status, 200);
    let lines = result.stream.expect("stream lines");
    let joined: String = lines.join("");
    assert!(
        joined.contains("Hello from Claude"),
        "konten Claude harus sampai: {joined}"
    );
    assert!(
        joined.contains("chat.completion.chunk"),
        "harus OpenAI chunk: {joined}"
    );
    assert!(joined.ends_with("data: [DONE]\n\n"), "tail: {joined}");
    assert!(joined.contains("usage"), "harus ada usage: {joined}");
}

#[test]
fn streaming_openai_compatible_upstream_passthrough() {
    // Provider deepseek format openai; klien openai → passthrough.
    let body = json!({
        "model": "deepseek-v4-pro",
        "stream": true,
        "messages": [{ "role": "user", "content": "hi" }]
    });
    let openai_sse = concat!(
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"deepseek-v4-pro\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"deepseek-v4-pro\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let fetch = FakeFetch {
        status: 200,
        body_text: openai_sse.to_string(),
    };
    let result = handle_chat_core(ChatCoreOptions {
        body: &body,
        provider: "deepseek",
        model: "deepseek-v4-pro",
        credentials: Credentials::api_key("sk-test"),
        source_format_override: Some(Format::Openai),
        stream: Some(true),
        fetch: Some(&fetch),
    })
    .expect("handle_chat_core");
    assert!(result.success, "harus success");
    let joined = result.stream.expect("stream lines").join("");
    assert!(joined.contains("Hello"), "joined: {joined}");
    assert!(joined.ends_with("data: [DONE]\n\n"), "tail: {joined}");
}

#[test]
fn streaming_forced_sse_to_json_when_client_non_stream() {
    // Client minta stream:false tapi upstream mengembalikan SSE (force-streaming).
    // Pakai provider openai-compatible (deepseek) + SSE OpenAI → chat.completion JSON.
    let body = json!({
        "model": "deepseek-v4-pro",
        "stream": false,
        "messages": [{ "role": "user", "content": "hi" }]
    });
    let openai_sse = concat!(
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"deepseek-v4-pro\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"deepseek-v4-pro\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let fetch = FakeFetch {
        status: 200,
        body_text: openai_sse.to_string(),
    };
    let result = handle_chat_core(ChatCoreOptions {
        body: &body,
        provider: "deepseek",
        model: "deepseek-v4-pro",
        credentials: Credentials::api_key("sk-test"),
        source_format_override: Some(Format::Openai),
        stream: Some(false),
        fetch: Some(&fetch),
    })
    .expect("handle_chat_core");
    assert!(result.success, "harus success");
    let body_json = result.body.expect("json body");
    assert_eq!(body_json["object"], json!("chat.completion"));
    assert_eq!(body_json["choices"][0]["message"]["content"], json!("Hello"));
}