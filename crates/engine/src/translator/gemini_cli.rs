//! Pasangan openai ↔ gemini-cli.
//!
//! Port dari `open-sse/translator/request/openai-to-gemini.js:530`:
//! `register(OPENAI, GEMINI_CLI, wrapInCloudCodeEnvelope(openaiToGeminiCLIRequest(...)))`,
//! dan arah balik memakai frame `geminiToOpenAIResponse`
//! (`open-sse/translator/response/gemini-to-openai.js:160` — satu implementasi
//! untuk GEMINI / GEMINI_CLI / ANTIGRAVITY / VERTEX).
//! Semua fungsi murni; requestId/sessionId acak di referensi di-stub deterministik.

use serde_json::{json, Value};

use super::antigravity::wrap_in_cloud_code_envelope_gemini_cli;
use super::openai_claude::{apply_thinking, capture_thinking};
use super::openai_gemini::{gemini_to_openai_response, openai_to_gemini_cli_request};
use super::{Pair, RequestContext, StreamState, TranslatedRequest};
use crate::wire::Format;

/// Pair openai → gemini-cli: envelope Cloud Code.
pub struct OpenaiToGeminiCli;

impl Pair for OpenaiToGeminiCli {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        // translateRequest: captureThinking pada body ASLI sebelum translasi
        // (envelope tidak membawa reasoning_effort), baru applyThinking di envelope.
        let intent = capture_thinking(ctx.body);
        let gemini_cli = openai_to_gemini_cli_request(ctx.model, ctx.body);
        // ponytail: credentials tidak ada di RequestContext — projectId/sessionId
        // di-stub deterministik dari nilai fixture (sessionId lewat passthrough
        // `toNumericSessionId`, bukan fallback `generateSessionId()` acak — jalur
        // fallback antigravity memakai penghitung global, tidak aman lintas test).
        // Naikkan ke credentials asli saat Fase 3 wire.
        let mut envelope = wrap_in_cloud_code_envelope_gemini_cli(
            ctx.model,
            gemini_cli,
            Some(&json!({
                "projectId": "p",
                "_clientSessionId": "6a3193b5-b0b4-42d2-8384-87d7800481d91796200715721"
            })),
            "agent-00000000-0000-0000-0000-000000000000",
        );
        apply_thinking("gemini-cli", ctx.model, &mut envelope, ctx.provider, intent.as_ref());
        TranslatedRequest { body: envelope, tool_name_map: Default::default() }
    }
    // ponytail: frame streaming openai→gemini-cli belum diport. Fase 4.
}

/// Pair gemini-cli → openai: request arah balik + frame `geminiToOpenAIResponse`.
pub struct GeminiCliToOpenai;

impl Pair for GeminiCliToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        // Referensi mendaftarkan frame geminiToOpenAIResponse untuk GEMINI_CLI tanpa
        // translasi request terpisah (register(FORMATS.GEMINI_CLI, OPENAI, null, fn));
        // Pair trait butuh request → passthrough (idiom pasangan request-only).
        TranslatedRequest {
            body: ctx.body.clone(),
            tool_name_map: Default::default(),
        }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        gemini_to_openai_response(state, frame)
    }
}

/// Daftarkan kedua arah ke registry.
pub fn register_pairs(translator: &mut super::Translator) {
    translator.register(Format::Openai, Format::GeminiCli, Box::new(OpenaiToGeminiCli));
    translator.register(Format::GeminiCli, Format::Openai, Box::new(GeminiCliToOpenai));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_applies_gemini_level_thinking_and_floor() {
        let body = json!({
            "messages": [{ "role": "user", "content": "Call add with 7 and 35." }],
            "reasoning_effort": "high",
            "max_tokens": 128
        });
        let ctx = RequestContext { model: "gemini-3.1-pro-preview", body: &body, stream: true, provider: "gemini-cli" };
        let out = OpenaiToGeminiCli.request(&ctx).body;
        assert_eq!(out["userAgent"], "gemini-cli");
        let gc = &out["request"]["generationConfig"];
        assert_eq!(gc["maxOutputTokens"], json!(65535));
        assert_eq!(gc["thinkingConfig"], json!({ "thinkingLevel": "high", "includeThoughts": true }));
    }

    #[test]
    fn reverse_pair_reuses_gemini_frame() {
        let mut state = StreamState::default();
        let chunk = json!({ "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }] });
        let out = GeminiCliToOpenai.frame(&mut state, &chunk);
        assert!(out.is_some_and(|c| !c.is_empty()));
    }
}
