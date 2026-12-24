//! Daftar model langsung dari provider, diperbarui tiap enam jam lewat satu akun per provider.
//!
//! Hanya akun dengan API key. Akun login (Claude, Codex, Copilot, …) memakai katalog bawaan.
//! Kalau pembaruan gagal, daftar terakhir yang tersimpan tetap dipakai.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ambis_shared::providers::{self, ModelPreset};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{custom_base, outbound, target_format, upstream_base, Components, Connection, Format, Snapshot};

const FRESH_MS: i64 = 6 * 60 * 60 * 1000;
const RETRY: Duration = Duration::from_secs(30 * 60);
const TICK: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct List {
    pub models: Vec<ModelPreset>,
    /// Milidetik sejak 1970.
    pub synced_at: i64,
}

/// Daftar tersimpan, kuncinya provider seperti di koneksi.
pub type Lists = HashMap<String, List>;

pub fn saved(state: &Components) -> Lists {
    state.db.model_lists().unwrap_or_else(|error| {
        tracing::warn!("daftar model tersimpan tidak terbaca: {error}");
        Lists::new()
    })
}

/// Model `provider`: daftar langsung kalau ada, ditambah model non-chat dari katalog bawaan yang
/// sering tidak disebut provider.
pub fn models_of(lists: &Lists, provider: &str) -> Vec<ModelPreset> {
    let built_in = providers::models_for(provider);
    let Some(list) = lists.get(provider) else {
        return built_in.to_vec();
    };
    let listed: HashSet<&str> = list.models.iter().map(|m| m.id.as_str()).collect();
    let extra = built_in.iter().filter(|m| !matches!(m.kind.as_str(), "" | "llm") && !listed.contains(m.id.as_str()));
    list.models.iter().chain(extra).cloned().collect()
}

fn api_key(conn: &Connection) -> Option<String> {
    conn.string("apiKey").or_else(|| conn.string("api_key")).filter(|key| !key.trim().is_empty())
}

/// Akun dengan alamat sendiri ditanya di alamat itu, supaya key-nya tidak pergi ke tempat lain.
fn address(snap: &Snapshot, conn: &Connection) -> Option<String> {
    if custom_base(snap, &conn.provider, conn).is_some() {
        return Some(format!("{}/models", upstream_base(snap, &conn.provider, conn)));
    }
    providers::get(&conn.provider).map(|p| p.models_url.clone()).filter(|url| !url.is_empty())
}

fn supported(snap: &Snapshot, conn: &Connection) -> bool {
    conn.is_active && api_key(conn).is_some() && address(snap, conn).is_some()
}

async fn ask(snap: &Snapshot, conn: &Connection) -> Result<Vec<ModelPreset>, String> {
    let url = address(snap, conn).ok_or("Provider ini tidak punya daftar model.")?;
    let key = api_key(conn).ok_or("Akun ini tidak memakai API key.")?;
    let request = outbound::client().get(url).timeout(TIMEOUT);
    let request = match target_format(&conn.provider, conn) {
        Format::Claude => request.header("x-api-key", key).header("anthropic-version", "2023-06-01"),
        Format::Gemini => request.header("x-goog-api-key", key),
        _ => request.bearer_auth(key),
    };
    let mut response = outbound::send(snap, conn, request).await.map_err(|_| "Provider tidak bisa dihubungi.")?;
    if !response.status().is_success() {
        return Err(format!("Provider menjawab {}.", response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "Jawaban provider terputus.")? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_BYTES {
            return Err("Daftar model terlalu besar.".into());
        }
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| "Jawaban provider bukan daftar model.")?;
    let models = parse(&body, providers::models_for(&conn.provider));
    if models.is_empty() {
        return Err("Provider tidak menyebut satu model pun.".into());
    }
    Ok(models)
}

/// `normalizeCatalog` di 9router, tanpa metadata batas token.
fn parse(body: &Value, known: &[ModelPreset]) -> Vec<ModelPreset> {
    let rows = ["data", "models", "results"].iter().find_map(|key| body[key].as_array()).or_else(|| body.as_array());
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for row in rows.into_iter().flatten() {
        let text = |keys: &[&str]| {
            keys.iter().find_map(|key| row[key].as_str()).map(str::trim).filter(|s| !s.is_empty())
        };
        let Some(id) = row.as_str().or_else(|| text(&["id", "slug", "model", "name"])) else { continue };
        let id = id.trim().trim_start_matches("models/");
        let off = ["isDisabled", "disabled", "hidden"].iter().any(|key| row[key] == true);
        if off || id.is_empty() || id.chars().any(char::is_control) {
            continue;
        }
        let known = known.iter().find(|m| m.id == id);
        let kind = known.map(|m| m.kind.as_str()).filter(|k| !k.is_empty()).or_else(|| other_kind(row, id));
        if kind.is_none() && known.is_none() && !chats(row, id) {
            continue;
        }
        if seen.insert(id.to_owned()) {
            let name = text(&["display_name", "displayName", "name"]).or(known.map(|m| m.name.as_str()));
            models.push(ModelPreset {
                id: id.into(),
                name: name.unwrap_or(id).into(),
                kind: kind.unwrap_or_default().into(),
            });
        }
    }
    models
}

/// Jenis model selain chat.
fn other_kind<'a>(row: &'a Value, id: &str) -> Option<&'a str> {
    let stated = row["kind"].as_str().or_else(|| row["type"].as_str());
    if let Some(kind) = stated.filter(|k| matches!(*k, "image" | "embedding" | "stt" | "tts" | "video" | "imageToText")) {
        return Some(kind);
    }
    let id = id.to_ascii_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| id.starts_with(prefix));
    if id.contains("embed") {
        Some("embedding")
    } else if starts(&["whisper"]) || (starts(&["gpt-"]) && id.contains("-transcribe")) {
        Some("stt")
    } else if starts(&["tts-"]) || (starts(&["gpt-"]) && id.contains("-tts")) {
        Some("tts")
    } else if starts(&["gpt-image", "dall-e", "imagen-", "flux-"]) || id.ends_with("-image") || id.ends_with("-image-preview") {
        Some("image")
    } else {
        None
    }
}

fn chats(row: &Value, id: &str) -> bool {
    let says = |list: &Value, wanted: &str| list.as_array().is_none_or(|all| all.iter().any(|v| v == wanted));
    let id = id.to_ascii_lowercase();
    let other_type = matches!(row["type"].as_str(), Some("rerank" | "moderation" | "audio" | "realtime" | "fine-tuning"));
    let other_name = ["omni-moderation", "text-moderation", "sora-"].iter().any(|prefix| id.starts_with(prefix))
        || (id.starts_with("gpt-") && id.contains("-realtime"));
    !other_type
        && !other_name
        && says(&row["architecture"]["output_modalities"], "text")
        && says(&row["supportedGenerationMethods"], "generateContent")
}

/// Tanya provider sekarang juga. Akun berikutnya dicoba kalau yang pertama ditolak.
pub async fn refresh(state: &Components, provider: &str) -> Result<List, String> {
    let snap = state.loader.snapshot();
    let pool: Vec<Connection> =
        snap.connections.iter().filter(|c| c.provider == provider && supported(&snap, c)).cloned().collect();
    if pool.is_empty() {
        return Err("Daftar model langsung butuh akun aktif dengan API key.".into());
    }
    let (ready, _) = state.picker.order(&snap.settings, provider, "", pool);
    let mut problem = "Semua akun provider ini sedang istirahat.".to_owned();
    for conn in ready.iter().take(3) {
        match ask(&snap, conn).await {
            Ok(models) => {
                let list = List { models, synced_at: chrono::Utc::now().timestamp_millis() };
                state.db.save_model_list(provider, &list).map_err(|e| format!("Daftar model tidak tersimpan: {e}"))?;
                return Ok(list);
            }
            Err(error) => problem = error,
        }
    }
    Err(problem)
}

/// Berjalan selama server hidup.
pub async fn keep_synced(state: Arc<Components>) {
    let mut retry_at: HashMap<String, Instant> = HashMap::new();
    loop {
        tokio::time::sleep(TICK).await;
        sync_due(&state, &mut retry_at).await;
    }
}

async fn sync_due(state: &Components, retry_at: &mut HashMap<String, Instant>) {
    let snap = state.loader.snapshot();
    let providers: HashSet<&str> =
        snap.connections.iter().filter(|c| supported(&snap, c)).map(|c| c.provider.as_str()).collect();
    let lists = saved(state);
    // Tanpa akun, daftar lama hanya akan menutupi katalog bawaan yang lebih baru.
    for gone in lists.keys().filter(|provider| !providers.contains(provider.as_str())) {
        let _ = state.db.forget_model_list(gone);
    }
    retry_at.retain(|provider, at| providers.contains(provider.as_str()) && *at > Instant::now());
    let now = chrono::Utc::now().timestamp_millis();
    for provider in providers {
        // Jam komputer yang pernah salah tidak boleh menahan pembaruan selamanya.
        let fresh = lists.get(provider).is_some_and(|list| (0..FRESH_MS).contains(&(now - list.synced_at)));
        if fresh || retry_at.contains_key(provider) {
            continue;
        }
        if let Err(error) = refresh(state, provider).await {
            tracing::warn!("daftar model {provider} tidak diperbarui: {error}");
            retry_at.insert(provider.to_owned(), Instant::now() + RETRY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, WritableConfigStore};
    use serde_json::json;

    fn ids(models: &[ModelPreset]) -> Vec<(&str, &str)> {
        models.iter().map(|m| (m.id.as_str(), m.kind.as_str())).collect()
    }

    #[test]
    fn answers_become_chat_and_typed_models() {
        let openai = json!({ "data": [
            { "id": "gpt-x" }, { "id": "gpt-x" }, { "id": "text-embedding-9" }, { "id": "whisper-2" },
            { "id": "omni-moderation-latest" }, { "id": "gpt-x-realtime" }, { "id": "gpt-image-3" },
            { "id": "lukis", "architecture": { "output_modalities": ["image"] } }, { "id": "a", "disabled": true },
        ]});
        let expected = [("gpt-x", ""), ("text-embedding-9", "embedding"), ("whisper-2", "stt"), ("gpt-image-3", "image")];
        assert_eq!(ids(&parse(&openai, &[])), expected);

        let gemini = json!({ "models": [
            { "name": "models/gemini-x", "displayName": "Gemini X", "supportedGenerationMethods": ["generateContent"] },
            { "name": "models/aqa", "supportedGenerationMethods": ["generateAnswer"] },
        ]});
        let models = parse(&gemini, &[]);
        assert_eq!((ids(&models), models[0].name.as_str()), (vec![("gemini-x", "")], "Gemini X"));
        assert_eq!(ids(&parse(&json!(["a", "b"]), &[])), [("a", ""), ("b", "")]);
        assert!(parse(&json!({ "error": "x" }), &[]).is_empty());
    }

    #[test]
    fn typed_models_from_the_catalog_stay() {
        let list = List { models: parse(&json!([{ "id": "gpt-baru" }]), &[]), synced_at: 0 };
        let models = models_of(&[("openai".to_owned(), list)].into(), "openai");
        assert_eq!(models[0].id, "gpt-baru");
        assert!(models.iter().any(|m| m.kind == "embedding"));
        assert!(!models.iter().any(|m| m.id == "gpt-4o"), "model chat yang tidak disebut provider hilang");
        assert!(models_of(&Lists::new(), "openai").iter().any(|m| m.id == "gpt-4o"));
    }

    /// Provider tiruan: key `baik` dijawab, yang lain ditolak.
    async fn upstream() -> String {
        let answer = |headers: axum::http::HeaderMap| async move {
            match headers["authorization"].to_str() {
                Ok("Bearer baik") => Ok(axum::Json(json!({ "data": [{ "id": "model-langsung" }] }))),
                _ => Err(axum::http::StatusCode::UNAUTHORIZED),
            }
        };
        let app = axum::Router::new().route("/v1/models", axum::routing::get(answer));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}/v1/chat/completions")
    }

    fn state(base: &str, keys: &[&str]) -> Components {
        let db = Arc::new(Database::in_memory());
        let mut state = Components::with_config(db.clone());
        state.db = db.clone();
        let mut snap = Snapshot::default();
        for (index, key) in keys.iter().enumerate() {
            snap.connections.push(Connection {
                id: format!("akun-{index}"),
                provider: "openrouter".into(),
                auth_type: "apikey".into(),
                name: None,
                email: None,
                priority: index as i32,
                is_active: true,
                data: json!({ "apiKey": key, "baseUrl": base }),
            });
        }
        db.save(&snap).unwrap();
        state.loader.invalidate();
        state
    }

    #[tokio::test]
    async fn the_next_account_is_tried_and_a_failure_keeps_the_last_list() {
        let base = upstream().await;
        let state = state(&base, &["buruk", "baik"]);
        assert_eq!(refresh(&state, "openrouter").await.unwrap().models[0].id, "model-langsung");
        assert_eq!(models_of(&saved(&state), "openrouter")[0].id, "model-langsung");

        let mut snap = state.loader.snapshot().as_ref().clone();
        snap.connections.remove(1);
        state.config.save(&snap).unwrap();
        state.loader.invalidate();
        assert_eq!(refresh(&state, "openrouter").await.unwrap_err(), "Provider menjawab 401.");
        assert_eq!(saved(&state)["openrouter"].models.len(), 1);

        // Daftar yang masih segar tidak ditanya lagi, dan hilang bersama akun terakhirnya.
        let mut retry_at = HashMap::new();
        sync_due(&state, &mut retry_at).await;
        assert!(retry_at.is_empty());
        snap.connections.clear();
        state.config.save(&snap).unwrap();
        state.loader.invalidate();
        sync_due(&state, &mut retry_at).await;
        assert!(saved(&state).is_empty());
    }

    #[tokio::test]
    async fn a_stale_list_is_renewed_and_a_failure_waits() {
        let base = upstream().await;
        for (key, waits) in [("baik", false), ("buruk", true)] {
            let state = state(&base, &[key]);
            state.db.save_model_list("openrouter", &List { models: vec![], synced_at: 1 }).unwrap();
            let mut retry_at = HashMap::new();
            sync_due(&state, &mut retry_at).await;
            assert_eq!(retry_at.contains_key("openrouter"), waits);
            assert_eq!(saved(&state)["openrouter"].synced_at == 1, waits);
        }
    }
}
