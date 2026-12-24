//! Data provider sebagai satu paket: registry, daftar model, harga, dan kemampuan model.
//!
//! Yang bawaan ada di `assets/`. Paket yang lebih baru dipasang lewat [`install`] tanpa
//! membangun ulang program; keaslian paketnya sudah diperiksa pemanggil.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{capabilities, pricing, registry::Registry};

/// Asal dan umur data (`assets/data.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    /// Tanggal dan nomor urut, misalnya `2026122401`. Data yang lebih baru angkanya lebih besar.
    pub revision: u64,
    pub source: String,
    /// Versi aplikasi paling lama yang mengerti data ini.
    pub min_version: String,
}

#[derive(Deserialize)]
pub struct Tables {
    registry: Value,
    models: Value,
    pricing: Value,
    capabilities: Value,
}

pub fn built_in() -> Info {
    serde_json::from_str(include_str!("../assets/data.json")).expect("assets/data.json harus valid")
}

/// Pasang semuanya atau tidak sama sekali.
pub fn install(tables: Tables) -> Result<(), String> {
    let bad = |what: &'static str| move |e: serde_json::Error| format!("{what} tidak bisa dibaca: {e}");
    let registry = Registry::from_values(tables.registry, tables.models).map_err(bad("registry"))?;
    if registry.is_empty() {
        return Err("registry kosong".into());
    }
    let pricing = serde_json::from_value(tables.pricing).map_err(bad("harga"))?;
    let capabilities = serde_json::from_value(tables.capabilities).map_err(bad("kemampuan model"))?;
    registry.install();
    pricing::install(pricing);
    capabilities::install(capabilities);
    Ok(())
}
