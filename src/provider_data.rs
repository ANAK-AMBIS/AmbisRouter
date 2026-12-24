//! Data provider (alamat, model, harga, kemampuan) yang diperbarui tanpa mengganti program.
//!
//! Datanya satu file bertanda tangan di halaman rilis. Tanda tangan diperiksa saat diunduh dan
//! setiap kali dibaca dari folder data, karena alamat provider menentukan ke mana kredensial
//! pengguna dikirim. Data yang lebih lama dari yang sedang dipakai ditolak.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use ambis_engine::data::{self, Info, Tables};
use ambis_release::{open_data, parse_version, DATA_FILE};
use ambis_shared::providers::{self, Catalog};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::update::{self, DAY, VERSION};
use crate::Components;

const MAX_BYTES: usize = 16 * 1024 * 1024;

/// Tempat mengambil data dan kunci untuk memeriksanya.
#[derive(Clone, Debug)]
pub struct Source {
    pub url: String,
    pub key: String,
}

impl Source {
    /// `None` selama kunci rilis belum dibuat.
    pub fn built_in() -> Option<Self> {
        let key = update::public_key();
        // Rilis tersendiri dengan nama tetap, terpisah dari rilis aplikasi.
        let url = format!("{}/download/provider-data/{DATA_FILE}", update::releases());
        (!key.is_empty()).then(|| Self { url, key: key.into() })
    }
}

#[derive(Deserialize)]
struct Bundle {
    info: Info,
    catalog: Catalog,
    #[serde(flatten)]
    tables: Tables,
}

struct State {
    info: Info,
    checked: Option<SystemTime>,
    error: Option<String>,
}

pub struct ProviderData {
    source: Option<Source>,
    file: PathBuf,
    state: Mutex<State>,
}

impl ProviderData {
    /// Pakai data yang pernah diunduh ke `dir`, kalau lebih baru dari bawaan program.
    pub fn open(source: Option<Source>, dir: &Path) -> Self {
        let this = Self {
            source,
            file: dir.join(DATA_FILE),
            state: Mutex::new(State { info: data::built_in(), checked: None, error: None }),
        };
        if let (Some(source), Ok(bytes)) = (&this.source, fs::read(&this.file)) {
            match this.apply(source, &bytes) {
                Ok(true) => tracing::info!("data provider revisi {}", this.state().info.revision),
                // Program yang baru dipasang sudah membawa data yang sama atau lebih baru.
                Ok(false) => drop(fs::remove_file(&this.file)),
                Err(error) => tracing::warn!("data provider tersimpan tidak dipakai: {error}"),
            }
        }
        this
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> Value {
        let state = self.state();
        json!({
            "revision": state.info.revision,
            "source": state.info.source,
            "supported": self.source.is_some(),
            "checkedAt": state.checked.map(|at| chrono::DateTime::<chrono::Utc>::from(at).to_rfc3339()),
            "error": state.error,
        })
    }

    /// Unduh dan langsung pakai data yang lebih baru. `true` kalau datanya berganti.
    pub async fn check(&self) -> Result<bool, String> {
        let source = self.source.as_ref().ok_or("Exe ini tidak punya kunci rilis, jadi datanya tidak diperbarui dari sini.")?;
        let result = self.download(source).await;
        let mut state = self.state();
        state.checked = Some(SystemTime::now());
        state.error = result.as_ref().err().cloned();
        result
    }

    async fn download(&self, source: &Source) -> Result<bool, String> {
        let Some(bytes) = update::small_file(&source.url, MAX_BYTES).await? else {
            return Ok(false);
        };
        if !self.apply(source, &bytes)? {
            return Ok(false);
        }
        // Datanya sudah dipakai; tanpa file ini hanya perlu diunduh lagi setelah restart.
        let partial = self.file.with_extension("baru");
        if let Err(error) = fs::write(&partial, &bytes).and_then(|()| fs::rename(&partial, &self.file)) {
            tracing::warn!("data provider tidak tersimpan: {error}");
        }
        Ok(true)
    }

    /// `false` kalau `bytes` sah tetapi tidak lebih baru.
    fn apply(&self, source: &Source, bytes: &[u8]) -> Result<bool, String> {
        let bundle: Value = serde_json::from_slice(open_data(bytes, &source.key)?)
            .map_err(|e| format!("Data provider rusak: {e}"))?;
        // Umur dan syaratnya dibaca dulu: data untuk versi depan boleh berbentuk lain.
        let info = Info::deserialize(&bundle["info"]).map_err(|e| format!("Data provider rusak: {e}"))?;
        let mut state = self.state();
        if info.revision <= state.info.revision {
            return Ok(false);
        }
        if parse_version(&info.min_version).is_none_or(|needed| Some(needed) > parse_version(VERSION)) {
            return Err(format!("Data provider terbaru butuh AmbisRouter {} atau lebih baru.", info.min_version));
        }
        let bundle: Bundle = serde_json::from_value(bundle).map_err(|e| format!("Data provider rusak: {e}"))?;
        if bundle.catalog.presets.is_empty() {
            return Err("Data provider rusak: katalog kosong".into());
        }
        data::install(bundle.tables).map_err(|e| format!("Data provider rusak: {e}"))?;
        providers::install(bundle.catalog);
        state.info = bundle.info;
        Ok(true)
    }
}

/// Periksa sekali sehari, dengan sakelar yang sama seperti pembaruan aplikasi.
pub async fn keep_fresh(components: Arc<Components>) {
    let Some(data) = components.provider_data.clone().filter(|data| data.source.is_some()) else {
        return;
    };
    tokio::time::sleep(Duration::from_secs(10)).await;
    loop {
        let due = data.state().checked.is_none_or(|at| at.elapsed().is_ok_and(|age| age >= DAY));
        if due && update::may_check(&components) {
            match data.check().await {
                Ok(true) => tracing::info!("data provider diperbarui ke revisi {}", data.state().info.revision),
                Ok(false) => {}
                Err(error) => tracing::warn!("data provider tidak diperbarui: {error}"),
            }
        }
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    }
}
