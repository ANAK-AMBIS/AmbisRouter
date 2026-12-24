use crate::contracts::{BridgeError, ModelResolver, Route, Snapshot};

#[derive(Default)]
pub struct ComboModelResolver;

impl ComboModelResolver {
    pub fn new() -> Self {
        Self
    }
}

impl ModelResolver for ComboModelResolver {
    fn resolve(&self, snap: &Snapshot, requested: &str) -> Result<Vec<Route>, BridgeError> {
        let mut name = strip_marker(requested);

        // Maksimal dua lompatan alias; siklus a→b→a berhenti di sini.
        // ponytail: hard cap 2, bukan visited-set; ganti ke visited-set kalau chain >2 diperlukan.
        for _ in 0..2 {
            match snap.aliases.get(&name) {
                Some(target) => name = strip_marker(target),
                None => break,
            }
        }

        if let Some(combo) = snap.combos.iter().find(|c| c.name == name) {
            // ponytail: anggota combo tidak di-resolve lewat alias secara rekursif;
            // tiap anggota langsung diparse sebagai provider/model.
            return combo
                .models
                .iter()
                .map(|m| route_from_model(snap, strip_marker(m), Some(combo.name.clone())))
                .collect();
        }

        Ok(vec![route_from_model(snap, name, None)?])
    }
}

fn strip_marker(s: &str) -> String {
    s.replace("[1m]", "")
}

fn route_from_model(snap: &Snapshot, model: String, combo_name: Option<String>) -> Result<Route, BridgeError> {
    let (provider, model) = match model.split_once('/') {
        Some((p, m)) => (provider_id(snap, p), m.to_owned()),
        None => (infer_provider(snap, &model).to_owned(), model),
    };
    if provider.is_empty() || model.is_empty() {
        return Err(BridgeError::NotFound(format!("{provider}/{model}")));
    }
    Ok(Route {
        provider,
        model,
        combo_name,
    })
}

/// Node dari 9router dipanggil dengan prefix-nya, sedangkan akunnya terdaftar dengan id node.
fn provider_id(snap: &Snapshot, name: &str) -> String {
    if snap.connections.iter().any(|c| c.provider == name) {
        return name.to_owned();
    }
    let node = snap.nodes.iter().find(|n| n.prefix.as_deref() == Some(name) && !n.id.is_empty());
    node.map_or(name, |n| &n.id).to_owned()
}

/// Nama model tanpa provider, seperti bawaan Claude Code dan Codex: tebak dari awalannya, dan
/// utamakan provider yang akunnya memang ada.
fn infer_provider(snap: &Snapshot, model: &str) -> &'static str {
    let model = model.to_ascii_lowercase();
    let starts = |names: &[&str]| names.iter().any(|name| model.starts_with(name));
    let options: &[&'static str] = if starts(&["claude-"]) {
        &["anthropic", "claude"]
    } else if starts(&["gpt-5.", "gpt-6", "codex-"]) {
        &["codex", "openai"]
    } else if starts(&["gemini-"]) {
        &["gemini", "gemini-cli"]
    } else {
        &["openai"]
    };
    options
        .iter()
        .find(|p| snap.connections.iter().any(|c| c.is_active && c.provider == **p))
        .unwrap_or(&options[0])
}
