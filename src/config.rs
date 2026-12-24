use crate::contracts::{ConfigStore, Snapshot};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct ConfigLoader {
    store: Arc<dyn ConfigStore>,
    ttl: Duration,
    cache: Mutex<(Option<Instant>, Arc<Snapshot>)>,
}

impl ConfigLoader {
    pub fn new(store: Arc<dyn ConfigStore>, ttl: Duration) -> Self {
        Self {
            store,
            ttl,
            cache: Mutex::new((None, Arc::new(Snapshot::default()))),
        }
    }

    /// Dipanggil setelah CRUD API menulis config agar perubahan langsung terlihat.
    pub fn invalidate(&self) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.0 = None;
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        // ponytail: lock ditahan selama load; ganti double-check + once kalau load perlu konkuren.
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = cache.0.map_or(false, |t| t.elapsed() < self.ttl);
        if fresh {
            return Arc::clone(&cache.1);
        }
        match self.store.load() {
            Ok(snap) => {
                *cache = (Some(Instant::now()), Arc::new(snap));
                Arc::clone(&cache.1)
            }
            Err(error) => {
                tracing::error!(%error, "config gagal dibaca; memakai yang terakhir");
                Arc::clone(&cache.1)
            }
        }
    }
}
