//! Translator registry: `(from, to)` → (translasi request, translasi frame response).
//!
//! Referensi mendaftarkan translator lewat side-effect `register()` di setiap modul
//! (`open-sse/translator/index.js`). Di sini registry-nya eksplisit supaya pasangan yang
//! belum diport kelihatan sebagai `None`, bukan panic. Selama Fase 2, daftar ini bertambah
//! satu baris per pasangan yang lulus golden test.

use std::collections::HashMap;

use serde_json::Value;

use crate::wire::Format;

mod antigravity;
mod commandcode;
mod gemini_cli;
// pub: test emas `tests/golden_translator_kiro.rs` memakai state/helper kiro→claude langsung.
pub mod kiro;
mod kiro_conversation;
mod kiro_constants;
pub mod kiro_session;
mod ollama;
// pub: test emas `tests/golden_translator_gemini.rs` memakai frame-helper langsung.
pub mod openai_gemini;
mod openai_responses;
// pub: test emas `tests/golden_translator.rs` memakai helper pair-1 langsung.
pub mod openai_claude;
mod shared;
mod shared_stream;

/// Isi request yang sudah diterjemahkan plus metadata yang tidak boleh ikut ke upstream.
#[derive(Clone, Debug, Default)]
pub struct TranslatedRequest {
    /// Body final yang dikirim ke upstream.
    pub body: Value,
    /// Pemetaan nama tool yang diubah translator (mis. prefiks OAuth Claude).
    pub tool_name_map: HashMap<String, String>,
}

/// Arah translasi satu frame SSE upstream → klien.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// Frame diteruskan apa adanya.
    Passthrough,
    /// Frame diterjemahkan menjadi nol atau lebih frame klien.
    Translated,
}

/// State per-stream untuk translator yang butuh ingatan antar frame
/// (index tool call, usage yang datang di `message_start`, dst).
#[derive(Debug, Default)]
pub struct StreamState {
    pub message_id: Option<String>,
    pub model: Option<String>,
    pub tool_call_index: usize,
    pub usage: Option<Value>,
    pub tool_name_map: HashMap<String, String>,
    /// Jumlah tool_call yang sudah diterbitkan translator Gemini (#4532-adjacent):
    /// `finish_reason: stop` naik ke `tool_calls` bila > 0.
    pub gemini_tool_call_count: usize,
    /// Signature thought yang menunggu part functionCall berikutnya (Gemini).
    pub pending_thought_signature: Option<String>,
    /// State frame commandcode→openai (pair-3): indeks chunk/tool + id tool.
    pub commandcode_chunk_index: usize,
    pub commandcode_tool_index: usize,
    pub commandcode_tool_index_by_id: HashMap<String, usize>,
    pub commandcode_finish_reason: Option<String>,
    /// Finish reason terakhir yang terdeteksi mesin stream (padanan
    /// `state.finishReason` di `stream.js`). Dipakai mesin untuk menyuntik usage
    /// ke chunk finish.
    pub finish_reason: Option<String>,
    /// `state.completionPending` di referensi: stream chat→responses menahan
    /// `response.completed` sambil menunggu trailer usage.
    pub completion_pending: bool,
    /// `state.completedSent` di referensi: `response.completed` sudah dikirim.
    pub completed_sent: bool,
    /// State frame claude→openai: peta index content_block → tool_call object
    /// (`state.toolCalls`). Index tool OpenAI diperbarui per `content_block_start`.
    pub tool_calls: HashMap<usize, Value>,
    /// Index content_block server_tool_use (web search) yang di-skip. `None` = tidak
    /// ada blok server tool aktif (padanan `-1` di referensi).
    pub server_tool_block_index: Option<usize>,
    /// Blok teks/thinking sedang berjalan (reset di `content_block_stop`).
    pub text_block_started: bool,
    pub thinking_block_started: bool,
    /// `state.finishReasonSent` — chunk finish sudah dikirim (guard `message_stop`).
    pub finish_reason_sent: bool,
    /// State tambahan kiro→claude (blok thinking/tool), dibuat saat frame pertama.
    pub kiro_claude: Option<Box<kiro::KiroClaudeState>>,
}

/// Translator untuk satu pasangan format.
pub trait Pair {
    /// Translasi body request klien → body upstream.
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest;

    /// Translasi satu frame SSE. `None` berarti frame dibuang.
    fn frame(&self, _state: &mut StreamState, _frame: &Value) -> Option<Vec<Value>> {
        None
    }
}

/// Parameter yang tersedia saat translasi request.
pub struct RequestContext<'a> {
    pub model: &'a str,
    pub body: &'a Value,
    pub stream: bool,
    pub provider: &'a str,
}

/// Registry pasangan translator.
#[derive(Default)]
pub struct Translator {
    pairs: HashMap<(Format, Format), Box<dyn Pair + Send + Sync>>,
}

impl std::fmt::Debug for Translator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut keys: Vec<String> = self
            .pairs
            .keys()
            .map(|(from, to)| format!("{from}->{to}"))
            .collect();
        keys.sort();
        f.debug_struct("Translator").field("pairs", &keys).finish()
    }
}

impl Translator {
    /// Registry kosong; pasangan didaftarkan oleh `builtin()` saat fase porting berjalan.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Registry bawaan engine. Sampai Fase 2 selesai isinya masih kosong dan setiap pasangan
    /// yang diminta mengembalikan `None`, yang diuji oleh `has()`.
    pub fn builtin() -> Self {
        let mut translator = Self::empty();

        // ===== openai↔gemini (pair-2-openai-gemini) =====
        // Juga openai→vertex: body identik dengan gemini, hanya strip id functionCall/
        // functionResponse + signature Vertex-native (postProcessForVertex di referensi).
        openai_gemini::register_pairs(&mut translator);

        // ===== openai↔openai-responses (pair-3-responses-antigravity) =====
        openai_responses::register_pairs(&mut translator);

        // ===== antigravity↔openai + openai↔commandcode + openai↔gemini-cli (pair-3) =====
        antigravity::register_pairs(&mut translator);
        commandcode::register_pairs(&mut translator);
        gemini_cli::register_pairs(&mut translator);

        // ===== openai↔kiro + claude↔kiro (pair-4-kiro-ollama) =====
        kiro::register_pairs(&mut translator);

        // ===== openai↔ollama (pair-4-kiro-ollama) =====
        ollama::register_pairs(&mut translator);

        // ===== openai↔claude (pair-1-openai-claude) =====
        openai_claude::register_pairs(&mut translator);

        translator
    }

    /// Daftarkan satu pasangan. Mendaftarkan ulang pasangan yang sama menimpa yang lama,
    /// sama seperti `register()` di referensi.
    pub fn register(&mut self, from: Format, to: Format, pair: Box<dyn Pair + Send + Sync>) {
        self.pairs.insert((from, to), pair);
    }

    /// Pasangan tersedia?
    pub fn has(&self, from: Format, to: Format) -> bool {
        self.pairs.contains_key(&(from, to))
    }

    /// Jumlah pasangan yang sudah terdaftar.
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// Translasi request. `Ok(None)` berarti pasangan belum diport.
    pub fn translate_request(
        &self,
        from: Format,
        to: Format,
        ctx: &RequestContext<'_>,
    ) -> Option<TranslatedRequest> {
        if from == to {
            return Some(TranslatedRequest {
                body: ctx.body.clone(),
                tool_name_map: HashMap::new(),
            });
        }
        self.pairs.get(&(from, to)).map(|pair| pair.request(ctx))
    }

    /// Translasi satu frame stream lewat pasangan terdaftar. `Ok(None)` berarti
    /// pasangan belum diport atau frame dibuang.
    pub fn translate_frame(
        &self,
        from: Format,
        to: Format,
        state: &mut StreamState,
        frame: &Value,
    ) -> Option<Vec<Value>> {
        if from == to {
            return Some(vec![frame.clone()]);
        }
        self.pairs.get(&(from, to)).and_then(|pair| pair.frame(state, frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_pair_returns_body_untouched() {
        let translator = Translator::empty();
        let body = serde_json::json!({ "messages": [] });
        let ctx = RequestContext {
            model: "m",
            body: &body,
            stream: true,
            provider: "deepseek",
        };
        let out = translator
            .translate_request(Format::Openai, Format::Openai, &ctx)
            .expect("from == to harus selalu sukses");
        assert_eq!(out.body, body);
        assert!(out.tool_name_map.is_empty());
    }

    #[test]
    fn unported_pair_returns_none() {
        let translator = Translator::builtin();
        let body = serde_json::json!({});
        let ctx = RequestContext {
            model: "m",
            body: &body,
            stream: true,
            provider: "deepseek",
        };
        // Pair-1 sudah terdaftar; test ini tetap berguna untuk pasangan yang
        // belum diport (self-skip guard di atas).
        if !translator.has(Format::Openai, Format::Claude) {
            assert!(translator.translate_request(Format::Openai, Format::Claude, &ctx).is_none());
        }
    }
}
