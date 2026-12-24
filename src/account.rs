//! Memilih akun: urutan prioritas atau bergiliran, dan akun mana yang sedang istirahat.
//!
//! Semua keadaan di sini hanya di memori. Akun yang tersandung diistirahatkan per model, dan
//! login ulang (kredensial berubah) langsung mengakhiri istirahatnya.

use crate::contracts::{Connection, Settings, Snapshot};
use ambis_engine::fallback::{self, Rest};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const DEFAULT_STICKY: u64 = 3;

/// Satu kunci: akun ini tidak dipakai untuk satu model (atau semuanya) sampai `until`.
#[derive(Clone, Debug)]
struct Lock {
    until: Instant,
    credential: u64,
    status: u16,
    message: String,
}

#[derive(Default)]
struct State {
    /// id koneksi → model (`""` = semua model) → kunci.
    locks: HashMap<String, HashMap<String, Lock>>,
    levels: HashMap<String, u32>,
    /// id koneksi → kapan terakhir dipakai, sebagai nomor urut.
    last_used: HashMap<String, u64>,
    /// provider → akun yang sedang dapat giliran dan berapa kali sudah dipakai.
    turns: HashMap<String, (String, u64)>,
    clock: u64,
}

/// Keadaan istirahat satu akun, untuk dashboard.
#[derive(Clone, Debug)]
pub struct Resting {
    pub remaining: Duration,
    pub status: u16,
    pub message: String,
    /// Kosong berarti semua model.
    pub models: Vec<String>,
}

#[derive(Default)]
pub struct Accounts {
    state: Mutex<State>,
}

impl Accounts {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Akun yang siap dipakai untuk `model`, berurutan, dan yang sedang istirahat mulai dari yang
    /// paling cepat pulih. `pool` berisi akun aktif milik satu provider.
    pub fn order(
        &self,
        settings: &Settings,
        provider: &str,
        model: &str,
        mut pool: Vec<Connection>,
    ) -> (Vec<Connection>, Vec<Connection>) {
        let state = self.state();
        pool.retain(|c| allows_model(c, model));
        pool.sort_by(|a, b| rank(a).cmp(&rank(b)));
        let (mut ready, mut resting) = (Vec::new(), Vec::new());
        for conn in pool {
            match state.locked_until(&conn, model) {
                Some(until) => resting.push((until, conn)),
                None => ready.push(conn),
            }
        }
        resting.sort_by_key(|(until, _)| *until);
        if let Some(sticky) = round_robin(settings, provider) {
            // Yang paling lama menganggur di depan, kecuali giliran akun sekarang belum habis.
            ready.sort_by_key(|c| state.last_used.get(&c.id).copied().unwrap_or(0));
            if let Some((id, used)) = state.turns.get(provider) {
                if let Some(at) = ready.iter().position(|c| c.id == *id).filter(|_| *used < sticky) {
                    let current = ready.remove(at);
                    ready.insert(0, current);
                }
            }
        }
        (ready, resting.into_iter().map(|(_, conn)| conn).collect())
    }

    /// Akun terbaik untuk endpoint yang hanya mencoba satu akun per provider.
    pub fn pick(&self, snap: &Snapshot, provider: &str, model: &str) -> Option<Connection> {
        let pool = snap.connections.iter().filter(|c| c.is_active && c.provider == provider).cloned();
        let (ready, _) = self.order(&snap.settings, provider, model, pool.collect());
        let conn = ready.into_iter().next()?;
        self.used(&conn);
        Some(conn)
    }

    /// Akun ini baru saja dipakai; menggeser giliran round-robin.
    pub fn used(&self, conn: &Connection) {
        let mut state = self.state();
        state.clock += 1;
        let now = state.clock;
        state.last_used.insert(conn.id.clone(), now);
        let turn = state.turns.entry(conn.provider.clone()).or_default();
        if turn.0 == conn.id {
            turn.1 += 1;
        } else {
            *turn = (conn.id.clone(), 1);
        }
    }

    /// Catat kegagalan. `false` berarti akunnya tidak bersalah dan akun lain tidak akan menolong.
    pub fn failed(
        &self,
        conn: &Connection,
        model: &str,
        status: u16,
        message: &str,
        retry_after: Option<&str>,
    ) -> bool {
        let reported = retry_after.and_then(fallback::parse_retry_after);
        let mut state = self.state();
        let level = state.levels.get(&conn.id).copied().unwrap_or(0);
        let Some(rest) = fallback::classify(&conn.provider, status, message, reported, level) else {
            return false;
        };
        let Rest { cooldown, level, whole_account } = rest;
        // Akun yang dicoba selagi istirahat tidak dihukum dua kali.
        if state.locked_until(conn, model).is_some() && reported.is_none() {
            return true;
        }
        if let Some(level) = level {
            state.levels.insert(conn.id.clone(), level);
        }
        let lock = Lock {
            until: Instant::now() + cooldown,
            credential: fingerprint(conn),
            status,
            message: message.chars().take(200).collect(),
        };
        let model = if whole_account { "" } else { model };
        state.locks.entry(conn.id.clone()).or_default().insert(model.to_owned(), lock);
        true
    }

    /// Request berhasil: kunci model ini dan kunci akun dilepas.
    pub fn succeeded(&self, conn: &Connection, model: &str) {
        let mut state = self.state();
        let now = Instant::now();
        let clean = match state.locks.get_mut(&conn.id) {
            Some(locks) => {
                locks.retain(|name, lock| !name.is_empty() && name != model && lock.until > now);
                locks.is_empty()
            }
            None => true,
        };
        if clean {
            state.locks.remove(&conn.id);
            state.levels.remove(&conn.id);
        }
    }

    /// Berapa lama lagi akun ini bisa dipakai untuk `model`.
    pub fn wait_for(&self, conn: &Connection, model: &str) -> Option<Duration> {
        let until = self.state().locked_until(conn, model)?;
        Some(until.saturating_duration_since(Instant::now()))
    }

    pub fn resting(&self, conn: &Connection) -> Option<Resting> {
        let state = self.state();
        let now = Instant::now();
        let credential = fingerprint(conn);
        let mut active: Vec<_> = state
            .locks
            .get(&conn.id)?
            .iter()
            .filter(|(_, lock)| lock.until > now && lock.credential == credential)
            .collect();
        active.sort_by_key(|(name, lock)| (!name.is_empty(), std::cmp::Reverse(lock.until)));
        let (first, lock) = active.first()?;
        let models = if first.is_empty() { Vec::new() } else { active.iter().map(|(m, _)| m.to_string()).collect() };
        Some(Resting {
            remaining: lock.until - now,
            status: lock.status,
            message: lock.message.clone(),
            models,
        })
    }
}

impl State {
    fn locked_until(&self, conn: &Connection, model: &str) -> Option<Instant> {
        let locks = self.locks.get(&conn.id)?;
        let credential = fingerprint(conn);
        [model, ""]
            .iter()
            .filter_map(|name| locks.get(*name))
            .filter(|lock| lock.credential == credential && lock.until > Instant::now())
            .map(|lock| lock.until)
            .max()
    }
}

/// Seperti 9router: angka kecil lebih dulu, dan yang belum diatur (0) di belakang.
fn rank(conn: &Connection) -> (i32, &str) {
    (if conn.priority > 0 { conn.priority } else { 999 }, &conn.id)
}

/// Akun Codex bisa dibatasi ke model tertentu.
fn allows_model(conn: &Connection, model: &str) -> bool {
    let enabled = conn.data.pointer("/providerSpecificData/enabledModels").and_then(|v| v.as_array());
    match enabled.filter(|list| !list.is_empty() && conn.provider == "codex" && !model.is_empty()) {
        Some(list) => list.iter().any(|m| m == model),
        None => true,
    }
}

fn fingerprint(conn: &Connection) -> u64 {
    let mut hasher = DefaultHasher::new();
    for key in ["apiKey", "accessToken"] {
        conn.data[key].as_str().hash(&mut hasher);
    }
    hasher.finish()
}

/// Batas pemakaian berturut-turut kalau provider ini bergiliran antar akun.
fn round_robin(settings: &Settings, provider: &str) -> Option<u64> {
    let own = &settings.extra["providerStrategies"][provider];
    let strategy = own["fallbackStrategy"].as_str().or_else(|| settings.extra["fallbackStrategy"].as_str())?;
    let sticky = |v: &serde_json::Value| v.as_u64().filter(|n| *n > 0);
    (strategy == "round-robin").then(|| {
        sticky(&own["stickyRoundRobinLimit"])
            .or_else(|| sticky(&settings.extra["stickyRoundRobinLimit"]))
            .unwrap_or(DEFAULT_STICKY)
    })
}
