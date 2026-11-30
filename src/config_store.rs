//! Source of truth baru: `ambis-config.json`. SQLite 9router dipakai saat import awal.

use crate::contracts::{BridgeError, ConfigStore, Snapshot, WritableConfigStore};
use crate::store::SqliteStore;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct JsonConfigStore {
    pub path: PathBuf,
    pub sqlite_path: PathBuf,
    writer: Mutex<()>,
}

impl JsonConfigStore {
    pub fn new(path: PathBuf, sqlite_path: PathBuf) -> Self {
        Self {
            path,
            sqlite_path,
            writer: Mutex::new(()),
        }
    }

    fn read(&self) -> Result<Option<Snapshot>, BridgeError> {
        if !self.path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(&self.path)?;
        Ok(Some(serde_json::from_str(&text)?))
    }

    fn write_atomic(&self, snap: &Snapshot) -> Result<(), BridgeError> {
        let _guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let parent = self.path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(parent) = parent {
            fs::create_dir_all(parent)?;
        }
        let tmp = temp_path(&self.path);
        fs::write(&tmp, serde_json::to_string_pretty(snap)?)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

impl ConfigStore for JsonConfigStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        match self.read()? {
            Some(snap) => Ok(snap),
            None => SqliteStore::new(&self.sqlite_path).load(),
        }
    }
}

impl WritableConfigStore for JsonConfigStore {
    fn save(&self, snap: &Snapshot) -> Result<(), BridgeError> {
        self.write_atomic(snap)
    }

    fn import_from(&self, other: &dyn ConfigStore) -> Result<Snapshot, BridgeError> {
        let snap = other.load()?;
        self.write_atomic(&snap)?;
        Ok(snap)
    }
}
