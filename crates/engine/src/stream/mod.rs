//! Mesin transform stream SSE — port `open-sse/utils/stream.js` (Fase 4A).
//!
//! `SSEStream` adalah mesin inti yang mengubah stream upstream menjadi stream
//! klien. Deterministik (tanpa jaringan, tanpa I/O) supaya bisa diuji golden:
//!
//! - `push_chunk(&mut self, bytes) -> Vec<SSEOut>` — proses satu chunk upstream.
//! - `finish(&mut self) -> Vec<SSEOut>` — terminasi stream (flush + `[DONE]`).
//!
//! Dua mode (padanan `STREAM_MODE`):
//! - `Translate`: parse baris SSE, `translate_frame` (via `Translator::builtin`),
//!   `format_sse`, akumulasi content/thinking, ekstrak + suntik usage.
//! - `Passthrough`: normalisasi output (fix id, ensure tool id, inject
//!   object/created, strip field azure, strip empty tool_calls, hasValuableContent),
//!   ekstrak + suntik usage.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::translator::responses_tools::ResponsesTools;
use crate::translator::to_claude_stream::openai_usage_to_claude;
use crate::translator::{StreamState, Translator};
use crate::transport::IncrementalUtf8;
use crate::wire::Format;

mod helpers;
pub mod kiro;
mod responses;
pub mod usage;

pub use helpers::{
    ensure_stream_tool_call_ids, fix_invalid_id, format_sse, has_valuable_content,
    parse_sse_line, restore_tool_names,
};
pub use responses::{
    build_aborted_responses_terminal_bytes, format_incomplete_openai_responses_stream_failure,
    get_openai_responses_event_name, is_openai_responses_terminal_event,
};
pub use usage::{
    add_buffer_to_usage, canonicalize_usage, estimate_usage, extract_usage,
    filter_usage_for_format, has_valid_usage, merge_usage,
};

/// Satu output SSE (baris baku, mis. `data: {...}\n\n`).
pub type SSEOut = String;

/// `STREAM_MODE` di referensi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamMode {
    Translate,
    Passthrough,
}

/// `PENDING_COMPLETION_FLUSH_MS` — batas atas tunggu `response.completed` yang
/// ditunda. Di referensi watchdog timer 3s; disini untuk f4-handler.
pub const PENDING_COMPLETION_FLUSH_MS: u64 = 3000;

/// `Date.now()` — timestamp epoch ms. Dipakai fallback id/created.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Opsi pembuatan `SSEStream` (subset padanan arg `createSSEStream`).
pub struct StreamOptions {
    pub mode: StreamMode,
    /// Format upstream (provider), `targetFormat`.
    pub target_format: Format,
    /// Format klien, `sourceFormat`.
    pub source_format: Format,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub body: Option<Value>,
    pub tool_name_map: HashMap<String, String>,
    pub responses_tools: ResponsesTools,
    /// Klien OpenAI tidak meminta `include_usage`, jadi chunk usage penutup disembunyikan.
    pub hide_usage_trailer: bool,
    /// Timestamp epoch ms untuk id/created dinamis. Default `now_unix_ms`.
    pub now_ms: u64,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            mode: StreamMode::Translate,
            target_format: Format::Openai,
            source_format: Format::Openai,
            provider: None,
            model: None,
            body: None,
            tool_name_map: HashMap::new(),
            responses_tools: ResponsesTools::default(),
            hide_usage_trailer: false,
            now_ms: now_unix_ms(),
        }
    }
}

/// Mesin transform stream SSE.
pub struct SSEStream {
    mode: StreamMode,
    target_format: Format,
    source_format: Format,
    provider: Option<String>,
    body: Option<Value>,
    tool_name_map: HashMap<String, String>,
    hide_usage_trailer: bool,
    now_ms: u64,

    /// Decoder UTF-8 inkremental (reuse `transport::IncrementalUtf8`).
    decoder: IncrementalUtf8,
    buffer: String,
    state: StreamState,
    seen_tool_call_ids: Map<String, Value>,
    /// Usage yang benar-benar dilaporkan upstream (taksiran tidak pernah masuk ke sini).
    upstream_usage: Option<Value>,
    total_content_length: usize,
    accumulated_content: String,
    accumulated_thinking: String,

    /// Tracking Responses API framing.
    current_openai_responses_event: Option<String>,
    openai_responses_terminal_seen: bool,
    stream_done_sent: bool,
    /// Sudah ada frame yang dikirim ke klien.
    emitted: bool,
    /// Frame null (akhir stream) sudah diterjemahkan.
    flushed: bool,
    /// Pesan error yang sudah dikirim ke klien; stream berakhir di situ.
    error: Option<(u16, String)>,
}

impl SSEStream {
    /// Buat mesin translate (padanan `createSSETransformStreamWithLogger`).
    pub fn translate(target: Format, source: Format) -> Self {
        Self::new(StreamOptions {
            mode: StreamMode::Translate,
            target_format: target,
            source_format: source,
            ..Default::default()
        })
    }

    /// Buat mesin passthrough.
    pub fn passthrough() -> Self {
        Self::new(StreamOptions {
            mode: StreamMode::Passthrough,
            target_format: Format::Openai,
            source_format: Format::Openai,
            ..Default::default()
        })
    }

    pub fn new(options: StreamOptions) -> Self {
        let mode = options.mode;
        let state = if mode == StreamMode::Translate {
            StreamState {
                model: options.model.clone(),
                tool_name_map: options.tool_name_map.clone(),
                responses_tools: options.responses_tools,
                now_ms: options.now_ms,
                ..Default::default()
            }
        } else {
            StreamState::default()
        };
        Self {
            mode,
            target_format: options.target_format,
            source_format: options.source_format,
            provider: options.provider,
            body: options.body,
            tool_name_map: options.tool_name_map,
            hide_usage_trailer: options.hide_usage_trailer,
            now_ms: options.now_ms,
            decoder: IncrementalUtf8::new(),
            buffer: String::new(),
            state,
            seen_tool_call_ids: Map::new(),
            upstream_usage: None,
            total_content_length: 0,
            accumulated_content: String::new(),
            accumulated_thinking: String::new(),
            current_openai_responses_event: None,
            openai_responses_terminal_seen: false,
            stream_done_sent: false,
            emitted: false,
            flushed: false,
            error: None,
        }
    }

    /// Akumulasi konten/thinking upstream (persis blok di stream.js).
    fn accumulate(&mut self, parsed: &Value) {
        // Claude.
        if let Some(text) = parsed["delta"]["text"].as_str() {
            self.total_content_length += text.len();
            self.accumulated_content.push_str(text);
        }
        if let Some(t) = parsed["delta"]["thinking"].as_str() {
            self.total_content_length += t.len();
            self.accumulated_thinking.push_str(t);
        }
        // OpenAI.
        if let Some(c) = parsed["choices"][0]["delta"]["content"].as_str() {
            self.total_content_length += c.len();
            self.accumulated_content.push_str(c);
        }
        if let Some(r) = parsed["choices"][0]["delta"]["reasoning_content"].as_str() {
            self.total_content_length += r.len();
            self.accumulated_thinking.push_str(r);
        }
        // Gemini.
        if let Some(parts) = parsed["candidates"][0]["content"]["parts"].as_array() {
            for part in parts {
                if let Some(text) = part["text"].as_str() {
                    self.total_content_length += text.len();
                    if part["thought"].as_bool() == Some(true) {
                        self.accumulated_thinking.push_str(text);
                    } else {
                        self.accumulated_content.push_str(text);
                    }
                }
            }
        }
    }

    /// Mode translate: parse satu baris → translate → format → enqueue.
    fn transform_translate_line(&mut self, _line: &str, trimmed: &str, out: &mut Vec<SSEOut>) {
        if trimmed.is_empty() {
            return;
        }
        let Some(mut parsed) = parse_sse_line(trimmed, self.target_format) else {
            return;
        };

        let is_openai_responses_stream = self.target_format == Format::OpenaiResponses;
        let keeps_responses = is_openai_responses_stream
            && self.source_format == Format::OpenaiResponses;
        let event_name = if is_openai_responses_stream {
            get_openai_responses_event_name(self.current_openai_responses_event.as_deref(), &parsed)
        } else {
            None
        };
        if is_openai_responses_stream
            && is_openai_responses_terminal_event(event_name.as_deref(), &parsed)
        {
            self.openai_responses_terminal_seen = true;
        }

        // Sentinel done (kecuali Ollama yang memakainya sebagai chunk final).
        if parsed["done"].as_bool() == Some(true) && self.target_format != Format::Ollama {
            if keeps_responses && !self.openai_responses_terminal_seen {
                out.push(format_incomplete_openai_responses_stream_failure());
                self.openai_responses_terminal_seen = true;
            }
            self.flush_translator(out);
            self.push_done(out);
            return;
        }

        // Akumulasi konten/thinking upstream + ekstrak usage.
        self.accumulate(&parsed);
        self.track_usage(&parsed);

        if !keeps_responses {
            if let Some((status, message)) = upstream_error(&parsed) {
                self.fail(status, &message, out);
                return;
            }
        }

        // Responses same-format passthrough: re-emit dengan event framing asli.
        if keeps_responses && event_name.is_some() {
            let name = event_name.as_deref().unwrap_or("");
            let output = format_sse(&json!({ "event": name, "data": parsed }), self.source_format);
            out.push(output);
            self.emitted = true;
            self.current_openai_responses_event = None;
            return;
        }
        // Sebagian upstream hanya menulis nama event di baris `event:`.
        if let Some(name) = self.current_openai_responses_event.take() {
            if parsed.is_object() && parsed.get("type").is_none() {
                parsed["type"] = json!(name);
            }
        }

        // Translate target → source.
        if let Some(items) = self.do_translate(&parsed) {
            self.emit_items(items, out);
        }
    }

    /// Kirim hasil translasi ke klien; usage disuntikkan ke chunk penutup.
    fn emit_items(&mut self, items: Vec<Value>, out: &mut Vec<SSEOut>) {
        for mut item in items {
            if item.is_null() || !has_valuable_content(&item, self.source_format) {
                continue;
            }
            // Usage format yang tidak dikenali `extract_usage` baru terbaca setelah translasi.
            if self.upstream_usage.is_none() {
                let translated = item.get("data").filter(|d| d.is_object()).unwrap_or(&item);
                self.upstream_usage = extract_usage(translated).filter(|u| has_valid_usage(Some(u)));
            }
            let is_finish = item["type"].as_str() == Some("message_delta")
                || item["choices"][0]["finish_reason"].is_string();
            if is_finish {
                if let Some(usage) = self.client_usage(item.get("usage")) {
                    item["usage"] = usage;
                }
            }
            if self.source_format == Format::Openai
                && item.get("choices").is_some()
                && item["created"].as_u64().unwrap_or(0) == 0
            {
                item["created"] = json!(self.now_ms / 1000);
            }
            out.push(format_sse(&item, self.source_format));
            self.emitted = true;
        }
    }

    /// Usage untuk chunk penutup: milik chunk itu sendiri, lalu yang dilaporkan upstream,
    /// lalu taksiran.
    fn client_usage(&self, own: Option<&Value>) -> Option<Value> {
        let format = &self.source_format;
        if let Some(own) = own.filter(|u| has_valid_usage(Some(u))) {
            return Some(filter_usage_for_format(add_buffer_to_usage(own.clone()), format));
        }
        if let Some(usage) = &self.upstream_usage {
            let usage = if *format == Format::Claude {
                canonicalize_usage(usage).map(|u| openai_usage_to_claude(&to_chat_usage(&u)))?
            } else {
                usage.clone()
            };
            return Some(filter_usage_for_format(add_buffer_to_usage(usage), format));
        }
        (self.total_content_length > 0).then(|| {
            let estimated = estimate_usage(self.body.as_ref(), self.total_content_length, format);
            filter_usage_for_format(estimated, format)
        })
    }

    fn track_usage(&mut self, parsed: &Value) {
        if let Some(extracted) = extract_usage(parsed).filter(|u| has_valid_usage(Some(u))) {
            self.upstream_usage = merge_usage(self.upstream_usage.take(), Some(extracted));
        }
    }

    /// Terjemahkan akhir stream sekali saja.
    fn flush_translator(&mut self, out: &mut Vec<SSEOut>) {
        if self.flushed {
            return;
        }
        self.flushed = true;
        if let Some(items) = self.do_translate(&Value::Null) {
            self.emit_items(items, out);
        }
    }

    /// Sentinel `[DONE]`, sekali, dan hanya untuk klien yang mengenalnya.
    fn push_done(&mut self, out: &mut Vec<SSEOut>) {
        let native_responses = self.source_format == Format::OpenaiResponses
            && self.target_format == Format::OpenaiResponses;
        // Gemini passthrough menolak sentinel.
        let gemini = self.mode == StreamMode::Passthrough
            && matches!(self.provider.as_deref(), Some("antigravity" | "gemini" | "vertex"));
        if !self.stream_done_sent
            && !gemini
            && (self.source_format == Format::Openai || native_responses)
        {
            out.push("data: [DONE]\n\n".to_string());
        }
        self.stream_done_sent = true;
    }

    /// Akhiri stream dengan error dalam format klien.
    pub fn fail(&mut self, status: u16, message: &str, out: &mut Vec<SSEOut>) {
        if self.error.is_some() || self.stream_done_sent {
            return;
        }
        self.error = Some((status, message.to_string()));
        out.push(error_frame(self.source_format, status, message));
        self.push_done(out);
    }

    /// Penutup sudah dikirim; sisa upstream tidak perlu dibaca.
    pub fn is_done(&self) -> bool {
        self.stream_done_sent
    }

    /// Error yang mengakhiri stream ini, bila ada.
    pub fn error(&self) -> Option<&(u16, String)> {
        self.error.as_ref()
    }

    /// Pemakaian token untuk dicatat: angka upstream, atau taksiran bila upstream diam.
    pub fn final_usage(&self) -> Option<Value> {
        if let Some(usage) = &self.upstream_usage {
            return canonicalize_usage(usage);
        }
        (self.total_content_length > 0).then(|| {
            let input = usage::estimate_input_tokens(self.body.as_ref());
            let output = usage::estimate_output_tokens(self.total_content_length);
            json!({
                "prompt_tokens": input, "completion_tokens": output,
                "total_tokens": input + output, "cached_tokens": 0, "estimated": true,
            })
        })
    }

    /// Mode passthrough: normalisasi + forward satu baris.
    fn transform_passthrough_line(&mut self, line: &str, trimmed: &str, out: &mut Vec<SSEOut>) {
        let mut output: Option<String> = None;
        let mut injected_usage = false;

        if trimmed.strip_prefix("data:").is_some_and(|data| data.trim() == "[DONE]") {
            self.push_done(out);
            return;
        }
        if trimmed.starts_with("data:") {
            let mut parsed = match serde_json::from_str::<Value>(trimmed[5..].trim()) {
                Ok(v) => v,
                Err(_) => {
                    // Skip baris non-JSON (HTML/error plain-text) — jangan forward.
                    return;
                }
            };

            let id_fixed = fix_invalid_id(&mut parsed, self.now_ms);
            let tool_call_id_fixed = ensure_stream_tool_call_ids(&mut parsed, &mut self.seen_tool_call_ids, self.now_ms);
            let mut fields_injected = false;

            // Restore tool names bila ada map.
            if !self.tool_name_map.is_empty() {
                let restored = restore_tool_names(parsed.clone(), &self.tool_name_map);
                if restored != parsed {
                    parsed = restored;
                    fields_injected = true;
                }
            }

            // Ensure OpenAI-required fields (object/created) bila choices ada.
            if parsed.get("choices").is_some() {
                if parsed.get("object").is_none() {
                    parsed["object"] = json!("chat.completion.chunk");
                    fields_injected = true;
                }
                if parsed.get("created").is_none() {
                    parsed["created"] = json!((self.now_ms / 1000) as i64);
                    fields_injected = true;
                }
            }

            // Strip Azure-specific fields.
            if parsed.get("prompt_filter_results").is_some() {
                parsed.as_object_mut().map(|m| m.remove("prompt_filter_results"));
                fields_injected = true;
            }
            if let Some(choices) = parsed.get_mut("choices").and_then(Value::as_array_mut) {
                for choice in choices.iter_mut() {
                    if choice.get("content_filter_results").is_some() {
                        choice.as_object_mut().map(|m| m.remove("content_filter_results"));
                        fields_injected = true;
                    }
                }
            }

            // Strip empty tool_calls arrays.
            if let Some(choices) = parsed.get_mut("choices").and_then(Value::as_array_mut) {
                for choice in choices.iter_mut() {
                    if let Some(delta) = choice.get_mut("delta").and_then(Value::as_object_mut) {
                        if delta
                            .get("tool_calls")
                            .map(|t| t.as_array().map(|a| a.is_empty()).unwrap_or(false))
                            .unwrap_or(false)
                        {
                            delta.remove("tool_calls");
                            fields_injected = true;
                        }
                    }
                }
            }

            if !has_valuable_content(&parsed, Format::Openai) {
                return;
            }

            self.emitted = true;
            self.accumulate(&parsed);
            self.track_usage(&parsed);
            if let Some((status, message)) = upstream_error(&parsed) {
                self.error = Some((status, message));
            }
            let trailer = parsed["choices"].as_array().is_some_and(Vec::is_empty);
            if trailer && self.hide_usage_trailer && parsed["usage"].is_object() {
                return;
            }

            let is_finish = parsed
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("finish_reason"))
                .and_then(Value::as_str)
                .is_some();
            if let Some(usage) = is_finish.then(|| self.client_usage(parsed.get("usage"))).flatten() {
                parsed["usage"] = usage;
                output = Some(format!("data: {parsed}\n"));
                injected_usage = true;
            } else if id_fixed || fields_injected || tool_call_id_fixed {
                output = Some(format!("data: {parsed}\n"));
                injected_usage = true;
            }
        }

        if !injected_usage {
            output = Some(if line.starts_with("data:") && !line.starts_with("data: ") {
                format!("data: {}\n", &line[5..])
            } else {
                format!("{line}\n")
            });
        }

        if let Some(o) = output {
            out.push(o);
        }
    }

    /// Proses satu chunk bytes upstream → output SSE. Deterministik.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Vec<SSEOut> {
        let mut out = Vec::new();
        let Some(text) = self.decoder.feed(chunk) else {
            return out;
        };
        self.buffer.push_str(&text);

        // Hanya potong bagian sampai `\n` terakhir; sisa (baris belum lengkap) tetap di buffer
        // tanpa menyalin ulang seluruh buffer di setiap chunk.
        let Some(last_nl) = self.buffer.rfind('\n') else {
            return out;
        };
        let rest = self.buffer.split_off(last_nl + 1);
        let complete = std::mem::replace(&mut self.buffer, rest);
        let lines: Vec<&str> = complete[..complete.len() - 1].split('\n').collect();

        for line in lines {
            // Setelah penutup atau error, sisa stream tidak lagi milik klien.
            if self.stream_done_sent {
                break;
            }
            let line = line.to_string();
            let trimmed = line.trim().to_string();

            // Capture Responses event name untuk translate openai-responses.
            if self.mode == StreamMode::Translate
                && self.target_format == Format::OpenaiResponses
                && trimmed.starts_with("event:")
            {
                self.current_openai_responses_event = Some(trimmed[6..].trim().to_string());
            }

            if self.mode == StreamMode::Passthrough {
                self.transform_passthrough_line(&line, &trimmed, &mut out);
            } else {
                self.transform_translate_line(&line, &trimmed, &mut out);
            }
        }
        out
    }

    /// Terminasi stream: flush sisa buffer + emit sentinel. Deterministik.
    pub fn finish(&mut self) -> Vec<SSEOut> {
        let mut out = Vec::new();
        if let Some(remaining) = self.decoder.finish() {
            self.buffer.push_str(&remaining);
        }

        if self.stream_done_sent {
            return out;
        }

        let rest = std::mem::take(&mut self.buffer);
        let trimmed = rest.trim();
        if self.mode == StreamMode::Passthrough {
            if !trimmed.is_empty() {
                self.transform_passthrough_line(&rest, trimmed, &mut out);
                // Baris terakhir tanpa pemisah: tutup event-nya supaya terbaca klien.
                out.push("\n".to_string());
            }
        } else {
            self.transform_translate_line(&rest, trimmed, &mut out);
            if self.stream_done_sent {
                return out;
            }
            self.flush_translator(&mut out);
        }

        // Responses ditutup tanpa event terminal: klien harus tahu jawabannya terpotong.
        let native_responses = self.target_format == Format::OpenaiResponses
            && self.source_format == Format::OpenaiResponses;
        if native_responses && !self.openai_responses_terminal_seen {
            self.openai_responses_terminal_seen = true;
            self.error = Some((502, "stream closed before response.completed".into()));
            out.push(format_incomplete_openai_responses_stream_failure());
        } else if !self.emitted {
            self.fail(502, "Upstream menutup stream tanpa mengirim jawaban", &mut out);
        }
        self.push_done(&mut out);
        out
    }

    /// Bungkus `translate_frame` dengan translator builtin (mutable state).
    fn do_translate(&mut self, frame: &Value) -> Option<Vec<Value>> {
        static BUILTIN: std::sync::OnceLock<Translator> = std::sync::OnceLock::new();
        let translator = BUILTIN.get_or_init(Translator::builtin);
        translator.translate_frame(
            self.target_format,
            self.source_format,
            &mut self.state,
            frame,
        )
    }

    /// Akses akumulasi untuk observasi test.
    pub fn accumulated_content(&self) -> &str {
        &self.accumulated_content
    }
    pub fn accumulated_thinking(&self) -> &str {
        &self.accumulated_thinking
    }
}

/// Usage kanonik → bentuk chat OpenAI dengan detail cache.
fn to_chat_usage(usage: &Value) -> Value {
    json!({
        "prompt_tokens": usage["prompt_tokens"],
        "completion_tokens": usage["completion_tokens"],
        "prompt_tokens_details": {
            "cached_tokens": usage["cached_tokens"],
            "cache_creation_tokens": usage["cache_creation_input_tokens"],
        },
    })
}

/// Error yang dikirim upstream di tengah stream (status 200, tapi isinya error).
pub(crate) fn upstream_error(frame: &Value) -> Option<(u16, String)> {
    let error = frame
        .get("error")
        .filter(|e| !e.is_null())
        .or_else(|| frame.pointer("/response/error").filter(|e| !e.is_null()))
        .or_else(|| (frame["type"] == "error").then_some(frame))?;
    let message = error
        .as_str()
        .or_else(|| error.get("message").and_then(Value::as_str))
        .unwrap_or("Upstream mengirim error di tengah stream");
    let status = ["status", "code"]
        .iter()
        .find_map(|key| error.get(*key).and_then(Value::as_u64))
        .filter(|s| (400..600).contains(s))
        .unwrap_or(502);
    Some((status as u16, message.to_string()))
}

/// Jenis error menurut `utils/error.js`.
pub fn error_type(status: u16) -> &'static str {
    match status {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        s if s >= 500 => "server_error",
        _ => "invalid_request_error",
    }
}

/// Frame error SSE dalam format klien.
pub fn error_frame(client: Format, status: u16, message: &str) -> SSEOut {
    let kind = error_type(status);
    match client {
        Format::Claude => {
            let kind = if kind == "server_error" { "api_error" } else { kind };
            format_sse(
                &json!({ "type": "error", "error": { "type": kind, "message": message } }),
                client,
            )
        }
        Format::OpenaiResponses => format_sse(
            &json!({ "event": "response.failed", "data": {
                "type": "response.failed",
                "response": {
                    "id": format!("resp_{}", now_unix_ms()),
                    "object": "response",
                    "status": "failed",
                    "output": [],
                    "error": { "type": kind, "code": kind, "message": message },
                },
            }}),
            client,
        ),
        _ => format_sse(
            &json!({ "error": { "message": message, "type": kind, "code": status } }),
            client,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(target: Format, source: Format) -> SSEStream {
        let mode = if target == source && target != Format::OpenaiResponses {
            StreamMode::Passthrough
        } else {
            StreamMode::Translate
        };
        SSEStream::new(StreamOptions {
            mode,
            target_format: target,
            source_format: source,
            body: Some(json!({ "messages": [] })),
            hide_usage_trailer: true,
            ..Default::default()
        })
    }

    fn run(target: Format, source: Format, text: &str) -> (String, SSEStream) {
        let mut stream = stream(target, source);
        let mut out = stream.push_chunk(text.as_bytes());
        out.extend(stream.finish());
        (out.join(""), stream)
    }

    const CHAT: &str = concat!(
        "data: {\"id\":\"chatcmpl-12345678\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Halo\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-12345678\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"chatcmpl-12345678\",\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n",
    );

    const CLAUDE: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":5,\"cache_read_input_tokens\":10,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Halo\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    #[test]
    fn openai_client_gets_exactly_one_done_and_no_unrequested_trailer() {
        let (out, stream) = run(Format::Openai, Format::Openai, CHAT);
        assert_eq!(out.matches("[DONE]").count(), 1);
        assert!(!out.contains("\"choices\":[]"));
        let usage = stream.final_usage().unwrap();
        assert_eq!((usage["prompt_tokens"].as_u64(), usage["completion_tokens"].as_u64()), (Some(11), Some(3)));
        assert!(usage.get("estimated").is_none());
    }

    #[test]
    fn claude_client_never_sees_done_and_gets_real_usage() {
        let (out, stream) = run(Format::Openai, Format::Claude, CHAT);
        assert!(!out.contains("[DONE]"), "{out}");
        assert!(out.ends_with("data: {\"type\":\"message_stop\"}\n\n"), "{out}");
        assert_eq!(out.matches("event: message_delta").count(), 1);
        assert!(out.contains("\"output_tokens\":3"));
        assert_eq!(stream.final_usage().unwrap()["prompt_tokens"], 11);
    }

    #[test]
    fn claude_passthrough_is_forwarded_verbatim() {
        let (out, stream) = run(Format::Claude, Format::Claude, CLAUDE);
        assert_eq!(out, CLAUDE);
        assert_eq!(stream.accumulated_content(), "Halo");
        // Cache ikut dihitung sebagai input.
        let usage = stream.final_usage().unwrap();
        assert_eq!((usage["prompt_tokens"].as_u64(), usage["completion_tokens"].as_u64()), (Some(15), Some(7)));
    }

    #[test]
    fn claude_upstream_reaches_responses_client_through_openai() {
        let (out, _) = run(Format::Claude, Format::OpenaiResponses, CLAUDE);
        assert!(out.starts_with("event: response.created\n"), "{out}");
        assert_eq!(out.matches("event: response.completed").count(), 1);
        assert!(out.contains("\"delta\":\"Halo\""));
        assert!(!out.contains("[DONE]"));
    }

    #[test]
    fn upstream_error_mid_stream_uses_client_format_and_ends_stream() {
        let text = concat!(
            "data: {\"id\":\"chatcmpl-12345678\",\"choices\":[{\"delta\":{\"content\":\"Ha\"}}]}\n\n",
            "data: {\"error\":{\"message\":\"kuota habis\",\"code\":429}}\n\n",
            "data: {\"id\":\"chatcmpl-12345678\",\"choices\":[{\"delta\":{\"content\":\"lagi\"}}]}\n\n",
        );
        let (out, stream) = run(Format::Openai, Format::Claude, text);
        assert!(out.contains("event: error\n") && out.contains("rate_limit_error"), "{out}");
        assert!(!out.contains("lagi") && !out.contains("message_stop"));
        assert_eq!(stream.error(), Some(&(429, "kuota habis".to_string())));

        let (out, _) = run(Format::Openai, Format::OpenaiResponses, text);
        assert!(out.contains("event: response.failed") && !out.contains("response.completed"), "{out}");
    }

    #[test]
    fn empty_stream_is_an_error_for_every_client() {
        for (client, marker) in [
            (Format::Openai, "\"error\""),
            (Format::Claude, "event: error"),
            (Format::OpenaiResponses, "event: response.failed"),
        ] {
            let (out, stream) = run(Format::Openai, client, "");
            assert!(out.contains(marker), "{client:?}: {out}");
            assert!(stream.error().is_some());
        }
    }

    #[test]
    fn last_line_without_newline_is_not_lost() {
        let text = "data: {\"id\":\"chatcmpl-12345678\",\"choices\":[{\"delta\":{\"content\":\"Halo\"}}]}";
        let (out, _) = run(Format::Openai, Format::Openai, text);
        assert!(out.contains("Halo") && out.ends_with("\n\ndata: [DONE]\n\n"), "{out:?}");
    }

    #[test]
    fn short_non_data_lines_do_not_panic() {
        let (out, _) = run(Format::Openai, Format::Claude, "d\ndat\n");
        assert!(out.contains("event: error"));
    }
}
