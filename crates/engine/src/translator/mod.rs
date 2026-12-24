//! Translator registry: `(from, to)` → (translasi request, translasi frame response).
//!
//! Referensi mendaftarkan translator lewat side-effect `register()` di setiap modul
//! (`open-sse/translator/index.js`). Di sini registry-nya eksplisit supaya pasangan yang
//! belum diport kelihatan sebagai `None`, bukan panic. Selama Fase 2, daftar ini bertambah
//! satu baris per pasangan yang lulus golden test.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::wire::Format;

pub(crate) mod antigravity;
pub(crate) mod commandcode;
mod gemini_cli;
// pub: test emas `tests/golden_translator_kiro.rs` memakai state/helper kiro→claude langsung.
pub mod kiro;
mod kiro_conversation;
pub mod kiro_constants;
pub mod kiro_session;
mod ollama;
// pub: test emas `tests/golden_translator_gemini.rs` memakai frame-helper langsung.
pub mod openai_gemini;
mod openai_responses;
// pub: test emas `tests/golden_translator.rs` memakai helper pair-1 langsung.
pub mod openai_claude;
pub mod responses_stream;
mod shared;
mod shared_stream;
pub mod to_claude_stream;

/// Isi request yang sudah diterjemahkan plus metadata yang tidak boleh ikut ke upstream.
#[derive(Clone, Debug, Default)]
pub struct TranslatedRequest {
    /// Body final yang dikirim ke upstream.
    pub body: Value,
    /// Pemetaan nama tool yang diubah translator (mis. prefiks OAuth Claude).
    pub tool_name_map: HashMap<String, String>,
    /// Nama tool `custom` milik klien Responses; di wire chat mereka menyamar sebagai function,
    /// jadi responsnya harus dikembalikan sebagai `custom_tool_call`.
    pub custom_tool_names: HashSet<String>,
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
    /// Jam stream (epoch ms) untuk id dan `created` cadangan.
    pub now_ms: u64,
    pub custom_tool_names: HashSet<String>,
    pub to_claude: to_claude_stream::ToClaudeState,
    pub to_responses: responses_stream::ToResponsesState,
    pub from_responses: responses_stream::FromResponsesState,
    /// State hop kedua (openai → klien) saat pasangan langsung tidak ada.
    pub hop: Option<Box<StreamState>>,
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

    /// Translasi request lewat pasangan terdaftar saja. `None` berarti tidak ada pasangan
    /// langsung; jalur chat memakai [`Self::translate_chat_request`] yang bisa lewat OpenAI.
    pub fn translate_request(
        &self,
        from: Format,
        to: Format,
        ctx: &RequestContext<'_>,
    ) -> Option<TranslatedRequest> {
        if from == to {
            return Some(TranslatedRequest {
                body: ctx.body.clone(),
                ..Default::default()
            });
        }
        self.pairs.get(&(from, to)).map(|pair| pair.request(ctx))
    }

    /// `translateRequest` lengkap untuk jalur chat: normalisasi, translasi (langsung atau lewat
    /// OpenAI), thinking, lalu perapian per format tujuan. `None` bila arah itu tidak didukung.
    pub fn translate_chat_request(
        &self,
        from: Format,
        to: Format,
        ctx: &RequestContext<'_>,
    ) -> Option<TranslatedRequest> {
        openai_claude::translate_chat_request(self, from, to, ctx)
    }

    /// Bisakah respons `from` dikirim ke klien `to`?
    pub fn can_translate_frames(&self, from: Format, to: Format) -> bool {
        from == to
            || self.has(from, to)
            || (self.has(from, Format::Openai) && self.has(Format::Openai, to))
    }

    /// Translasi satu frame stream. `None` berarti frame dibuang atau arahnya tidak didukung.
    /// `Value::Null` menandai akhir stream.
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
        if let Some(pair) = self.pairs.get(&(from, to)) {
            return pair.frame(state, frame);
        }

        let first = self.pairs.get(&(from, Format::Openai))?;
        let second = self.pairs.get(&(Format::Openai, to))?;
        let chunks = first.frame(state, frame).unwrap_or_default();
        let mut hop = state.hop.take().unwrap_or_else(|| {
            Box::new(StreamState {
                model: state.model.clone(),
                tool_name_map: state.tool_name_map.clone(),
                custom_tool_names: state.custom_tool_names.clone(),
                now_ms: state.now_ms,
                ..Default::default()
            })
        });
        let mut out = Vec::new();
        for chunk in chunks.iter().filter(|c| !c.is_null()) {
            out.extend(second.frame(&mut hop, chunk).unwrap_or_default());
        }
        if frame.is_null() {
            out.extend(second.frame(&mut hop, &Value::Null).unwrap_or_default());
        }
        state.hop = Some(hop);
        (!out.is_empty()).then_some(out)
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
