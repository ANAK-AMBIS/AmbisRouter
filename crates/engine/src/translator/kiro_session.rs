//! Sesi Kiro: replay cache (`kiroSessionReplay.js`) + identitas percakapan.
//!
//! Replay menyimpan "session start" (turn user pertama + system prompt) per
//! `(connectionId, conversationId)` agar turn berikutnya mengulang msg0 yang
//! persis sama — prasyarat prompt cache Kiro — dan konteks waktu berjalan hanya
//! masuk lewat `currentContentPrefix` di currentMessage.
//!
//! State disimpan global in-process dengan TTL, seperti Map di referensi.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// TTL sesi: `MEMORY_CONFIG.sessionTtlMs` = 2 jam.
pub const SESSION_TTL_MS: u128 = 2 * 60 * 60 * 1000;

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// `new Date().toISOString()` — UTC ISO-8601 milidetik + `Z`, tanpa chrono.
pub fn now_iso() -> String {
    let secs = (now_ms() / 1000) as i64;
    let millis = (now_ms() % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (h, m, s) = (secs_of_day / 3600, (secs_of_day % 3600) / 60, secs_of_day % 60);
    // civil_from_days (Howard Hinnant) — konversi hari epoch → (y, m, d).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    format!("{y:04}-{mth:02}-{d:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

fn ensure_user_message_model_id(message: &mut Value, model_id: &str) {
    if let Some(user) = message.get_mut("userInputMessage").and_then(|u| u.as_object_mut()) {
        let missing = user
            .get("modelId")
            .and_then(|m| m.as_str())
            .map(str::is_empty)
            .unwrap_or(true);
        if missing && !model_id.is_empty() {
            user.insert("modelId".into(), Value::String(model_id.to_string()));
        }
    }
}

fn ensure_history_model_ids(history: &mut [Value], model_id: &str) {
    for item in history {
        ensure_user_message_model_id(item, model_id);
    }
}

fn prefix_user_message(message: Option<&Value>, content_prefix: &str, model_id: &str) -> Value {
    let mut out = message
        .cloned()
        .unwrap_or_else(|| json!({ "userInputMessage": { "content": "" } }));
    if out.get("userInputMessage").is_none() {
        out = json!({ "userInputMessage": { "content": "" } });
    }
    ensure_user_message_model_id(&mut out, model_id);
    if !content_prefix.is_empty() {
        if let Some(user) = out.get_mut("userInputMessage").and_then(|u| u.as_object_mut()) {
            let content = user
                .get("content")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_string();
            let merged = if content.is_empty() {
                content_prefix.to_string()
            } else {
                format!("{content_prefix}\n\n{content}")
            };
            user.insert("content".into(), Value::String(merged));
        }
    }
    out
}

fn find_first_user_index(history: &[Value]) -> Option<usize> {
    history.iter().position(|item| item.get("userInputMessage").is_some())
}

fn has_tool_results(message: &Value) -> bool {
    message
        .get("userInputMessage")
        .and_then(|u| u.get("userInputMessageContext"))
        .and_then(|ctx| ctx.get("toolResults"))
        .and_then(|r| r.as_array())
        .is_some_and(|r| !r.is_empty())
}

fn can_replace_session_start(history: &[Value], first_user_index: Option<usize>) -> bool {
    match first_user_index {
        Some(0) => !has_tool_results(&history[0]),
        _ => false,
    }
}

struct SessionEntry {
    session_start: Value,
    model_id: String,
    system_prompt: String,
    last_used: u128,
}

static SESSION_STORE: Mutex<Option<HashMap<String, SessionEntry>>> = Mutex::new(None);

const MAX_SESSION_ENTRIES: usize = 5000;
const MAX_SESSION_ENTRIES_PER_SCOPE: usize = 500;
/// Entri lebih besar dari ini tidak di-cache (replay dilewati, request tetap jalan).
const MAX_SESSION_ENTRY_BYTES: usize = 256 * 1024;

fn evict_lru(map: &mut HashMap<String, SessionEntry>, scope_prefix: Option<&str>) {
    let victim = map
        .iter()
        .filter(|(k, _)| scope_prefix.is_none_or(|p| k.starts_with(p)))
        .min_by_key(|(_, e)| e.last_used)
        .map(|(k, _)| k.clone());
    if let Some(k) = victim {
        map.remove(&k);
    }
}

thread_local! {
    /// Namespace isolasi store (mis. tenant id di mode hosted). Store bersifat
    /// global per proses, jadi tanpa scope `conversation_id` pilihan klien dari
    /// tenant berbeda akan saling bertabrakan.
    static REPLAY_SCOPE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Jalankan `f` dengan namespace replay `scope`. Translasi berjalan sinkron di
/// thread pemanggil, jadi thread-local cukup untuk membawa scope ke key store.
pub fn with_replay_scope<T>(scope: &str, f: impl FnOnce() -> T) -> T {
    struct Reset(String);
    impl Drop for Reset {
        fn drop(&mut self) {
            let prev = std::mem::take(&mut self.0);
            REPLAY_SCOPE.with(|s| *s.borrow_mut() = prev);
        }
    }
    let prev = REPLAY_SCOPE.with(|s| std::mem::replace(&mut *s.borrow_mut(), scope.to_string()));
    let _reset = Reset(prev);
    f()
}

fn current_replay_scope() -> String {
    REPLAY_SCOPE.with(|s| s.borrow().clone())
}

fn with_store<T>(f: impl FnOnce(&mut HashMap<String, SessionEntry>) -> T) -> T {
    let mut guard = SESSION_STORE.lock().expect("kiro session store mutex");
    let map = guard.get_or_insert_with(HashMap::new);
    // Pembersihan expired, seperti interval cleanup referensi.
    let now = now_ms();
    map.retain(|_, entry| now.saturating_sub(entry.last_used) <= SESSION_TTL_MS);
    f(map)
}

/// Hapus seluruh store; dipakai test dan reset eksplisit.
pub fn clear_kiro_session_replay_store() {
    with_store(|map| map.clear());
}

/// Argumen replay; `history`/`currentMessage` berbentuk Kiro turn.
pub struct ReplayInput<'a> {
    pub conversation_id: &'a str,
    pub connection_id: &'a str,
    pub model_id: &'a str,
    pub system_prompt: &'a str,
    pub content_prefix: &'a str,
    pub current_content_prefix: &'a str,
    pub history: &'a [Value],
    pub current_message: &'a Value,
    /// `false` untuk id percakapan ephemeral: tidak pernah di-lookup lagi, jadi
    /// jangan disimpan.
    pub persist: bool,
}

pub struct ReplayOutput {
    pub history: Vec<Value>,
    pub current_message: Value,
    pub replayed: bool,
}

/// `applyKiroSessionReplay()`: bekukan msg0 per sesi, ulangkan sebagai history
/// pertama di turn berikutnya, dan sisipkan konteks waktu hanya di current.
pub fn apply_kiro_session_replay(input: ReplayInput<'_>) -> ReplayOutput {
    // Scope (tenant) masuk ke key agar conversation_id yang sama dari tenant lain
    // tidak membaca atau menimpa msg0 milik tenant ini.
    let key = format!("{}|{}:{}", current_replay_scope(), input.connection_id, input.conversation_id);
    let base_history: Vec<Value> = input.history.to_vec();
    let base_current = if input.current_message.is_null() {
        json!({ "userInputMessage": { "content": "" } })
    } else {
        input.current_message.clone()
    };

    let existing = with_store(|map| {
        if input.conversation_id.is_empty() {
            return None;
        }
        map.get(&key).and_then(|entry| {
            if entry.model_id == input.model_id && entry.system_prompt == input.system_prompt {
                Some(entry.session_start.clone())
            } else {
                None
            }
        })
    });

    if let Some(session_start) = existing {
        // Cache hit: tandai pemakaian ulang dan mainkan msg0 tersimpan.
        with_store(|map| {
            if let Some(entry) = map.get_mut(&key) {
                entry.last_used = now_ms();
            }
        });
        let mut history = base_history;
        let first_user_index = find_first_user_index(&history);
        let mut session_start = session_start;
        ensure_user_message_model_id(&mut session_start, input.model_id);
        if can_replace_session_start(&history, first_user_index) {
            history[first_user_index.expect("diperiksa Some(0)")] = session_start;
        } else {
            history.insert(0, session_start);
            if history.len() == 1 {
                history.push(json!({ "assistantResponseMessage": { "content": "..." } }));
            }
        }
        ensure_history_model_ids(&mut history, input.model_id);
        let current_message = prefix_user_message(Some(&base_current), input.current_content_prefix, input.model_id);
        return ReplayOutput { history, current_message, replayed: true };
    }

    let mut history = base_history;
    let first_user_index = find_first_user_index(&history);
    let session_start;
    let mut next_current = {
        let mut current = base_current.clone();
        ensure_user_message_model_id(&mut current, input.model_id);
        current
    };
    if can_replace_session_start(&history, first_user_index) {
        let idx = first_user_index.expect("diperiksa Some(0)");
        session_start = prefix_user_message(Some(&history[idx]), input.content_prefix, input.model_id);
        history[idx] = session_start.clone();
        next_current = prefix_user_message(Some(&base_current), input.current_content_prefix, input.model_id);
    } else if let Some(idx) = first_user_index {
        let synthetic = json!({ "userInputMessage": { "content": "", "modelId": input.model_id } });
        session_start = prefix_user_message(Some(&synthetic), input.content_prefix, input.model_id);
        history.insert(idx, session_start.clone());
        next_current = prefix_user_message(Some(&base_current), input.current_content_prefix, input.model_id);
    } else {
        session_start = prefix_user_message(Some(&base_current), input.content_prefix, input.model_id);
        next_current = session_start.clone();
    }

    let entry_bytes = input.system_prompt.len()
        + input.model_id.len()
        + session_start.to_string().len();
    if input.persist && !input.conversation_id.is_empty() && entry_bytes <= MAX_SESSION_ENTRY_BYTES {
        let scope_prefix = format!("{}|", current_replay_scope());
        let entry = SessionEntry {
            session_start: session_start.clone(),
            model_id: input.model_id.to_string(),
            system_prompt: input.system_prompt.to_string(),
            last_used: now_ms(),
        };
        with_store(|map| {
            if !map.contains_key(&key) {
                // Kuota per scope (tenant) dulu, lalu kuota global; keduanya evict
                // entri yang paling lama tidak dipakai di scope yang sama bila bisa.
                let in_scope = map.keys().filter(|k| k.starts_with(&scope_prefix)).count();
                if in_scope >= MAX_SESSION_ENTRIES_PER_SCOPE {
                    evict_lru(map, Some(&scope_prefix));
                } else if map.len() >= MAX_SESSION_ENTRIES {
                    evict_lru(map, None);
                }
            }
            map.insert(key, entry);
        });
    }

    ensure_history_model_ids(&mut history, input.model_id);
    ReplayOutput { history, current_message: next_current, replayed: false }
}

/// Identitas percakapan: `resolveSessionIdentity` scope `kiro`.
///
/// Prioritas: header sesi klien → id dalam body → ephemeral (uuid acak).
/// Cabang `assistant-text hash` dan `per-connection` di referensi sengaja tidak
/// berlaku untuk kiro (`scope === "kiro"` melewatkannya).
pub struct SessionIdentity {
    pub session_id: String,
    pub ephemeral: bool,
}

const SESSION_HEADER_KEYS: [&str; 4] = ["x-session-id", "session-id", "session_id", "x-amp-thread-id"];
const CLAUDE_CODE_SESSION_HEADER: &str = "x-claude-code-session-id";

fn normalize_session_id(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?.trim().to_string();
    if s.is_empty() || s.len() > 256 {
        return None;
    }
    Some(s)
}

/// `_session_{hex/uuid}` di ujung `metadata.user_id` atau JSON `{session_id}`.
fn extract_claude_code_session(user_id: Option<&Value>) -> Option<String> {
    let raw = user_id?.as_str()?;
    if raw.is_empty() {
        return None;
    }
    // Regex referensi: /_session_([a-f0-9-]+)$/ — hex/dash saja.
    if let Some(pos) = raw.rfind("_session_") {
        let tail = &raw[pos + "_session_".len()..];
        if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            return Some(tail.to_string());
        }
    }
    if raw.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
            return normalize_session_id(parsed.get("session_id"));
        }
    }
    None
}

fn header_value(headers: Option<&Value>, key: &str) -> Option<String> {
    let map = headers?.as_object()?;
    normalize_session_id(
        map.get(key)
            .or_else(|| {
                map.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v)
            }),
    )
}

/// `extractClientSessionId(headers, body, scope)`. Untuk scope kiro: `x-client-request-id`
/// dan `metadata.user_id` tidak dipakai (scope mematikannya).
pub fn extract_client_session_id(headers: Option<&Value>, body: &Value, scope: &str) -> Option<String> {
    // Claude Code mengirim sesi di header DAN metadata.user_id; header tetap
    // hidup setelah translasi ke format yang membuang metadata.
    let claude = extract_claude_code_session(body.get("metadata").and_then(|m| m.get("user_id")))
        .or_else(|| header_value(headers, CLAUDE_CODE_SESSION_HEADER));
    if let Some(claude) = claude {
        return Some(format!("claude:{claude}"));
    }
    // Antigravity envelope (request.sessionId / requestId) tidak relevan untuk body
    // OpenAI/Claude yang sampai ke translator kiro, tapi port apa adanya tetap aman.
    if let Some(sid) = body.get("request").and_then(|r| r.get("sessionId")) {
        if !sid.is_null() && !sid.as_str().unwrap_or("").is_empty() {
            return normalize_session_id(Some(sid)).map(|s| format!("antigravity:{s}"));
        }
    }
    for key in SESSION_HEADER_KEYS {
        if let Some(v) = header_value(headers, key) {
            return Some(v);
        }
    }
    if scope != "kiro" {
        if let Some(request_id) = header_value(headers, "x-client-request-id") {
            return Some(request_id);
        }
    }
    let from_body = normalize_session_id(body.get("prompt_cache_key"))
        .or_else(|| normalize_session_id(body.get("session_id")))
        .or_else(|| normalize_session_id(body.get("conversation_id")))
        .or_else(|| {
            if scope == "kiro" {
                None
            } else {
                normalize_session_id(body.get("metadata").and_then(|m| m.get("user_id")))
            }
        });
    from_body
}

/// `generateBinaryStyleId()`: `randomUUID + Date.now()`. Tanpa crate uuid di
/// Cargo.lock, id memakai waktu + counter; cukup unik per proses.
pub fn generate_binary_style_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{seq:x}")
}

/// `resolveSessionIdentity({ scope: "kiro" })`.
pub fn resolve_session_identity(
    headers: Option<&Value>,
    body: &Value,
    connection_id: &str,
) -> SessionIdentity {
    if let Some(client) = extract_client_session_id(headers, body, "kiro") {
        return SessionIdentity { session_id: client, ephemeral: false };
    }
    let _ = connection_id; // scope kiro: bukan fallback per-connection
    SessionIdentity { session_id: generate_binary_style_id(), ephemeral: true }
}

/// `resolveContinuationId` scope kiro: ephemeral → id baru tiap request;
/// selain itu punya proses. Engine tidak menyimpan continuation store (nilainya
/// tidak masuk payload Kiro), jadi cukup id baru per call.
pub fn resolve_continuation_id(ephemeral: bool) -> String {
    generate_binary_style_id()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_freezes_msg0_and_replays_on_next_turn() {
        clear_kiro_session_replay_store();
        let history = vec![json!({ "userInputMessage": { "content": "first", "modelId": "m" } })];
        let current = json!({ "userInputMessage": { "content": "second", "modelId": "m" } });

        let first = apply_kiro_session_replay(ReplayInput {
            conversation_id: "sess-1",
            connection_id: "conn-1",
            model_id: "m",
            system_prompt: "sp",
            content_prefix: "sp\n\n[Context: now]",
            current_content_prefix: "[Context: now]",
            history: &history,
            current_message: &current,
            persist: true,
        });
        assert!(!first.replayed);
        assert_eq!(first.current_message["userInputMessage"]["content"], json!("[Context: now]\n\nsecond"));

        let second = apply_kiro_session_replay(ReplayInput {
            conversation_id: "sess-1",
            connection_id: "conn-1",
            model_id: "m",
            system_prompt: "sp",
            content_prefix: "sp\n\n[Context: now]",
            current_content_prefix: "[Context: now]",
            history: &history,
            current_message: &current,
            persist: true,
        });
        assert!(second.replayed);
        // msg0 dibekukan: tetap pesan pertama dari turn pertama.
        assert_eq!(second.history[0]["userInputMessage"]["content"], first.history[0]["userInputMessage"]["content"]);
        assert_eq!(second.history[0]["userInputMessage"]["content"], json!("sp\n\n[Context: now]\n\nfirst"));
        assert!(second.current_message["userInputMessage"]["content"].as_str().unwrap().contains("second"));
    }

    #[test]
    fn session_identity_prefers_client_headers() {
        clear_kiro_session_replay_store();
        let headers = json!({ "x-session-id": "hermes-session-123" });
        let identity = resolve_session_identity(Some(&headers), &json!({}), "kiro-account-1");
        assert_eq!(identity.session_id, "hermes-session-123");
        assert!(!identity.ephemeral);
    }

    #[test]
    fn claude_code_session_extracted_from_metadata() {
        clear_kiro_session_replay_store();
        let body = json!({ "metadata": { "user_id": "user__account__org_session_abc-def123" } });
        let identity = resolve_session_identity(None, &body, "c");
        assert_eq!(identity.session_id, format!("claude:abc-def123"));
    }

    #[test]
    fn ephemeral_when_no_client_session() {
        clear_kiro_session_replay_store();
        let identity = resolve_session_identity(None, &json!({}), "c");
        assert!(identity.ephemeral);
        assert!(!identity.session_id.is_empty());
    }

    #[test]
    fn now_iso_is_utc_shape() {
        let stamp = now_iso();
        assert_eq!(stamp.len(), 24, "YYYY-MM-DDTHH:MM:SS.mmmZ = 24 char");
        assert!(stamp.ends_with('Z'));
        assert_eq!(&stamp[4..5], "-");
        assert_eq!(&stamp[10..11], "T");
    }
}
