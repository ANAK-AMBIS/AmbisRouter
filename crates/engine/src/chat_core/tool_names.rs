//! `restoreToolNames` — port subset `open-sse/utils/opencodeFingerprint.js` (Fase 4C-B).
//!
//! Decloak/restore tool names map pada response. Reuse `stream::helpers::restore_tool_names`
//! (sudah diport Fase 4A dengan logika identik); modul ini hanya mendefinisikan alias tipis
//! supaya `chat_core` dan test memakai satu nama.

use std::collections::HashMap;

/// Pemetaan tool name: sent → original (alias decloak).
pub type ToolNameMap = HashMap<String, String>;

/// Re-export helper yang sudah ada di mesin stream.
pub use crate::stream::restore_tool_names;