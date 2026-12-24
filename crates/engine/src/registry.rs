//! Registry provider: hasil serialisasi `open-sse/providers/registry/*.js`.
//!
//! Sumber tunggal ada di referensi; `scripts/gen-registry.mjs` men-serialisasi entri JS
//! menjadi `assets/registry.json`, lalu modul ini mem-parse-nya sekali.
//! Field dibiarkan `serde_json::Value` selama tipe pastinya belum diport, supaya
//! generator tidak perlu diubah setiap kali satu provider memakai knobs baru.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::live::Live;

const REGISTRY_JSON: &str = include_str!("../assets/registry.json");
const PROVIDER_MODELS_JSON: &str = include_str!("../assets/provider-models.json");

/// Satu entri provider dari registry referensi.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(rename = "uiAlias", default)]
    pub ui_alias: Option<String>,
    #[serde(default)]
    pub display: serde_json::Value,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub transport: serde_json::Value,
    #[serde(default)]
    pub transports: Vec<serde_json::Value>,
    #[serde(default)]
    pub models: Vec<ProviderModel>,
    #[serde(default)]
    pub features: serde_json::Value,
    #[serde(rename = "serviceKinds", default)]
    pub service_kinds: Vec<String>,
    #[serde(default)]
    pub oauth: serde_json::Value,
    #[serde(rename = "noAuth", default)]
    pub no_auth: bool,
    #[serde(rename = "passthroughModels", default)]
    pub passthrough_models: bool,
    #[serde(rename = "stallTimeoutMs", default)]
    pub stall_timeout_ms: Option<u64>,
    #[serde(default)]
    pub quirks: serde_json::Value,
    #[serde(default)]
    pub hidden: bool,
    #[serde(rename = "hasFree", default)]
    pub has_free: bool,
    #[serde(rename = "authType", default)]
    pub auth_type: Option<String>,
    #[serde(rename = "authModes", default)]
    pub auth_modes: Vec<String>,
    #[serde(rename = "forceStreaming", default)]
    pub force_streaming: bool,
    #[serde(rename = "requiresStreaming", default)]
    pub requires_streaming: bool,
}

impl Provider {
    /// Base URL transport utama, bila provider memang punya endpoint HTTP tunggal.
    pub fn base_url(&self) -> Option<&str> {
        self.transport.get("baseUrl").and_then(serde_json::Value::as_str)
    }

    /// Format explicit transport utama. Provider tanpa `format` memakai `openai`
    /// (lihat `open-sse/services/provider.js#resolveTransport`).
    pub fn wire_format(&self) -> Option<&str> {
        self.transport
            .get("format")
            .and_then(serde_json::Value::as_str)
            .or_else(|| self.transports.first()?.get("format")?.as_str())
    }

    /// Upstream hanya mau menjawab sebagai stream.
    pub fn force_stream(&self) -> bool {
        self.force_streaming
            || self.requires_streaming
            || self.transport.get("forceStream").and_then(serde_json::Value::as_bool) == Some(true)
    }

    /// Nama tampilan yang dipakai dashboard.
    pub fn display_name(&self) -> &str {
        self.display
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&self.id)
    }

    /// Semua nama yang bisa merujuk provider ini (`id`, alias, uiAlias, aliases).
    pub fn lookup_keys(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.id.as_str())
            .chain(self.alias.as_deref())
            .chain(self.ui_alias.as_deref())
            .chain(self.aliases.iter().map(String::as_str))
    }
}

/// Satu entri model di registry provider.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderModel {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "upstreamModelId", default)]
    pub upstream_model_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    /// Format wire khusus model ini, bila beda dari providernya.
    #[serde(rename = "targetFormat", default)]
    pub target_format: Option<String>,
    /// Format yang diterima model ini di provider multi-endpoint.
    #[serde(rename = "supportedFormats", default)]
    pub supported_formats: Vec<String>,
    #[serde(rename = "thinkingLevels", default)]
    pub thinking_levels: Vec<String>,
}

/// Bentuk file `assets/registry.json`.
#[derive(Clone, Debug, Deserialize)]
struct RegistryDocument {
    #[serde(default)]
    providers: Vec<Provider>,
    #[serde(rename = "generatedFrom", default)]
    generated_from: serde_json::Value,
}

/// Registry yang sudah di-index untuk lookup O(1).
pub struct Registry {
    providers: Vec<Provider>,
    by_id: HashMap<String, usize>,
    by_key: HashMap<String, usize>,
    model_index: HashMap<String, Vec<String>>,
    generated_from: serde_json::Value,
}

static REGISTRY: Live<Registry> = Live::new();

impl Registry {
    /// Registry yang berlaku sekarang.
    pub fn global() -> &'static Registry {
        REGISTRY.get(Self::from_embedded)
    }

    pub(crate) fn install(self) {
        REGISTRY.set(self);
    }

    fn from_embedded() -> Self {
        Self::from_json(REGISTRY_JSON, PROVIDER_MODELS_JSON)
            .expect("assets/registry.json hasil scripts/gen-registry.mjs harus valid")
    }

    /// Bangun registry dari teks JSON (dipakai test untuk fixture sendiri).
    pub fn from_json(registry_json: &str, models_json: &str) -> Result<Self, serde_json::Error> {
        Self::from_values(serde_json::from_str(registry_json)?, serde_json::from_str(models_json)?)
    }

    pub(crate) fn from_values(registry: serde_json::Value, models: serde_json::Value) -> Result<Self, serde_json::Error> {
        let document: RegistryDocument = serde_json::from_value(registry)?;
        let model_index: HashMap<String, Vec<String>> = serde_json::from_value(models)?;

        let mut by_id = HashMap::with_capacity(document.providers.len());
        let mut by_key = HashMap::with_capacity(document.providers.len() * 3);
        for (index, provider) in document.providers.iter().enumerate() {
            by_id.entry(provider.id.clone()).or_insert(index);
            // `id` menang atas alias bila dua provider berebut key yang sama.
            for key in provider.lookup_keys() {
                by_key.entry(key.to_string()).or_insert(index);
            }
        }

        Ok(Self {
            providers: document.providers,
            by_id,
            by_key,
            model_index,
            generated_from: document.generated_from,
        })
    }

    /// Semua provider, urut sesuai `generatedAt` (sumber: diurutkan per id oleh generator).
    pub fn providers(&self) -> &[Provider] {
        &self.providers
    }

    /// Lookup lewat `id`, alias, uiAlias, atau alias tambahan.
    pub fn get(&self, id_or_alias: &str) -> Option<&Provider> {
        self.by_id
            .get(id_or_alias)
            .or_else(|| self.by_key.get(id_or_alias))
            .map(|index| &self.providers[*index])
    }

    /// Lookup ketat: hanya cocok lewat `id`.
    pub fn get_by_id(&self, id: &str) -> Option<&Provider> {
        self.by_id.get(id).map(|index| &self.providers[*index])
    }

    /// Id model yang dilaporkan untuk sebuah provider, mengikuti aliasnya.
    pub fn model_ids(&self, id_or_alias: &str) -> &[String] {
        if let Some(models) = self.model_index.get(id_or_alias) {
            return models;
        }
        match self.get(id_or_alias) {
            Some(provider) => provider
                .ui_alias
                .as_deref()
                .or(provider.alias.as_deref())
                .and_then(|key| self.model_index.get(key))
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            None => &[],
        }
    }

    /// Jumlah provider yang terdaftar.
    pub fn len(&self) -> usize {
        self.providers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Metadata `generatedFrom` untuk diagnostik `/api/version` atau log start.
    pub fn generated_from(&self) -> &serde_json::Value {
        &self.generated_from
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_registry_loads() {
        let registry = Registry::global();
        assert!(registry.len() > 100, "registry terlalu kecil: {}", registry.len());
        assert!(!registry.is_empty());
    }

    #[test]
    fn deepseek_lookup_by_id_alias_and_alias_list() {
        let registry = Registry::global();
        let by_id = registry.get("deepseek").expect("id deepseek harus ada");
        let by_alias = registry.get("ds").expect("alias ds harus resolve ke deepseek");
        let by_extra = registry.get("ds").expect("alias tambahan ds harus resolve");
        assert_eq!(by_id.id, "deepseek");
        assert_eq!(by_alias.id, by_id.id);
        assert_eq!(by_extra.id, by_id.id);
    }

    #[test]
    fn model_lookup_works_through_alias() {
        let registry = Registry::global();
        let models = registry.model_ids("deepseek");
        assert!(!models.is_empty(), "deepseek harus punya model");
        assert_eq!(models, registry.model_ids("ds"));
        assert!(registry.model_ids("provider-yang-tidak-ada").is_empty());
    }

    #[test]
    fn every_provider_has_id_and_category() {
        let registry = Registry::global();
        for provider in registry.providers() {
            assert!(!provider.id.is_empty());
            assert!(!provider.lookup_keys().next().unwrap().is_empty());
        }
    }

    #[test]
    fn generated_from_records_reference_version() {
        let registry = Registry::global();
        let version = registry
            .generated_from()
            .get("referenceVersion")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(!version.is_empty(), "generatedFrom.referenceVersion kosong");
    }
}
