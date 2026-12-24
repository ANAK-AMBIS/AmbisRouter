//! Harga model dan biaya satu request (`providers/pricing.js`).
//!
//! `assets/pricing.json` dibuat `scripts/gen-pricing.mjs`. Untuk akun langganan, hasilnya senilai
//! berapa pemakaian itu lewat API berbayar, bukan tagihan sungguhan.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::live::Live;
use crate::registry::Registry;

/// USD per satu juta token: input, output, baca cache, tulis cache.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Rates(f64, f64, f64, f64);

#[derive(Deserialize)]
pub(crate) struct Table {
    providers: HashMap<String, HashMap<String, Rates>>,
    free: Vec<String>,
    models: HashMap<String, Rates>,
    patterns: Vec<(String, Rates)>,
}

static TABLE: Live<Table> = Live::new();

pub(crate) fn install(table: Table) {
    TABLE.set(table);
}

fn table() -> &'static Table {
    TABLE.get(|| {
        serde_json::from_str(include_str!("../assets/pricing.json")).expect("assets/pricing.json harus valid")
    })
}

/// Harga dari pengguna (`pricing[provider][model]`) menang atas tabel bawaan.
pub fn rates(custom: &Value, provider: &str, model: &str) -> Option<Rates> {
    let entry = Registry::global().get(provider);
    let names = [Some(provider), entry.map(|p| p.id.as_str()), entry.and_then(|p| p.alias.as_deref())];
    let names = || names.iter().flatten();
    let table = table();
    if let Some(own) = names().find_map(|name| custom.get(name)?.get(model)?.as_object()) {
        let price = |key: &str| own.get(key).and_then(Value::as_f64);
        let input = price("input").unwrap_or(0.0);
        let read = price("cached").filter(|p| *p > 0.0).unwrap_or(input);
        let write = price("cache_creation").filter(|p| *p > 0.0).unwrap_or(input);
        return Some(Rates(input, price("output").unwrap_or(0.0), read, write));
    }
    if let Some(rates) = names().find_map(|name| table.providers.get(*name)?.get(model)) {
        return Some(*rates);
    }
    let lower = model.to_ascii_lowercase();
    if table.free.iter().any(|namespace| lower.starts_with(namespace.as_str())) {
        return Some(Rates(0.0, 0.0, 0.0, 0.0));
    }
    let base = model.rsplit('/').next().unwrap_or(model);
    table.models.get(base).or_else(|| table.models.get(model)).copied().or_else(|| {
        let base = base.to_ascii_lowercase();
        let hit = |pattern: &str| {
            let pattern = pattern.to_ascii_lowercase();
            matches(&pattern, &base) || matches(&pattern, &lower)
        };
        table.patterns.iter().find(|(pattern, _)| hit(pattern)).map(|(_, rates)| *rates)
    })
}

/// Pola dengan `*`.
fn matches(pattern: &str, text: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else { return pattern == text };
    let Some(mut text) = text.strip_prefix(first) else { return false };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let last = parts.pop().unwrap_or("");
    for part in parts {
        let Some(at) = text.find(part) else { return false };
        text = &text[at + part.len()..];
    }
    text.ends_with(last)
}

impl Rates {
    /// `usage` dalam bentuk kanonik: `prompt_tokens` sudah termasuk token cache, dan
    /// `completion_tokens` sudah termasuk token berpikir.
    pub fn cost(&self, usage: &Value) -> f64 {
        let count = |key: &str| usage[key].as_f64().unwrap_or(0.0).max(0.0);
        let (read, write) = (count("cached_tokens"), count("cache_creation_input_tokens"));
        let plain = (count("prompt_tokens") - read - write).max(0.0);
        (plain * self.0 + count("completion_tokens") * self.1 + read * self.2 + write * self.3) / 1e6
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_price_is_found_by_provider_name_then_model_then_pattern() {
        let none = Value::Null;
        assert_eq!(rates(&none, "claude", "claude-sonnet-4-6"), Some(Rates(3.0, 15.0, 0.3, 3.75)));
        assert_eq!(rates(&none, "openrouter", "anthropic/claude-sonnet-4-6"), rates(&none, "claude", "claude-sonnet-4-6"));
        // Tabelnya memakai alias `gh`, koneksinya memakai id `github`.
        let model = table().providers["gh"].keys().next().unwrap();
        assert_eq!(rates(&none, "github", model), Some(table().providers["gh"][model]));
        assert!(rates(&none, "xai", "grok-99").is_some());
        assert_eq!(rates(&none, "cline", "cline-free/deepseek-chat").unwrap().cost(&json!({ "prompt_tokens": 9 })), 0.0);
        assert_eq!(rates(&none, "lokal", "model-buatan-sendiri"), None);
        let own = json!({ "lokal": { "model-buatan-sendiri": { "input": 1.0, "output": 2.0 } } });
        assert_eq!(rates(&own, "lokal", "model-buatan-sendiri"), Some(Rates(1.0, 2.0, 1.0, 1.0)));
    }

    #[test]
    fn cached_tokens_are_not_charged_twice() {
        let usage = json!({
            "prompt_tokens": 1_000_000, "cached_tokens": 600_000,
            "cache_creation_input_tokens": 100_000, "completion_tokens": 200_000,
        });
        let cost = Rates(3.0, 15.0, 0.3, 3.75).cost(&usage);
        assert!((cost - (0.3 * 3.0 + 0.2 * 15.0 + 0.6 * 0.3 + 0.1 * 3.75)).abs() < 1e-9, "{cost}");
    }

    #[test]
    fn star_patterns() {
        assert!(matches("a-*-c*", "a-b-cd") && matches("*", "x") && matches("a", "a"));
        assert!(!matches("a-*-c", "a-b-cd") && !matches("a*", "ba"));
    }
}
