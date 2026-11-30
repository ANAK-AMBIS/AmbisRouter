use crate::contracts::{AccountPicker, Connection, Snapshot};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct CooldownAccountPicker {
    cooldown: Mutex<HashMap<String, Instant>>,
}

impl CooldownAccountPicker {
    pub fn new() -> Self {
        Self {
            cooldown: Mutex::new(HashMap::new()),
        }
    }
}

impl Default for CooldownAccountPicker {
    fn default() -> Self {
        Self::new()
    }
}

impl AccountPicker for CooldownAccountPicker {
    fn pick(&self, snap: &Snapshot, provider: &str) -> Option<Connection> {
        let now = Instant::now();
        let mut cooldown = self.cooldown.lock().unwrap_or_else(|e| e.into_inner());
        // ponytail: cleanup di sini; ganti background sweep kalau map besar.
        cooldown.retain(|_, until| *until > now);

        snap.connections
            .iter()
            .filter(|c| c.provider == provider && c.is_active && !cooldown.contains_key(&c.id))
            .min_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)))
            .cloned()
    }

    fn mark_unavailable(&self, id: &str, duration: Duration) {
        let mut cooldown = self.cooldown.lock().unwrap_or_else(|e| e.into_inner());
        cooldown.insert(id.to_owned(), Instant::now() + duration);
    }
}
