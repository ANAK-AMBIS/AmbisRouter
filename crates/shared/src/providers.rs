//! Katalog dashboard: provider yang bisa ditambahkan beserta modelnya.
//!
//! `assets/catalog.json` dibuat `scripts/gen-provider-catalog.mjs`. Isinya bisa diganti saat
//! program berjalan lewat [`install`]; data yang diganti sengaja tidak dibebaskan, karena
//! request yang sedang jalan masih memegangnya dan pergantiannya jarang.

use std::collections::BTreeMap;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderPreset {
    pub id: String,
    pub name: String,
    pub alias: String,
    pub category: String,
    pub auth_type: String,
    pub auth_modes: Vec<String>,
    pub base_url: String,
    /// Alamat daftar model yang dijawab dengan API key; kosong kalau tidak ada.
    #[serde(default)]
    pub models_url: String,
    pub service_kinds: Vec<String>,
    pub hidden: bool,
    pub has_free: bool,
    pub priority: u32,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelPreset {
    pub id: String,
    pub name: String,
    /// Kosong untuk model chat.
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Catalog {
    pub presets: Vec<ProviderPreset>,
    /// Kuncinya alias provider.
    pub models: BTreeMap<String, Vec<ModelPreset>>,
}

static CATALOG: RwLock<Option<&'static Catalog>> = RwLock::new(None);

pub fn catalog() -> &'static Catalog {
    if let Some(catalog) = *CATALOG.read().unwrap_or_else(|e| e.into_inner()) {
        return catalog;
    }
    let mut current = CATALOG.write().unwrap_or_else(|e| e.into_inner());
    *current.get_or_insert_with(|| {
        let built_in = serde_json::from_str(include_str!("../assets/catalog.json"));
        Box::leak(Box::new(built_in.expect("assets/catalog.json harus valid")))
    })
}

/// Ganti katalog untuk pemanggilan berikutnya.
pub fn install(catalog: Catalog) {
    *CATALOG.write().unwrap_or_else(|e| e.into_inner()) = Some(Box::leak(Box::new(catalog)));
}

/// Semua provider yang ditampilkan 9router di halaman Add provider.
pub fn visible() -> impl Iterator<Item = &'static ProviderPreset> {
    catalog().presets.iter().filter(|p| !p.hidden)
}

pub fn get(id_or_alias: &str) -> Option<&'static ProviderPreset> {
    catalog().presets.iter().find(|p| p.id == id_or_alias || p.alias == id_or_alias)
}

pub fn models_for(provider: &str) -> &'static [ModelPreset] {
    let models = &catalog().models;
    let own = models.get(provider).or_else(|| models.get(&get(provider)?.alias));
    own.map(Vec::as_slice).unwrap_or_default()
}
