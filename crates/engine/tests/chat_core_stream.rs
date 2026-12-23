//! `handle_chat_core` lewat jaringan sungguhan: server tiruan di 127.0.0.1 menjawab seperti
//! provider, lalu yang diperiksa adalah apa yang ia terima dan apa yang sampai ke klien.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ambis_engine::chat_core::{
    handle_chat_core, ChatConnection, ChatError, ChatReply, ChatRequest, StreamEnd,
};
use ambis_engine::transport::ProxyRoute;
use ambis_engine::wire::Format;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Satu jawaban server tiruan. `cut` memutus koneksi sebelum body selesai.
struct Reply {
    status: u16,
    content_type: &'static str,
    body: String,
    cut: bool,
}

fn sse(events: &[Value]) -> Reply {
    let body = events
        .iter()
        .map(|e| match e["type"].as_str() {
            Some(name) => format!("event: {name}\ndata: {e}\n\n"),
            None => format!("data: {e}\n\n"),
        })
        .collect();
    Reply { status: 200, content_type: "text/event-stream", body, cut: false }
}

fn json_reply(status: u16, body: Value) -> Reply {
    Reply { status, content_type: "application/json", body: body.to_string(), cut: false }
}

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<(String, Value)>>>);

impl Seen {
    fn head(&self, i: usize) -> String {
        self.0.lock().unwrap()[i].0.to_ascii_lowercase()
    }
    fn body(&self, i: usize) -> Value {
        self.0.lock().unwrap()[i].1.clone()
    }
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

/// Menjawab request ke-n dengan balasan ke-n.
async fn upstream(replies: Vec<Reply>) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let log = seen.clone();
    tokio::spawn(async move {
        for reply in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            let (head, body) = loop {
                let n = socket.read(&mut buf).await.unwrap();
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                let length: usize = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
                    .unwrap_or(0);
                if body.len() >= length {
                    break (head.to_string(), body.to_string());
                }
            };
            log.0.lock().unwrap().push((head, serde_json::from_str(&body).unwrap_or(Value::Null)));
            let length = reply.body.len() + if reply.cut { 100 } else { 0 };
            let head = format!(
                "HTTP/1.1 {} X\r\ncontent-type: {}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n",
                reply.status, reply.content_type
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(reply.body.as_bytes()).await.unwrap();
            socket.shutdown().await.ok();
        }
    });
    (base, seen)
}

struct Call<'a> {
    provider: &'a str,
    base: String,
    client: Format,
    body: Value,
    user_agent: &'a str,
    retry: bool,
}

impl Call<'_> {
    fn new(provider: &str, base: String, client: Format, body: Value) -> Call<'_> {
        Call { provider, base, client, body, user_agent: "tes", retry: false }
    }

    async fn run(self) -> Result<ChatReply, ChatError> {
        let connection = ChatConnection {
            data: json!({ "apiKey": "sk-tes" }),
            base_url: Some(self.base),
            format: None,
        };
        let headers = BTreeMap::from([("user-agent".to_string(), self.user_agent.to_string())]);
        handle_chat_core(ChatRequest {
            body: &self.body,
            client_format: self.client,
            provider: self.provider,
            model: self.body["model"].as_str().unwrap(),
            connection: &connection,
            headers: &headers,
            proxy: &ProxyRoute::Direct,
            retry: self.retry,
        })
        .await
    }

    /// Teks SSE lengkap dan catatan penutupnya.
    async fn stream(self) -> (String, StreamEnd) {
        let ChatReply::Stream(stream) = self.run().await.unwrap() else { panic!("harus stream") };
        let end = Arc::new(Mutex::new(None));
        let slot = end.clone();
        let stream = stream.on_end(move |e| *slot.lock().unwrap() = Some(e));
        let text: Vec<u8> = stream.map(|b| b.to_vec()).concat().await;
        let end = end.lock().unwrap().take().expect("on_end harus dipanggil");
        (String::from_utf8(text).unwrap(), end)
    }

    async fn json(self) -> (Value, Option<Value>) {
        match self.run().await.unwrap() {
            ChatReply::Json { body, usage } => (body, usage),
            ChatReply::Stream(_) => panic!("harus JSON"),
        }
    }
}

fn frames(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| serde_json::from_str(l.strip_prefix("data: ")?).ok())
        .collect()
}

fn openai_tool_chunks() -> Vec<Value> {
    let chunk = |delta: Value, finish: Value| {
        json!({ "id": "c1", "object": "chat.completion.chunk", "model": "m",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
    };
    vec![
        chunk(json!({ "role": "assistant", "content": "Cek dulu." }), Value::Null),
        chunk(json!({ "tool_calls": [{ "index": 0, "id": "call_9", "type": "function",
            "function": { "name": "baca", "arguments": "{\"jalur\":" } }] }), Value::Null),
        chunk(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "\"a.txt\"}" } }] }), Value::Null),
        chunk(json!({}), json!("tool_calls")),
        json!({ "id": "c1", "object": "chat.completion.chunk", "model": "m", "choices": [],
                "usage": { "prompt_tokens": 50, "completion_tokens": 7, "total_tokens": 57,
                           "prompt_tokens_details": { "cached_tokens": 20 } } }),
    ]
}

fn claude_tool_events() -> Vec<Value> {
    vec![
        json!({ "type": "message_start", "message": { "id": "msg_1", "type": "message", "role": "assistant",
            "model": "claude-x", "content": [], "usage": { "input_tokens": 30, "cache_read_input_tokens": 20, "output_tokens": 1 } } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Cek dulu." } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "toolu_9", "name": "baca", "input": {} } }),
        json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"jalur\":\"a.txt\"}" } }),
        json!({ "type": "content_block_stop", "index": 1 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 7 } }),
        json!({ "type": "message_stop" }),
    ]
}

fn claude_request(stream: bool) -> Value {
    json!({
        "model": "m", "stream": stream, "max_tokens": 100, "system": "Singkat.",
        "tools": [{ "name": "baca", "description": "d", "input_schema": { "type": "object", "properties": { "jalur": { "type": "string" } } } }],
        "messages": [{ "role": "user", "content": "baca a.txt" }]
    })
}

fn responses_request(stream: bool) -> Value {
    json!({
        "model": "m", "stream": stream, "instructions": "Singkat.",
        "tools": [{ "type": "function", "name": "baca", "parameters": { "type": "object", "properties": {} } }],
        "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "baca a.txt" }] }]
    })
}

fn openai_request(stream: bool) -> Value {
    json!({
        "model": "m", "stream": stream,
        "tools": [{ "type": "function", "function": { "name": "baca", "parameters": { "type": "object", "properties": {} } } }],
        "messages": [{ "role": "user", "content": "baca a.txt" }]
    })
}

fn assert_recorded(end: &StreamEnd) {
    let usage = end.usage.as_ref().expect("usage");
    assert_eq!(usage["prompt_tokens"], json!(50), "{usage}");
    assert_eq!(usage["completion_tokens"], json!(7));
    assert_eq!(usage["cached_tokens"], json!(20));
    assert!(end.completed && end.error.is_none(), "{end:?}");
}

#[tokio::test]
async fn claude_client_calls_tools_through_an_openai_provider() {
    let (base, seen) = upstream(vec![sse(&openai_tool_chunks())]).await;
    let (text, end) = Call::new("openai", base + "/v1", Format::Claude, claude_request(true)).stream().await;
    assert!(seen.head(0).starts_with("post /v1/chat/completions"));
    assert!(seen.head(0).contains("authorization: bearer sk-tes"));
    assert_eq!(seen.body(0)["tools"][0]["function"]["name"], json!("baca"));
    let events = frames(&text);
    let tool = events.iter().find(|e| e["content_block"]["type"] == "tool_use").expect("tool_use");
    assert_eq!(tool["content_block"]["name"], json!("baca"));
    let args: String = events.iter().filter_map(|e| e["delta"]["partial_json"].as_str()).collect();
    assert_eq!(serde_json::from_str::<Value>(&args).unwrap(), json!({ "jalur": "a.txt" }));
    assert!(events.iter().any(|e| e["delta"]["stop_reason"] == "tool_use"));
    assert_eq!(events.last().unwrap()["type"], json!("message_stop"));
    assert!(!text.contains("[DONE]"));
    assert_recorded(&end);
}

#[tokio::test]
async fn responses_client_calls_tools_through_a_claude_provider() {
    let (base, seen) = upstream(vec![sse(&claude_tool_events())]).await;
    let (text, end) = Call::new("anthropic", base + "/v1", Format::OpenaiResponses, responses_request(true)).stream().await;
    assert!(seen.head(0).starts_with("post /v1/messages"));
    assert!(seen.head(0).contains("x-api-key: sk-tes"));
    assert_eq!(seen.body(0)["tools"][0]["name"], json!("baca"));
    assert!(seen.body(0)["max_tokens"].as_u64().unwrap() > 0);
    let events = frames(&text);
    let done = events.last().unwrap();
    assert_eq!(done["type"], json!("response.completed"));
    let call = done["response"]["output"].as_array().unwrap().iter().find(|i| i["type"] == "function_call").unwrap();
    assert_eq!(call["name"], json!("baca"));
    assert_eq!(serde_json::from_str::<Value>(call["arguments"].as_str().unwrap()).unwrap(), json!({ "jalur": "a.txt" }));
    assert_recorded(&end);
}

#[tokio::test]
async fn openai_client_calls_tools_through_a_claude_provider() {
    let (base, _) = upstream(vec![sse(&claude_tool_events())]).await;
    let (text, end) = Call::new("anthropic", base + "/v1", Format::Openai, openai_request(true)).stream().await;
    let chunks = frames(&text);
    let args: String = chunks
        .iter()
        .filter_map(|c| c.pointer("/choices/0/delta/tool_calls/0/function/arguments")?.as_str())
        .collect();
    assert_eq!(serde_json::from_str::<Value>(&args).unwrap(), json!({ "jalur": "a.txt" }));
    assert!(chunks.iter().any(|c| c["choices"][0]["finish_reason"] == "tool_calls"));
    assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
    assert_recorded(&end);
}

#[tokio::test]
async fn claude_client_calls_tools_through_a_responses_provider() {
    let call = json!({ "type": "function_call", "id": "fc_1", "call_id": "call_9", "name": "baca", "arguments": "{\"jalur\":\"a.txt\"}" });
    let events = [
        json!({ "type": "response.created", "response": { "id": "resp_1", "model": "m", "output": [] } }),
        json!({ "type": "response.output_text.delta", "output_index": 0, "delta": "Cek dulu." }),
        json!({ "type": "response.output_item.added", "output_index": 1, "item": { "type": "function_call", "id": "fc_1", "call_id": "call_9", "name": "baca", "arguments": "" } }),
        json!({ "type": "response.function_call_arguments.delta", "output_index": 1, "item_id": "fc_1", "delta": "{\"jalur\":\"a.txt\"}" }),
        json!({ "type": "response.output_item.done", "output_index": 1, "item": call }),
        json!({ "type": "response.completed", "response": { "id": "resp_1", "status": "completed", "output": [call],
            "usage": { "input_tokens": 50, "input_tokens_details": { "cached_tokens": 20 }, "output_tokens": 7, "total_tokens": 57 } } }),
    ];
    let (base, seen) = upstream(vec![sse(&events), sse(&events)]).await;
    let provider = "openai-compatible-responses-x";
    let (text, end) = Call::new(provider, base.clone(), Format::Claude, claude_request(true)).stream().await;
    assert!(seen.head(0).starts_with("post /responses"));
    assert_eq!(seen.body(0)["tools"][0]["name"], json!("baca"));
    let out = frames(&text);
    let args: String = out.iter().filter_map(|e| e["delta"]["partial_json"].as_str()).collect();
    assert_eq!(serde_json::from_str::<Value>(&args).unwrap(), json!({ "jalur": "a.txt" }));
    assert!(out.iter().any(|e| e["delta"]["stop_reason"] == "tool_use"));
    assert_recorded(&end);
    // Responses selalu diminta sebagai stream, walau klien meminta JSON.
    let (body, _) = Call::new(provider, base, Format::Claude, claude_request(false)).json().await;
    assert_eq!(seen.body(1)["stream"], json!(true));
    assert_eq!(body["content"][1]["input"], json!({ "jalur": "a.txt" }));
}

#[tokio::test]
async fn same_format_streams_are_passed_through() {
    let (base, _) = upstream(vec![sse(&claude_tool_events())]).await;
    let (text, end) = Call::new("anthropic", base + "/v1", Format::Claude, claude_request(true)).stream().await;
    assert_eq!(frames(&text).len(), claude_tool_events().len());
    assert_recorded(&end);

    // Klien tidak meminta usage: router memintanya untuk catatan, klien tidak melihatnya.
    let (base, seen) = upstream(vec![sse(&openai_tool_chunks())]).await;
    let (text, end) = Call::new("openai", base, Format::Openai, openai_request(true)).stream().await;
    assert_eq!(seen.body(0)["stream_options"]["include_usage"], json!(true));
    assert!(frames(&text).iter().all(|c| !c["choices"].as_array().unwrap().is_empty()), "{text}");
    assert_recorded(&end);
}

#[tokio::test]
async fn non_stream_replies_reach_every_client_format() {
    let openai = json!({ "id": "chatcmpl-1", "object": "chat.completion", "created": 1, "model": "m",
        "choices": [{ "index": 0, "finish_reason": "stop", "message": { "role": "assistant", "content": "halo" } }],
        "usage": { "prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7 } });
    let (base, _) = upstream(vec![json_reply(200, openai.clone()), json_reply(200, openai.clone()), json_reply(200, openai.clone())]).await;
    let (body, usage) = Call::new("openai", base.clone(), Format::Openai, openai_request(false)).json().await;
    assert_eq!(body, openai);
    assert_eq!(usage.unwrap()["prompt_tokens"], json!(5));
    let (body, _) = Call::new("openai", base.clone(), Format::Claude, claude_request(false)).json().await;
    assert_eq!(body["content"][0]["text"], json!("halo"));
    assert_eq!(body["usage"]["input_tokens"], json!(5));
    let (body, _) = Call::new("openai", base, Format::OpenaiResponses, responses_request(false)).json().await;
    assert_eq!(body["output"][0]["content"][0]["text"], json!("halo"));
}

#[tokio::test]
async fn stream_and_json_are_converted_when_upstream_answers_the_other_way() {
    // Klien minta JSON, upstream tetap mengalirkan.
    let (base, _) = upstream(vec![sse(&claude_tool_events())]).await;
    let (body, usage) = Call::new("anthropic", base, Format::Claude, claude_request(false)).json().await;
    assert_eq!(body["content"][1]["input"], json!({ "jalur": "a.txt" }));
    assert_eq!(usage.unwrap()["prompt_tokens"], json!(50));

    // Klien minta stream, upstream menjawab JSON.
    let message = json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-x",
        "content": [{ "type": "text", "text": "halo" }], "stop_reason": "end_turn",
        "usage": { "input_tokens": 3, "output_tokens": 2 } });
    let (base, _) = upstream(vec![json_reply(200, message.clone()), json_reply(200, message)]).await;
    let (text, _) = Call::new("anthropic", base.clone(), Format::Claude, claude_request(true)).stream().await;
    assert!(text.contains("text_delta") && text.contains("message_stop"), "{text}");
    let (text, _) = Call::new("anthropic", base, Format::Openai, openai_request(true)).stream().await;
    assert!(text.contains("halo") && text.ends_with("data: [DONE]\n\n"), "{text}");
}

#[tokio::test]
async fn upstream_errors_keep_their_status_and_message() {
    let (base, _) = upstream(vec![json_reply(429, json!({ "error": { "message": "pelan-pelan" } }))]).await;
    let error = Call::new("openai", base, Format::Openai, openai_request(true)).run().await.err().unwrap();
    assert_eq!((error.status, error.message.as_str()), (429, "pelan-pelan"));

    // Error yang dikirim sebagai status 200 tetap error.
    let (base, _) = upstream(vec![sse(&[json!({ "type": "error", "error": { "type": "overloaded_error", "message": "penuh" } })])]).await;
    let error = Call::new("anthropic", base, Format::Openai, openai_request(true)).run().await.err().unwrap();
    assert!(error.status >= 500 && error.message.contains("penuh"), "{error:?}");
}

#[tokio::test]
async fn a_cut_stream_ends_with_an_error_frame() {
    let mut reply = sse(&claude_tool_events()[..3]);
    reply.cut = true;
    let (base, _) = upstream(vec![reply]).await;
    let (text, end) = Call::new("anthropic", base, Format::Claude, claude_request(true)).stream().await;
    assert!(text.contains("Cek dulu."));
    assert_eq!(frames(&text).last().unwrap()["type"], json!("error"), "{text}");
    assert_eq!(end.error.unwrap().0, 502);
}

#[tokio::test]
async fn stream_options_is_dropped_when_the_provider_rejects_it() {
    let reject = json_reply(400, json!({ "error": { "message": "Unknown field: stream_options" } }));
    let (base, seen) = upstream(vec![reject, sse(&openai_tool_chunks())]).await;
    let (text, _) = Call::new("openai", base, Format::Openai, openai_request(true)).stream().await;
    assert!(text.contains("Cek dulu."));
    assert_eq!(seen.count(), 2);
    assert!(seen.body(1).get("stream_options").is_none());
}

#[tokio::test]
async fn retry_only_when_the_caller_has_nothing_else() {
    let busy = || json_reply(503, json!({ "error": "sibuk" }));
    let (base, seen) = upstream(vec![busy(), sse(&openai_tool_chunks())]).await;
    let error = Call::new("openai", base.clone(), Format::Openai, openai_request(true)).run().await.err().unwrap();
    assert_eq!((error.status, error.message.as_str(), seen.count()), (503, "sibuk", 1));

    let (base, seen) = upstream(vec![busy(), sse(&openai_tool_chunks())]).await;
    let mut call = Call::new("openai", base, Format::Openai, openai_request(true));
    call.retry = true;
    assert!(call.stream().await.0.contains("Cek dulu."));
    assert_eq!(seen.count(), 2);
}

#[tokio::test]
async fn claude_code_body_reaches_anthropic_untouched() {
    let (base, seen) = upstream(vec![sse(&claude_tool_events())]).await;
    let mut body = claude_request(true);
    body["metadata"] = json!({ "user_id": "u" });
    body["system"] = json!([{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral" } }]);
    let mut call = Call::new("anthropic", base, Format::Claude, body.clone());
    call.user_agent = "claude-cli/2.0.0 (external, cli)";
    call.stream().await;
    assert_eq!(seen.body(0), body);
}

#[tokio::test]
async fn a_client_that_leaves_early_is_still_recorded() {
    let (base, _) = upstream(vec![sse(&openai_tool_chunks())]).await;
    let ChatReply::Stream(stream) =
        Call::new("openai", base, Format::Openai, openai_request(true)).run().await.unwrap()
    else {
        panic!("harus stream")
    };
    let end = Arc::new(Mutex::new(None));
    let slot = end.clone();
    drop(stream.on_end(move |e| *slot.lock().unwrap() = Some(e)));
    assert!(!end.lock().unwrap().take().unwrap().completed);
}

#[tokio::test]
async fn a_required_but_dead_proxy_never_goes_direct() {
    let (base, seen) = upstream(vec![sse(&openai_tool_chunks())]).await;
    let body = openai_request(true);
    let connection = ChatConnection { data: json!({}), base_url: Some(base), format: None };
    let pool = json!({ "id": "p", "proxyUrl": "http://127.0.0.1:9", "isActive": true, "strictProxy": true });
    let run = |proxy: ProxyRoute| {
        let (body, connection) = (body.clone(), connection.clone());
        async move {
            handle_chat_core(ChatRequest {
                body: &body,
                client_format: Format::Openai,
                provider: "openai",
                model: "m",
                connection: &connection,
                headers: &BTreeMap::new(),
                proxy: &proxy,
                retry: false,
            })
            .await
        }
    };
    let psd = json!({ "proxyPoolId": "p" });
    let error = run(ProxyRoute::for_connection(&psd, &[pool.clone()])).await.err().unwrap();
    assert!(error.message.contains("Proxy wajib"), "{error:?}");
    assert_eq!(seen.count(), 0);

    // Pool yang tidak wajib jatuh ke jalur langsung.
    let mut relaxed = pool;
    relaxed["strictProxy"] = json!(false);
    assert!(run(ProxyRoute::for_connection(&psd, &[relaxed])).await.is_ok());
    assert_eq!(seen.count(), 1);
}
