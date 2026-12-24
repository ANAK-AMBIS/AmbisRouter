//! Mod executor khusus — port buildUrl + buildHeaders + transformRequest murni
//! dari `open-sse/executors/*.js` referensi 9router (Fase 3C).
//!
//! Semua fungsi di sini deterministik dan bisa diuji golden tanpa jaringan:
//! kredensial diterima sebagai struct, jam untuk SigV4 diterima sebagai
//! parameter `amz_date`, dan refresh/OAuth tidak diport di sini (Fase 6).
//!
//! Koordinasi dengan agent A (`crates/engine/src/executor/`): modul executor
//! belum ada saat Fase 3C ditulis, jadi baseUrl per provider dibawa struct
//! `ProviderConfig` di `mod.rs` ini. Saat `executor::TransportConfig` siap,
//! lead tinggal memetakan `ProviderConfig::from_transport` — tidak ada fungsi
//! build_url/build_headers yang perlu diubah.

pub mod azure;
pub mod bedrock;
pub mod codex;
pub mod commandcode;
pub mod credentials;
pub mod gemini_cli;
pub mod github;
pub mod iflow;
pub mod kiro;
pub mod ollama_local;
pub mod sigv4;
pub mod vertex;

use self::credentials::Credentials;

/// Baseline transport per provider, padanan `PROVIDERS[id].transport` referensi
/// (`open-sse/providers/registry/*.js`). Hanya field yang dipakai
/// buildUrl/buildHeaders khusus; field lain milik agent A.
#[derive(Clone, Debug)]
pub struct ProviderConfig {
    pub provider_id: &'static str,
    pub base_urls: Vec<String>,
    /// Header statis dari registry transport (mis. originator, editor-version).
    pub headers: Vec<(String, String)>,
    /// github: URL /responses dan /v1/messages.
    pub responses_url: Option<String>,
    pub messages_url: Option<String>,
}

/// Intern id provider non-khusus: tiap id unik dialokasikan sekali (bukan per request).
fn intern_provider_id(id: &str) -> &'static str {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static IDS: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut set = IDS
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = set.get(id) {
        return existing;
    }
    // Batas atas agar input penyerang tidak menumbuhkan set tanpa batas.
    if set.len() >= 1024 {
        return "custom";
    }
    let leaked: &'static str = Box::leak(id.to_owned().into_boxed_str());
    set.insert(leaked);
    leaked
}

impl ProviderConfig {
    /// Config bawaan per provider, disalin dari registry referensi.
    pub fn for_provider(provider_id: &str) -> ProviderConfig {
        let base_urls = |urls: &[&str]| urls.iter().map(|u| u.to_string()).collect();
        let headers = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        match provider_id {
            "azure" => ProviderConfig {
                provider_id: "azure",
                base_urls: base_urls(&[]),
                headers: headers(&[]),
                responses_url: None,
                messages_url: None,
            },
            "bedrock" => ProviderConfig {
                provider_id: "bedrock",
                base_urls: base_urls(&[]),
                headers: headers(&[]),
                responses_url: None,
                messages_url: None,
            },
            "codex" => ProviderConfig {
                provider_id: "codex",
                // registry/codex.js transport
                base_urls: base_urls(&["https://chatgpt.com/backend-api/codex/responses"]),
                headers: headers(&[
                    ("originator", "codex_cli_rs"),
                    ("User-Agent", "codex_cli_rs/0.159.0"),
                    ("version", "0.159.0"),
                ]),
                responses_url: None,
                messages_url: None,
            },
            "commandcode" => ProviderConfig {
                provider_id: "commandcode",
                // registry/commandcode.js transport
                base_urls: base_urls(&["https://api.commandcode.ai/alpha/generate"]),
                headers: headers(&[
                    ("User-Agent", "cli"),
                    ("x-command-code-version", "1.88.0"),
                    ("x-cli-environment", "production"),
                    ("x-cli-surface", "cli"),
                    ("x-taste-learning", "false"),
                ]),
                responses_url: None,
                messages_url: None,
            },
            "gemini-cli" => ProviderConfig {
                provider_id: "gemini-cli",
                // registry/gemini-cli.js transport
                base_urls: base_urls(&["https://cloudcode-pa.googleapis.com/v1internal"]),
                headers: headers(&[]),
                responses_url: None,
                messages_url: None,
            },
            "github" => ProviderConfig {
                provider_id: "github",
                // registry/github.js transport + kopilot sub-objek
                base_urls: base_urls(&["https://api.githubcopilot.com/chat/completions"]),
                headers: headers(&[
                    ("copilot-integration-id", "vscode-chat"),
                    ("editor-version", "vscode/1.110.0"),
                    ("editor-plugin-version", "copilot-chat/0.38.0"),
                    ("user-agent", "GitHubCopilotChat/0.38.0"),
                    ("openai-intent", "conversation-panel"),
                    ("x-github-api-version", "2025-04-01"),
                    ("x-vscode-user-agent-library-version", "electron-fetch"),
                    ("X-Initiator", "user"),
                ]),
                responses_url: Some("https://api.githubcopilot.com/responses".to_string()),
                messages_url: Some("https://api.githubcopilot.com/v1/messages".to_string()),
            },
            "iflow" => ProviderConfig {
                provider_id: "iflow",
                // registry/iflow.js transport
                base_urls: base_urls(&["https://apis.iflow.cn/v1/chat/completions"]),
                headers: headers(&[("User-Agent", "iFlow-Cli")]),
                responses_url: None,
                messages_url: None,
            },
            "ollama-local" => ProviderConfig {
                provider_id: "ollama-local",
                base_urls: base_urls(&["http://localhost:11434/api/chat"]),
                headers: headers(&[]),
                responses_url: None,
                messages_url: None,
            },
            "vertex" | "vertex-partner" => ProviderConfig {
                provider_id: if provider_id == "vertex-partner" {
                    "vertex-partner"
                } else {
                    "vertex"
                },
                base_urls: base_urls(&["https://aiplatform.googleapis.com"]),
                headers: headers(&[]),
                responses_url: None,
                messages_url: None,
            },
            other => ProviderConfig {
                provider_id: intern_provider_id(other),
                base_urls: Vec::new(),
                headers: Vec::new(),
                responses_url: None,
                messages_url: None,
            },
        }
    }

    /// BaseUrl utama (index 0) atau kosong.
    pub fn base_url(&self) -> Option<&str> {
        self.base_urls.first().map(String::as_str)
    }

    /// BaseUrl pada fallback index tertentu, seperti `getBaseUrls()[urlIndex]`.
    pub fn base_url_at(&self, url_index: usize) -> Option<&str> {
        self.base_urls.get(url_index).map(String::as_str)
    }

    /// Header statis registry, tanpa menimpa yang sudah ada.
    pub fn apply_static_headers(&self, headers: &mut Vec<(String, String)>) {
        for (name, value) in &self.headers {
            if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
                headers.push((name.clone(), value.clone()));
            }
        }
    }
}

/// Satu entri registry executor khusus untuk di-wire oleh mod `executor`
/// (agent A) atau lead: `(provider_id, fn build_url, fn build_headers)`.
///
/// `build_url` bertanda tangan
/// `(model, stream, url_index, &Credentials) -> Result<String, String>` dan
/// `build_headers` `(stream, &Credentials, Option<&str>) -> Vec<(String, String)>`
/// (argumen ketiga: session id yang sudah di-resolve).
pub type SpecializedEntry = (
    &'static str,
    fn(&ProviderConfig, &str, bool, usize, &Credentials) -> Result<String, String>,
    fn(&ProviderConfig, bool, &Credentials, Option<&str>) -> Vec<(String, String)>,
);

/// Daftar statis semua executor khusus yang sudah diport. Dipakai untuk
/// `register_specialized` saat mod `executor` agent A siap, atau oleh lead.
pub fn registry_entries() -> Vec<SpecializedEntry> {
    vec![
        ("azure", azure::build_url, azure::build_headers),
        ("bedrock", bedrock::build_url, bedrock::build_headers),
        ("codex", codex::build_url, codex::build_headers),
        ("commandcode", commandcode::build_url, commandcode_headers_adapter),
        ("gemini-cli", gemini_cli::build_url, gemini_cli::build_headers),
        ("github", github::build_url, github::build_headers),
        ("iflow", iflow::build_url, iflow_headers_adapter),
        ("ollama-local", ollama_local::build_url, ollama_local::build_headers),
        ("vertex", vertex::build_url, vertex::build_headers),
    ]
}

/// Adapter uniform untuk commandcode: `build_headers` berbentuk
/// `(stream, &Credentials, session_id, project_slug)`; slot `session_id`
/// memuat `x-session-id`, slug dibuat kosong. Golden test memanggil
/// `commandcode::build_headers` penuh — adapter ini hanya untuk wiring
/// registry yang tidak membawa slug.
fn commandcode_headers_adapter(
    config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    session_id: Option<&str>,
) -> Vec<(String, String)> {
    commandcode::build_headers(config, stream, credentials, None, session_id)
}

/// Adapter uniform untuk iflow: slot `session_id` memuat session, timestamp
/// `Date.now()` non-deterministik diambil `0` supaya stabil untuk wiring;
/// golden test memanggil `iflow::build_headers` penuh dengan timestamp eksplisit.
fn iflow_headers_adapter(
    config: &ProviderConfig,
    stream: bool,
    credentials: &Credentials,
    session_id: Option<&str>,
) -> Vec<(String, String)> {
    iflow::build_headers(config, stream, credentials, session_id, 0)
}

