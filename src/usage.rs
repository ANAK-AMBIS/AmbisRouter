//! Usage writer — append `UsageEvent` satu baris JSON per event.

use crate::contracts::{BridgeError, UsageEvent, UsageWriter};
use crate::Components;
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub struct JsonlUsageWriter {
    pub path: PathBuf,
    /// Dua jawaban bisa selesai bersamaan; barisnya tidak boleh bercampur.
    writing: Mutex<()>,
}

impl JsonlUsageWriter {
    pub fn new(path: PathBuf) -> Self {
        Self { path, writing: Mutex::new(()) }
    }
}

impl UsageWriter for JsonlUsageWriter {
    fn record(&self, event: UsageEvent) -> Result<(), BridgeError> {
        let line = serde_json::to_string(&event)? + "\n";
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        Ok(())
    }
}

/// Catatan satu request `/v1`: dibuat saat akun dipilih, diisi saat jawaban selesai.
pub struct Recorder {
    writer: Arc<dyn UsageWriter>,
    event: UsageEvent,
    started: Instant,
}

impl Recorder {
    pub fn new(
        state: &Components,
        model: &str,
        provider: &str,
        connection_id: Option<&str>,
        started: Instant,
    ) -> Self {
        let event = UsageEvent {
            ts_ms: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis()),
            model: model.to_owned(),
            provider: provider.to_owned(),
            connection_id: connection_id.map(str::to_owned),
            status: 0,
            latency_ms: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            cached_tokens: 0,
            saved_tokens: 0,
        };
        Self { writer: state.usage.clone(), event, started }
    }

    /// `usage` dalam bentuk kanonik engine; `None` berarti tidak ada token yang terpakai.
    pub fn record(mut self, status: u16, usage: Option<&Value>) {
        let count = |key: &str| usage.and_then(|u| u[key].as_u64()).unwrap_or(0);
        self.event.status = status;
        self.event.latency_ms = self.started.elapsed().as_millis() as u64;
        self.event.prompt_tokens = count("prompt_tokens");
        self.event.completion_tokens = count("completion_tokens");
        self.event.cached_tokens = count("cached_tokens");
        if let Err(e) = self.writer.record(self.event) {
            tracing::warn!(error = %e, "catatan pemakaian gagal ditulis");
        }
    }
}

pub fn read_events(path: &Path) -> Result<Vec<UsageEvent>, BridgeError> {
    let file = fs::File::open(path)?;
    let mut events = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        // Satu baris rusak (mati listrik, versi lama) tidak boleh menghilangkan seluruh riwayat.
        match serde_json::from_str(line.trim_start_matches('\u{feff}')) {
            Ok(event) => events.push(event),
            Err(_) if line.trim().is_empty() => {}
            Err(error) => tracing::warn!(%error, "baris catatan pemakaian dilewati"),
        }
    }
    Ok(events)
}
