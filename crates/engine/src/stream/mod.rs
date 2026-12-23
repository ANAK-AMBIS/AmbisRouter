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

use crate::translator::{StreamState, Translator};
use crate::transport::IncrementalUtf8;
use crate::wire::Format;

mod helpers;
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
    pub connection_id: Option<String>,
    pub body: Option<Value>,
    pub tool_name_map: HashMap<String, String>,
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
            connection_id: None,
            body: None,
            tool_name_map: HashMap::new(),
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
    model: Option<String>,
    connection_id: Option<String>,
    body: Option<Value>,
    tool_name_map: HashMap<String, String>,
    now_ms: u64,

    /// Decoder UTF-8 inkremental (reuse `transport::IncrementalUtf8`).
    decoder: IncrementalUtf8,
    buffer: String,
    state: StreamState,
    seen_tool_call_ids: Map<String, Value>,
    /// Usage passthrough (`usage` var di stream.js; translate pakai `state.usage`).
    usage: Option<Value>,
    total_content_length: usize,
    accumulated_content: String,
    accumulated_thinking: String,

    /// Tracking Responses API framing.
    current_openai_responses_event: Option<String>,
    openai_responses_terminal_seen: bool,
    openai_responses_done_sent: bool,
    stream_done_sent: bool,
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
            model: options.model,
            connection_id: options.connection_id,
            body: options.body,
            tool_name_map: options.tool_name_map,
            now_ms: options.now_ms,
            decoder: IncrementalUtf8::new(),
            buffer: String::new(),
            state,
            seen_tool_call_ids: Map::new(),
            usage: None,
            total_content_length: 0,
            accumulated_content: String::new(),
            accumulated_thinking: String::new(),
            current_openai_responses_event: None,
            openai_responses_terminal_seen: false,
            openai_responses_done_sent: false,
            stream_done_sent: false,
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
        let Some(parsed) = parse_sse_line(trimmed, self.target_format) else {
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
            if keeps_responses && !self.stream_done_sent {
                out.push("data: [DONE]\n\n".to_string());
            }
            self.stream_done_sent = true;
            return;
        }

        // Akumulasi konten/thinking upstream + ekstrak usage.
        self.accumulate(&parsed);
        if let Some(extracted) = extract_usage(&parsed) {
            self.state.usage = merge_usage(self.state.usage.clone(), Some(extracted));
        }

        // Responses same-format passthrough: re-emit dengan event framing asli.
        if keeps_responses && event_name.is_some() {
            let name = event_name.as_deref().unwrap_or("");
            let output = format_sse(&json!({ "event": name, "data": parsed }), self.source_format);
            out.push(output);
            self.current_openai_responses_event = None;
            return;
        }
        self.current_openai_responses_event = None;

        // Translate target → source.
        let Some(translated) = self.do_translate(&parsed) else {
            return;
        };
        for mut item in translated {
            if item.is_null() {
                continue;
            }
            // Filter chunk kosong.
            if !has_valuable_content(&item, self.source_format) {
                continue;
            }
            let is_finish = item["type"].as_str() == Some("message_delta")
                || item["choices"][0]["finish_reason"].is_string();
            if is_finish {
                self.state.finish_reason = Some(
                    item["choices"][0]["finish_reason"]
                        .as_str()
                        .unwrap_or("stop")
                        .to_string(),
                );
            }
            if is_finish
                && self.total_content_length > 0
                && !has_valid_usage(item.get("usage"))
            {
                let estimated =
                    estimate_usage(self.body.as_ref(), self.total_content_length, &self.source_format);
                item["usage"] = filter_usage_for_format(estimated.clone(), &self.source_format);
                self.state.usage = Some(estimated);
            } else if is_finish && self.state.usage.is_some() {
                let buffered = add_buffer_to_usage(self.state.usage.clone().unwrap());
                item["usage"] = filter_usage_for_format(buffered, &self.source_format);
            }
            out.push(format_sse(&item, self.source_format));
        }
    }

    /// Mode passthrough: normalisasi + forward satu baris.
    fn transform_passthrough_line(&mut self, line: &str, trimmed: &str, out: &mut Vec<SSEOut>) {
        let mut output: Option<String> = None;
        let mut injected_usage = false;

        if trimmed.starts_with("data:") && trimmed[5..].trim() != "[DONE]" {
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

            // Akumulasi content/reasoning.
            let delta = parsed.get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("delta"));
            if let Some(content) = delta.and_then(|d| d.get("content")).and_then(Value::as_str) {
                self.total_content_length += content.len();
                self.accumulated_content.push_str(content);
            }
            if let Some(reasoning) = delta.and_then(|d| d.get("reasoning_content")).and_then(Value::as_str) {
                self.total_content_length += reasoning.len();
                self.accumulated_thinking.push_str(reasoning);
            }

            let extracted = extract_usage(&parsed);
            if let Some(e) = extracted {
                self.usage = merge_usage(self.usage.clone(), Some(e));
            }

            let is_finish = parsed
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("finish_reason"))
                .and_then(Value::as_str)
                .is_some();
            if is_finish && !has_valid_usage(parsed.get("usage")) {
                let estimated = estimate_usage(self.body.as_ref(), self.total_content_length, &Format::Openai);
                parsed["usage"] = filter_usage_for_format(estimated.clone(), &Format::Openai);
                output = Some(format!("data: {parsed}\n"));
                self.usage = Some(estimated);
                injected_usage = true;
            } else if is_finish && self.usage.is_some() {
                let buffered = add_buffer_to_usage(self.usage.clone().unwrap());
                parsed["usage"] = filter_usage_for_format(buffered, &Format::Openai);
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

        if self.mode == StreamMode::Passthrough {
            if !self.buffer.is_empty() {
                let mut output = self.buffer.clone();
                if output.starts_with("data:") && !output.starts_with("data: ") {
                    output = format!("data: {}", &output[5..]);
                }
                out.push(output);
            }
            // Gemini-family menolak sentinel [DONE]; selain itu wajib.
            let is_gemini_family = matches!(
                self.provider.as_deref(),
                Some("antigravity" | "gemini" | "vertex")
            );
            if !self.stream_done_sent && !is_gemini_family {
                out.push("data: [DONE]\n\n".to_string());
            }
            return out;
        }

        // Translate mode: flush sisa buffer (parse + translate).
        if !self.buffer.trim().is_empty() {
            let parsed = parse_sse_line(self.buffer.trim(), self.target_format);
            let is_done_sentinel = parsed
                .as_ref()
                .map(|p| p["done"].as_bool() == Some(true))
                .unwrap_or(false)
                && self.target_format != Format::Ollama;
            if let Some(p) = parsed {
                if !is_done_sentinel {
                    if let Some(extracted) = extract_usage(&p) {
                        self.state.usage = merge_usage(self.state.usage.clone(), Some(extracted));
                    }
                    if let Some(translated) = self.do_translate(&p) {
                        for item in translated {
                            if item.is_null() {
                                continue;
                            }
                            out.push(format_sse(&item, self.source_format));
                        }
                    }
                }
            }
        }

        // Flush: translate dengan frame null (terminasi/pendefersian).
        if let Some(items) = self.do_translate(&Value::Null) {
            for item in items {
                if item.is_null() {
                    continue;
                }
                out.push(format_sse(&item, self.source_format));
            }
        }

        // Responses same-format passthrough: synthesize failed + [DONE].
        let keeps_responses = self.target_format == Format::OpenaiResponses
            && self.source_format == Format::OpenaiResponses;
        if keeps_responses && !self.openai_responses_terminal_seen {
            out.push(format_incomplete_openai_responses_stream_failure());
            self.openai_responses_terminal_seen = true;
        }
        if keeps_responses && !self.openai_responses_done_sent && !self.stream_done_sent {
            out.push("data: [DONE]\n\n".to_string());
            self.openai_responses_done_sent = true;
            self.stream_done_sent = true;
        }

        // Sentinel [DONE] akhir untuk semua target non-gemini, non-responses.
        let is_gemini_family = matches!(
            self.target_format,
            Format::Gemini | Format::Antigravity | Format::GeminiCli
        );
        if !keeps_responses && !self.stream_done_sent && !is_gemini_family {
            out.push("data: [DONE]\n\n".to_string());
            self.stream_done_sent = true;
        }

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