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
        expand(snap, requested, None, &mut Vec::new())
    }
}

/// Alias dan combo boleh menunjuk alias atau combo lain. Nama yang sudah dilewati tidak dibuka
/// lagi, jadi lingkaran berhenti. Semua route memakai nama combo terluar, karena strategi combo
/// itulah yang berlaku.
fn expand(
    snap: &Snapshot,
    requested: &str,
    combo: Option<&str>,
    visited: &mut Vec<String>,
) -> Result<Vec<Route>, BridgeError> {
    let name = strip_marker(requested);
    if !visited.contains(&name) {
        if let Some(target) = snap.aliases.get(&name) {
            visited.push(name);
            let routes = expand(snap, target, combo, visited);
            visited.pop();
            return routes;
        }
        if let Some(found) = snap.combos.iter().find(|c| c.name == name) {
            let outer = combo.unwrap_or(&found.name);
            visited.push(name);
            let mut routes = Vec::new();
            for member in &found.models {
                // Anggota yang menunjuk balik ke combo di atasnya tidak menambah apa pun.
                if visited.contains(&strip_marker(member)) {
                    continue;
                }
                routes.extend(expand(snap, member, Some(outer), visited)?);
            }
            visited.pop();
            return Ok(routes);
        }
    }
    Ok(vec![route_from_model(snap, name, combo.map(str::to_owned))?])
}

/// Yang akhirnya dituju sebuah nama setelah alias dibuka.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Combo(String),
    /// `provider/model` dengan id provider asli dan huruf kecil.
    Model(String),
}

/// Aturannya sama dengan `expand`, tapi berhenti di combo. `None` = tidak menuju ke mana pun.
pub(crate) fn target(snap: &Snapshot, requested: &str) -> Option<Target> {
    let mut name = strip_marker(requested);
    let mut visited = Vec::new();
    while !visited.contains(&name) {
        if let Some(next) = snap.aliases.get(&name) {
            visited.push(std::mem::replace(&mut name, strip_marker(next)));
        } else if snap.combos.iter().any(|c| c.name == name) {
            return Some(Target::Combo(name));
        } else {
            break;
        }
    }
    let route = route_from_model(snap, name, None).ok()?;
    let provider = canonical_provider(snap, &route.provider);
    Some(Target::Model(format!("{provider}/{}", route.model.to_lowercase())))
}

/// `cx`, `codex`, atau prefix node → satu id yang sama, huruf kecil.
pub(crate) fn canonical_provider(snap: &Snapshot, name: &str) -> String {
    let id = provider_id(snap, name);
    ambis_engine::registry::Registry::global().get(&id).map_or(id.as_str(), |p| p.id.as_str()).to_lowercase()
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
