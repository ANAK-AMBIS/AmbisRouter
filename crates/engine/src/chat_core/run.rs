//! Jalur chat gateway — port `open-sse/handlers/chatCore.js` dengan jaringan sungguhan.
//!
//! Satu panggilan [`handle_chat_core`] = satu percobaan ke satu akun: pilih endpoint dan format,
//! terjemahkan request, kirim, lalu ubah jawaban ke format klien. Memilih akun, pindah akun, dan
//! mencatat pemakaian adalah urusan pemanggil.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Map, Value};

use super::endpoint::{prepare, Prepared};
use super::non_streaming::{canonical_to_chat_usage, openai_completion_to_client, to_openai_completion};
use super::response_translate::{convert_claude_stream_to_json, convert_responses_stream_to_json};
use super::sse_to_json::parse_sse_to_openai_response;
use crate::executor::base::{resolve_retry_entry, DEFAULT_RETRY_CONFIG};
use crate::fallback::retry_after_in_body;
use crate::stream::{
    canonicalize_usage, extract_usage, has_valid_usage, restore_tool_names, upstream_error, usage,
    SSEStream, StreamMode, StreamOptions,
};
use crate::translator::Translator;
use crate::transport::{FetchRequest, ProxyRoute, ReqwestClient, TransportError, UpstreamStream};
use crate::wire::Format;

/// Akun yang dipakai untuk satu percobaan.
#[derive(Clone, Debug, Default)]
pub struct ChatConnection {
    /// `Connection.data`: `apiKey`, `accessToken`, `providerSpecificData`, dan seterusnya.
    pub data: Value,
    /// Alamat dari pengguna (koneksi, node, atau env); menang atas alamat bawaan provider.
    pub base_url: Option<String>,
    /// Format wire yang dipaksa pengguna.
    pub format: Option<Format>,
}

pub struct ChatRequest<'a> {
    pub body: &'a Value,
    /// Ditentukan alamat endpoint, bukan ditebak dari isi body.
    pub client_format: Format,
    pub provider: &'a str,
    pub model: &'a str,
    pub connection: &'a ChatConnection,
    /// Header klien, nama huruf kecil.
    pub headers: &'a BTreeMap<String, String>,
    pub proxy: &'a ProxyRoute,
    /// Coba ulang ke akun yang sama saat 502/503/504. Pemanggil mematikannya selama masih ada
    /// akun atau model lain, karena pindah lebih cepat daripada menunggu.
    pub retry: bool,
}

/// Kegagalan satu percobaan, dengan status dan pesan asli upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatError {
    pub status: u16,
    pub message: String,
    pub retry_after: Option<String>,
}

impl ChatError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self { status, message: message.into(), retry_after: None }
    }
}

pub enum ChatReply {
    Json { body: Value, usage: Option<Value> },
    Stream(ChatStream),
}

pub async fn handle_chat_core(req: ChatRequest<'_>) -> Result<ChatReply, ChatError> {
    if let ProxyRoute::Refused(reason) = req.proxy {
        return Err(ChatError::new(502, reason.clone()));
    }
    let mut prepared = prepare(&req)?;
    let mut upstream = match send(&prepared, &req).await {
        Err(error) if prepared.usage_injected && rejects_stream_options(&error) => {
            prepared.drop_stream_options();
            send(&prepared, &req).await?
        }
        result => result?,
    };

    let wants_stream = req.body["stream"].as_bool() == Some(true);
    let content_type = header(&upstream.headers, "content-type").unwrap_or("").to_ascii_lowercase();
    let first_wait = env_ms("STREAM_FIRST_CHUNK_TIMEOUT_MS", 200_000);
    let stall = env_ms("STREAM_STALL_TIMEOUT_MS", 360_000).max(prepared.stall);
    let wait = if prepared.stream { first_wait } else { stall };
    let first = next_chunk(&mut upstream, wait).await?.unwrap_or_default();

    let is_json = !matches!(prepared.target, Format::Ollama | Format::Commandcode)
        && !content_type.contains("event-stream")
        && (content_type.contains("json") || first.trim_start().starts_with('{'))
        || (prepared.target == Format::Ollama && !prepared.stream);
    if is_json {
        let text = read_all(upstream, first, stall).await?;
        return json_reply(&req, &prepared, &text, wants_stream);
    }
    if wants_stream {
        let sse = SSEStream::new(prepared.stream_options(&req, prepared.target, req.client_format));
        return ChatStream::start(Some(upstream), &first, sse, stall).map(ChatReply::Stream);
    }
    let text = read_all(upstream, first, stall).await?;
    collected_reply(&req, &prepared, &text)
}

/// Upstream menjawab dengan satu objek JSON.
fn json_reply(
    req: &ChatRequest<'_>,
    prepared: &Prepared,
    text: &str,
    wants_stream: bool,
) -> Result<ChatReply, ChatError> {
    let mut body: Value = serde_json::from_str(text.trim())
        .map_err(|_| ChatError::new(502, "Upstream mengirim JSON yang tidak utuh"))?;
    if let Some((status, message)) = upstream_error(&body) {
        return Err(ChatError::new(status, message));
    }
    if !prepared.tool_name_map.is_empty() {
        body = restore_tool_names(body, &prepared.tool_name_map);
    }
    if wants_stream {
        let (target, sse_text) = json_as_sse(&body, prepared.target);
        let sse = SSEStream::new(prepared.stream_options(req, target, req.client_format));
        return ChatStream::start(None, &sse_text, sse, Duration::from_secs(1)).map(ChatReply::Stream);
    }
    let completion = to_openai_completion(&body, prepared.target);
    let usage = extract_usage(&completion)
        .filter(|u| has_valid_usage(Some(u)))
        .and_then(|u| canonicalize_usage(&u))
        .or_else(|| {
            let message = completion.pointer("/choices/0/message")?;
            Some(estimated_usage(req.body, message.to_string().len()))
        });
    let body = if prepared.target == req.client_format {
        body
    } else {
        openai_completion_to_client(completion, req.client_format, &prepared.custom_tool_names)
    };
    Ok(ChatReply::Json { body, usage })
}

/// Upstream menjawab dengan stream, padahal klien meminta satu objek JSON.
fn collected_reply(
    req: &ChatRequest<'_>,
    prepared: &Prepared,
    text: &str,
) -> Result<ChatReply, ChatError> {
    let mut sse = SSEStream::new(prepared.stream_options(req, prepared.target, Format::Openai));
    let mut chunks = sse.push_chunk(text.as_bytes()).concat();
    chunks.push_str(&sse.finish().concat());
    if let Some((status, message)) = sse.error() {
        return Err(ChatError::new(*status, message.clone()));
    }
    let usage = sse.final_usage();
    let body = match (prepared.target, req.client_format) {
        (Format::OpenaiResponses, Format::OpenaiResponses) => convert_responses_stream_to_json(text),
        (Format::Claude, Format::Claude) => {
            restore_tool_names(convert_claude_stream_to_json(text), &prepared.tool_name_map)
        }
        (_, client) => {
            let mut completion = parse_sse_to_openai_response(&chunks);
            if let Some(usage) = &usage {
                completion["usage"] = canonical_to_chat_usage(usage);
            }
            openai_completion_to_client(completion, client, &prepared.custom_tool_names)
        }
    };
    Ok(ChatReply::Json { body, usage })
}

/// Jawaban JSON → SSE dengan isi yang sama, untuk klien yang meminta stream. Claude tetap Claude
/// supaya `signature` thinking tidak hilang; format lain lewat chunk OpenAI.
fn json_as_sse(body: &Value, format: Format) -> (Format, String) {
    let frame = |value: Value| format!("data: {value}\n\n");
    if format == Format::Claude && body["content"].is_array() {
        let event = |value: Value| {
            format!("event: {}\n{}", value["type"].as_str().unwrap_or(""), frame(value.clone()))
        };
        let mut start = body.clone();
        start["content"] = json!([]);
        start["stop_reason"] = Value::Null;
        let mut out = event(json!({ "type": "message_start", "message": start }));
        for (index, block) in body["content"].as_array().into_iter().flatten().enumerate() {
            let (mut empty, deltas) = match block["type"].as_str() {
                Some("text") => (
                    json!({ "text": "" }),
                    vec![json!({ "type": "text_delta", "text": block["text"] })],
                ),
                Some("thinking") => (
                    json!({ "thinking": "", "signature": "" }),
                    vec![
                        json!({ "type": "thinking_delta", "thinking": block["thinking"] }),
                        json!({ "type": "signature_delta", "signature": block["signature"] }),
                    ],
                ),
                Some("tool_use" | "server_tool_use") => (
                    json!({ "input": {} }),
                    vec![json!({ "type": "input_json_delta", "partial_json": block["input"].to_string() })],
                ),
                _ => (json!({}), vec![]),
            };
            for (key, value) in block.as_object().into_iter().flatten() {
                if empty.get(key).is_none() {
                    empty[key] = value.clone();
                }
            }
            out += &event(json!({ "type": "content_block_start", "index": index, "content_block": empty }));
            for delta in deltas {
                out += &event(json!({ "type": "content_block_delta", "index": index, "delta": delta }));
            }
            out += &event(json!({ "type": "content_block_stop", "index": index }));
        }
        out += &event(json!({
            "type": "message_delta", "usage": body["usage"],
            "delta": { "stop_reason": body["stop_reason"], "stop_sequence": body["stop_sequence"] },
        }));
        out += &event(json!({ "type": "message_stop" }));
        return (Format::Claude, out);
    }

    let completion = to_openai_completion(body, format);
    let mut delta = completion.pointer("/choices/0/message").cloned().unwrap_or(json!({}));
    for (index, call) in delta["tool_calls"].as_array_mut().into_iter().flatten().enumerate() {
        call["index"] = json!(index);
    }
    let chunk = |delta: Value, finish: Value| {
        json!({
            "id": completion["id"], "object": "chat.completion.chunk",
            "created": completion["created"], "model": completion["model"],
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        })
    };
    let finish = completion.pointer("/choices/0/finish_reason").cloned().unwrap_or(json!("stop"));
    let mut last = chunk(json!({}), finish);
    if completion["usage"].is_object() {
        last["usage"] = completion["usage"].clone();
    }
    (Format::Openai, frame(chunk(delta, Value::Null)) + &frame(last) + "data: [DONE]\n\n")
}

fn estimated_usage(body: &Value, output_len: usize) -> Value {
    let input = usage::estimate_input_tokens(Some(body));
    let output = usage::estimate_output_tokens(output_len);
    json!({
        "prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output,
        "cached_tokens": 0, "estimated": true,
    })
}

/// Kirim sampai header jawaban diterima. Status 4xx/5xx menjadi [`ChatError`].
async fn send(prepared: &Prepared, req: &ChatRequest<'_>) -> Result<UpstreamStream, ChatError> {
    let mut request = FetchRequest {
        url: prepared.url.clone(),
        method: "POST".into(),
        headers: prepared.headers.clone(),
        body: Some(prepared.body.to_string()),
        kiro_model: prepared.kiro_model.clone(),
    };
    let mut others = prepared.others.iter();
    let wait = env_ms("STREAM_FIRST_CHUNK_TIMEOUT_MS", 200_000);
    let wait = if prepared.stream { wait } else { env_ms("STREAM_STALL_TIMEOUT_MS", 360_000) };
    let client = ReqwestClient::new();
    let mut attempt = 0;
    loop {
        let sent = tokio::time::timeout(wait, client.fetch_via(request.clone(), req.proxy));
        let error = match sent.await {
            Ok(Ok(upstream)) if upstream.status < 400 => return Ok(upstream),
            Ok(Ok(upstream)) => read_error(upstream).await,
            Ok(Err(TransportError::ConnectTimeout(ms))) => {
                ChatError::new(504, format!("Provider tidak bisa dihubungi dalam {ms} ms"))
            }
            Ok(Err(error)) => ChatError::new(502, format!("Provider tidak bisa dihubungi: {error}")),
            Err(_) => ChatError::new(504, format!("Provider tidak menjawab dalam {} detik", wait.as_secs())),
        };
        if matches!(error.status, 401 | 403 | 404 | 500..=599) {
            if let Some((url, headers)) = others.next() {
                (request.url, request.headers) = (url.clone(), headers.clone());
                continue;
            }
        }
        let (attempts, delay) = retry_rule(prepared.retry.as_ref(), error.status);
        if !req.retry || attempt >= attempts {
            return Err(error);
        }
        attempt += 1;
        tokio::time::sleep(delay).await;
    }
}

fn retry_rule(provider: Option<&Value>, status: u16) -> (usize, Duration) {
    if let Some(entry) = provider.and_then(|rules| rules.get(status.to_string())) {
        let rule = resolve_retry_entry(entry);
        return (rule.attempts, Duration::from_millis(rule.delay_ms));
    }
    DEFAULT_RETRY_CONFIG
        .iter()
        .find(|(s, _, _)| *s == status)
        .map_or((0, Duration::ZERO), |(_, n, ms)| (*n, Duration::from_millis(*ms)))
}

/// `parseUpstreamError` dari `utils/error.js`.
async fn read_error(upstream: UpstreamStream) -> ChatError {
    let status = upstream.status;
    let mut retry_after = header(&upstream.headers, "retry-after").map(str::to_string);
    let text = read_all(upstream, String::new(), Duration::from_secs(10)).await.unwrap_or_default();
    let json = serde_json::from_str::<Value>(&text).ok();
    if retry_after.is_none() {
        retry_after = json.as_ref().and_then(retry_after_in_body);
    }
    // CodeBuddy memakai pesan yang sama untuk akun yang dibatasi dan request yang ditolak.
    let restricted = json.as_ref().is_some_and(|json| {
        [&json["code"], &json["error"]["code"]].iter().any(|c| **c == 11140 || **c == "11140")
    });
    let message = match json {
        Some(json) => [json.pointer("/error/message"), json.get("message"), json.get("error")]
            .into_iter()
            .flatten()
            .find(|v| !v.is_null())
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
            .unwrap_or(text),
        None => text,
    };
    let message = message.trim();
    let message = if restricted {
        format!("account restricted (11140): {message}")
    } else if message.is_empty() {
        format!("Provider menjawab dengan status {status}")
    } else {
        message.chars().take(2000).collect()
    };
    ChatError { status, message, retry_after }
}

fn rejects_stream_options(error: &ChatError) -> bool {
    matches!(error.status, 400 | 422) && error.message.contains("stream_options")
}

async fn next_chunk(upstream: &mut UpstreamStream, wait: Duration) -> Result<Option<String>, ChatError> {
    match tokio::time::timeout(wait, upstream.next()).await {
        Ok(Some(Ok(text))) => Ok(Some(text)),
        Ok(None) => Ok(None),
        Ok(Some(Err(error))) => Err(ChatError::new(502, format!("Jawaban provider terputus: {error}"))),
        Err(_) => Err(ChatError::new(504, format!("Provider diam selama {} detik", wait.as_secs()))),
    }
}

async fn read_all(mut upstream: UpstreamStream, first: String, wait: Duration) -> Result<String, ChatError> {
    let mut text = first;
    while let Some(more) = next_chunk(&mut upstream, wait).await? {
        text.push_str(&more);
    }
    Ok(text)
}

fn header<'h>(headers: &'h [(String, String)], name: &str) -> Option<&'h str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn env_ms(name: &str, default: u64) -> Duration {
    let ms = std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).filter(|n| *n > 0);
    Duration::from_millis(ms.unwrap_or(default))
}

pub(super) fn translator() -> &'static Translator {
    static BUILTIN: OnceLock<Translator> = OnceLock::new();
    BUILTIN.get_or_init(Translator::builtin)
}

impl Prepared {
    fn stream_options(&self, req: &ChatRequest<'_>, target: Format, client: Format) -> StreamOptions {
        let same = target == client && target != Format::OpenaiResponses;
        StreamOptions {
            mode: if same { StreamMode::Passthrough } else { StreamMode::Translate },
            target_format: target,
            source_format: client,
            provider: Some(self.provider.clone()),
            model: Some(req.model.to_string()),
            // Hanya dipakai untuk menaksir token bila upstream tidak melaporkannya.
            body: Some(req.body.clone()),
            tool_name_map: self.tool_name_map.clone(),
            custom_tool_names: self.custom_tool_names.clone(),
            hide_usage_trailer: self.usage_injected,
            ..Default::default()
        }
    }

    fn drop_stream_options(&mut self) {
        self.usage_injected = false;
        if let Some(body) = self.body.as_object_mut() {
            body.remove("stream_options");
        }
    }
}

/// Akhir satu stream, untuk catatan pemakaian.
#[derive(Clone, Debug)]
pub struct StreamEnd {
    /// Usage kanonik; `estimated: true` bila upstream tidak melaporkan angka.
    pub usage: Option<Value>,
    pub error: Option<(u16, String)>,
    /// `false` bila klien menutup koneksi lebih dulu.
    pub completed: bool,
}

type EndHook = Box<dyn FnOnce(StreamEnd) + Send>;

/// Stream SSE yang siap dikirim ke klien. Terputus, macet, atau error di tengah jalan ditutup
/// dengan frame error dalam format klien, bukan dengan memutus koneksi.
pub struct ChatStream {
    upstream: Option<UpstreamStream>,
    sse: SSEStream,
    ready: String,
    stall: Duration,
    idle: Pin<Box<tokio::time::Sleep>>,
    /// Penutup jawaban sudah dikirim; klien boleh pergi tanpa menunggu akhir koneksi.
    closed: bool,
    on_end: Option<EndHook>,
}

impl ChatStream {
    /// Error sebelum isi apa pun terkirim masih bisa dijawab sebagai error HTTP biasa.
    fn start(
        upstream: Option<UpstreamStream>,
        first: &str,
        mut sse: SSEStream,
        stall: Duration,
    ) -> Result<Self, ChatError> {
        let mut ready = sse.push_chunk(first.as_bytes()).concat();
        if upstream.is_none() || first.is_empty() {
            ready.push_str(&sse.finish().concat());
        }
        if let Some((status, message)) = sse.error() {
            return Err(ChatError::new(*status, message.clone()));
        }
        let upstream = upstream.filter(|_| !sse.is_done());
        let idle = Box::pin(tokio::time::sleep(stall));
        Ok(Self { upstream, sse, ready, stall, idle, closed: false, on_end: None })
    }

    /// Dipanggil tepat sekali: saat stream selesai, atau saat klien memutus koneksi.
    pub fn on_end(mut self, hook: impl FnOnce(StreamEnd) + Send + 'static) -> Self {
        self.on_end = Some(Box::new(hook));
        self
    }

    fn end(&mut self, completed: bool) {
        if let Some(hook) = self.on_end.take() {
            hook(StreamEnd {
                usage: self.sse.final_usage(),
                error: self.sse.error().cloned(),
                completed,
            });
        }
    }

    fn fail(&mut self, status: u16, message: &str) {
        let mut out = Vec::new();
        self.sse.fail(status, message, &mut out);
        self.ready.push_str(&out.concat());
        self.upstream = None;
    }
}

impl Stream for ChatStream {
    type Item = Bytes;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        let this = self.get_mut();
        loop {
            if !this.ready.is_empty() {
                let text = std::mem::take(&mut this.ready);
                this.closed |= ["[DONE]", "\"message_stop\"", "\"response.completed\""]
                    .iter()
                    .any(|end| text.contains(end));
                return Poll::Ready(Some(Bytes::from(text)));
            }
            let Some(upstream) = this.upstream.as_mut() else {
                this.end(true);
                return Poll::Ready(None);
            };
            match upstream.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(text))) => {
                    this.idle.as_mut().reset(tokio::time::Instant::now() + this.stall);
                    this.ready = this.sse.push_chunk(text.as_bytes()).concat();
                    if this.sse.is_done() {
                        this.upstream = None;
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    this.fail(502, &format!("Jawaban provider terputus: {error}"));
                }
                Poll::Ready(None) => {
                    this.ready = this.sse.finish().concat();
                    this.upstream = None;
                }
                Poll::Pending => match this.idle.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        let seconds = this.stall.as_secs();
                        this.fail(504, &format!("Provider diam selama {seconds} detik"));
                    }
                    Poll::Pending => return Poll::Pending,
                },
            }
        }
    }
}

impl Drop for ChatStream {
    fn drop(&mut self) {
        self.end(self.closed);
    }
}

/// Badan error dalam bentuk yang dimengerti klien.
pub fn error_body(client: Format, status: u16, message: &str) -> Value {
    let kind = crate::stream::error_type(status);
    if client == Format::Claude {
        let kind = if kind == "server_error" { "api_error" } else { kind };
        return json!({ "type": "error", "error": { "type": kind, "message": message } });
    }
    json!({ "error": { "message": message, "type": kind, "code": status } })
}

pub(super) fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}
