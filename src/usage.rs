//! Usage writer — append `UsageEvent` satu baris JSON per event.

use crate::contracts::{BridgeError, UsageEvent, UsageWriter};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

pub struct JsonlUsageWriter {
    pub path: PathBuf,
}

impl JsonlUsageWriter {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl UsageWriter for JsonlUsageWriter {
    fn record(&self, event: UsageEvent) -> Result<(), BridgeError> {
        let line = serde_json::to_string(&event)?;
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{line}")?;
        // ponytail: tanpa lock; cukup untuk writer satu-proses. Tambah file lock
        // kalau beberapa proses menulis file yang sama secara konkuren.
        Ok(())
    }
}

pub fn read_events(path: &Path) -> Result<Vec<UsageEvent>, BridgeError> {
    let file = fs::File::open(path)?;
    // ponytail: baris kosong di tengah file dianggap error; writer tidak pernah menulisnya.
    BufReader::new(file)
        .lines()
        .map(|line| {
            let line = line?;
            Ok(serde_json::from_str(line.trim_start_matches('\u{feff}'))?)
        })
        .collect()
}
