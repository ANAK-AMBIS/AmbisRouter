//! Jalur chat terpadu (non-HTTP) — port `open-sse/handlers/chatCore/` (Fase 4C).
//!
//! Orkestrasi `handleChatCore` plus handler non-streaming/SSE→JSON/request-detail
//! dan helper response-translate. Semua fungsi murni: tidak menyentuh HTTP Response
//! nyata, jaringan (via trait `HttpFetch` boundary), maupun DB usage (DB Fase 6).
//!
//! HTTP_STATUS konstanta dilokalkan di sini (engine belum punya copy runtime_config).

mod format;
pub mod non_streaming;
pub mod request_detail;
pub mod response_translate;
pub mod sse_to_json;
mod tool_names;

pub use format::{
    detect_client_tool, detect_format, get_target_format, is_native_passthrough, resolve_transport,
};
pub use request_detail::{
    build_request_detail, extract_request_config, extract_usage_from_response, format_done_line,
    save_usage_stats, RequestDetail, UsageStats,
};
pub use response_translate::{
    chat_completion_to_responses, convert_responses_stream_to_json, extract_reasoning_text,
    ollama_body_to_openai, open_ai_completion_to_claude_message,
};
pub use sse_to_json::{chat_completion_to_responses_json, handle_forced_sse_to_json, parse_sse_to_openai_response};
pub use tool_names::{restore_tool_names, ToolNameMap};
pub use crate::stream::usage::canonicalize_usage;

use crate::chat_core::format::resolve_provider_format;
use crate::chat_core::non_streaming::translate_non_streaming_response;
use crate::executor::base::{ExecutorSpec, ExecuteError, ExecuteRequest, Sleep};
use crate::executor::{Credentials, DefaultExecutor, HttpFetch};
use crate::registry::Registry;
use crate::stream::{now_unix_ms, SSEStream, StreamMode, StreamOptions};
use crate::translator::{RequestContext, Translator};
use crate::wire::Format;

/// `HTTP_STATUS` dari `open-sse/config/runtimeConfig.js`.
pub mod http {
    pub const OK: u16 = 200;
    pub const BAD_REQUEST: u16 = 400;
    pub const UNAUTHORIZED: u16 = 401;
    pub const FORBIDDEN: u16 = 403;
    pub const RATE_LIMITED: u16 = 429;
    pub const CLIENT_CLOSED_REQUEST: u16 = 499;
    pub const BAD_GATEWAY: u16 = 502;
}

/// Hasil `handleChatCore` (padanan return JS `{success, response}`).
#[derive(Debug, Clone)]
pub struct ChatResult {
    pub success: bool,
    pub status: u16,
    pub headers: std::collections::BTreeMap<String, String>,
    /// Body JSON (non-streaming / sse-to-json).
    pub body: Option<serde_json::Value>,
    /// Baris SSE (streaming) — padanan `data: ...\n\n` tiap chunk.
    pub stream: Option<Vec<String>>,
    /// Usage terakhir yang terekstrak (untuk saveUsageStats / log).
    pub usage: Option<serde_json::Value>,
    /// Pesan error bila `!success`.
    pub error: Option<String>,
}

impl ChatResult {
    /// `createErrorResult` — port `open-sse/utils/error.js#createErrorResult`.
    pub fn error(status: u16, message: impl Into<String>) -> Self {
        Self {
            success: false,
            status,
            headers: std::collections::BTreeMap::new(),
            body: None,
            stream: None,
            usage: None,
            error: Some(message.into()),
        }
    }

    pub fn json(status: u16, body: serde_json::Value, usage: Option<serde_json::Value>) -> Self {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("Content-Type".into(), "application/json".into());
        headers.insert("Access-Control-Allow-Origin".into(), "*".into());
        Self {
            success: true,
            status,
            headers,
            body: Some(body),
            stream: None,
            usage,
            error: None,
        }
    }

    pub fn stream_lines(status: u16, headers: std::collections::BTreeMap<String, String>, lines: Vec<String>) -> Self {
        Self {
            success: true,
            status,
            headers,
            body: None,
            stream: Some(lines),
            usage: None,
            error: None,
        }
    }
}

/// Sleep no-op (retry tidak menunggu di jalur murni; golden test inject no-op).
struct NoopSleeper;
impl Sleep for NoopSleeper {}

/// Opsi untuk `handle_chat_core`.
#[derive(Clone, Default)]
pub struct ChatCoreOptions<'a> {
    pub body: &'a serde_json::Value,
    pub provider: &'a str,
    pub model: &'a str,
    pub credentials: Credentials,
    pub source_format_override: Option<Format>,
    pub stream: Option<bool>,
    pub fetch: Option<&'a dyn HttpFetch>,
}

/// `isTokenExpiringSoon` dari `open-sse/handlers/chatCore.js` — buffer default 5 menit.
pub fn is_token_expiring_soon(expires_at_ms: Option<u64>, now_ms: u64, buffer_ms: u64) -> bool {
    match expires_at_ms {
        None => false,
        Some(exp) => exp.saturating_sub(now_ms) < buffer_ms,
    }
}

/// Deteksi teks yang berbentuk SSE (`data:` frames / `[DONE]`) vs JSON tunggal.
fn looks_like_sse(text: &str) -> bool {
    text.contains("data:") || text.contains("[DONE]") || text.contains("\nevent:")
}

/// `handleChatCore` — port `open-sse/handlers/chatCore.js` (subset non-HTTP).
///
/// Jalur: stream → SSEStream; non-stream + teks SSE → forced-sse-to-json;
/// non-stream + JSON → translate non-streaming.
/// Token-saver (RTK/headroom/caveman/ponytail/pxpipe) → NO-OP placeholder.
pub fn handle_chat_core<'a>(opts: ChatCoreOptions<'a>) -> Result<ChatResult, String> {
    let body = opts.body;
    let provider_id = opts.provider;
    let model = opts.model;

    let registry = Registry::global();
    let provider = registry
        .get(provider_id)
        .ok_or_else(|| format!("unknown provider {provider_id}"))?;

    let source_format = match opts.source_format_override {
        Some(f) => f,
        None => detect_format(body),
    };

    // Keputusan stream: provider force-streaming menang; else body.stream; else opts.
    let body_stream = body.get("stream").and_then(serde_json::Value::as_bool).unwrap_or(true);
    let provider_requires_streaming = provider.force_streaming || provider.requires_streaming;
    let stream = opts.stream.unwrap_or(if provider_requires_streaming {
        true
    } else {
        body_stream
    });

    let target_format = resolve_provider_format(provider, source_format, &opts.credentials);

    // translate_request(source → target).
    let translator = Translator::builtin();
    let ctx = RequestContext {
        model,
        body,
        stream,
        provider: provider_id,
    };
    let translated = translator
        .translate_request(source_format, target_format, &ctx)
        .ok_or_else(|| format!("Failed to translate request for {source_format} -> {target_format}"))?;
    let translated_body = translated.body;
    let tool_name_map = translated.tool_name_map;

    // Executor: DefaultExecutor (port default.js) via trait HttpFetch boundary.
    let fetch = opts.fetch.ok_or("handle_chat_core requires a fetch (HttpFetch)")?;
    let executor = DefaultExecutor::new(provider);
    let execute_req = ExecuteRequest {
        model,
        body: translated_body,
        stream,
        credentials: opts.credentials.clone(),
    };
    let ok = executor
        .execute(&execute_req, fetch, &NoopSleeper, None)
        .map_err(map_execute_error)?;

    let upstream_text = &ok.response.body_text;
    let status = ok.response.status;
    let upstream_headers = ok.headers.clone();

    // Streaming → SSEStream atas bytes upstream.
    // openai→openai (openai-compatible passthrough) pakai mode Passthrough,
    // bukan Translate: translate membuang [DONE] saat kept terminal (bug:
    // frame penutup hilang). Format sama → passthrough lossless.
    if stream {
        let mode = if target_format == source_format {
            StreamMode::Passthrough
        } else {
            StreamMode::Translate
        };
        let mut sse = SSEStream::new(StreamOptions {
            mode,
            target_format,
            source_format,
            provider: Some(provider_id.to_string()),
            model: Some(model.to_string()),
            connection_id: None,
            body: Some(body.clone()),
            tool_name_map: tool_name_map.clone(),
            now_ms: now_unix_ms(),
        });
        let mut out = sse.push_chunk(upstream_text.as_bytes());
        out.extend(sse.finish());
        return Ok(ChatResult::stream_lines(status, upstream_headers, out));
    }

    // Non-streaming. Parse JSON bila tunggal; bila teks SSE → forced-sse-to-json.
    let usage = if upstream_text.trim().starts_with('{') {
        serde_json::from_str::<serde_json::Value>(upstream_text)
            .ok()
            .and_then(|v| extract_usage_from_response(&v))
    } else {
        None
    };

    if looks_like_sse(upstream_text) {
        let final_body = handle_forced_sse_to_json(upstream_text, target_format, source_format, Some(&tool_name_map));
        let usage2 = extract_usage_from_response(&final_body);
        return Ok(ChatResult::json(status, final_body, usage2.or(usage)));
    }

    // JSON non-streaming → translate.
    let parsed: serde_json::Value =
        serde_json::from_str(upstream_text).map_err(|e| format!("Failed to parse upstream JSON: {e}"))?;
    let final_body = translate_non_streaming_response(&parsed, target_format, source_format, Some(&tool_name_map));
    Ok(ChatResult::json(status, final_body, usage))
}

fn map_execute_error(e: ExecuteError) -> String {
    match e {
        ExecuteError::Network(msg) => msg,
        ExecuteError::AllFailed {
            last_status,
            fallback_count,
        } => format!("All {fallback_count} URLs failed with status {last_status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::{FetchRequest, FetchResponse};
    use std::collections::BTreeMap;

    struct FakeFetch(FetchResponse);
    impl HttpFetch for FakeFetch {
        fn fetch(&self, _request: &FetchRequest) -> Result<FetchResponse, crate::executor::FetchError> {
            Ok(self.0.clone())
        }
    }

    fn fake(body: serde_json::Value) -> FakeFetch {
        FakeFetch(FetchResponse {
            status: 200,
            headers: BTreeMap::new(),
            body_text: serde_json::to_string(&body).unwrap(),
        })
    }

    #[test]
    fn is_token_expiring_soon_respects_buffer() {
        assert!(is_token_expiring_soon(Some(100), 0, 5 * 60 * 1000));
        assert!(!is_token_expiring_soon(Some(1_000_000_000), 0, 5 * 60 * 1000));
        assert!(!is_token_expiring_soon(None, 0, 5 * 60 * 1000));
    }
}