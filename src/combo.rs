//! Combo: satu nama untuk beberapa model. Modul ini menentukan urutan modelnya; menggabungkan
//! jawaban (fusion) dan bertanya ke model pemilih (smart) ada di [`crate::ensemble`].

use crate::contracts::{Route, Settings};
use ambis_engine::modality::Media;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const SESSION_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const MAX_SESSIONS: usize = 5000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Urutan di daftar; model berikutnya hanya dipakai saat yang di depannya gagal.
    Fallback,
    /// Model pertama bergiliran.
    RoundRobin,
    /// Semua model menjawab, lalu satu model menulis jawaban akhir.
    Fusion,
    /// Satu model kecil memilih model yang paling cocok.
    Smart,
}

/// Setelan 9router di `settings.comboStrategies[nama]`.
pub fn config<'a>(settings: &'a Settings, combo: &str) -> &'a Value {
    &settings.extra["comboStrategies"][combo]
}

pub fn strategy(settings: &Settings, combo: &str) -> Strategy {
    let own = config(settings, combo)["fallbackStrategy"].as_str().filter(|s| !s.is_empty());
    match own.unwrap_or(&settings.combo_strategy) {
        "round-robin" | "round_robin" => Strategy::RoundRobin,
        "fusion" => Strategy::Fusion,
        "smart" => Strategy::Smart,
        _ => Strategy::Fallback,
    }
}

#[derive(Default)]
pub struct Combos {
    /// Nama combo → (model yang dapat giliran, berapa kali sudah dipakai).
    turns: Mutex<HashMap<String, (usize, usize)>>,
    /// (combo, sesi klien) → model pilihan, supaya cache prompt tetap hangat.
    sessions: Mutex<HashMap<(String, String), (Route, Instant)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Combos {
    /// Buang duplikat, putar giliran, lalu dahulukan model yang bisa membaca lampiran di `body`.
    pub fn order(&self, routes: Vec<Route>, settings: &Settings, body: &Value) -> Vec<Route> {
        let mut seen = HashSet::new();
        let mut routes: Vec<Route> = routes
            .into_iter()
            .filter(|r| !r.model.is_empty())
            .filter(|r| seen.insert((r.provider.clone(), r.model.clone())))
            .collect();
        let combo = routes.first().and_then(|r| r.combo_name.clone());
        if let Some(name) = combo.filter(|name| strategy(settings, name) == Strategy::RoundRobin) {
            let limit = settings.combo_sticky_round_robin_limit.max(1);
            let mut turns = lock(&self.turns);
            let (at, used) = turns.entry(name).or_default();
            *at %= routes.len();
            routes.rotate_left(*at);
            *used += 1;
            if *used >= limit {
                (*at, *used) = (*at + 1, 0);
            }
        }
        by_ability(&mut routes, body);
        routes
    }

    /// Model yang dipilih untuk sesi ini sebelumnya, kalau masih anggota combo.
    pub fn session_choice(&self, combo: &str, session: &str, routes: &[Route]) -> Option<Route> {
        let mut sessions = lock(&self.sessions);
        let (route, seen) = sessions.get_mut(&(combo.to_owned(), session.to_owned()))?;
        if seen.elapsed() > SESSION_TTL || !routes.iter().any(|r| same(r, route)) {
            return None;
        }
        *seen = Instant::now();
        Some(route.clone())
    }

    pub fn remember(&self, combo: &str, session: &str, route: &Route) {
        let mut sessions = lock(&self.sessions);
        if sessions.len() >= MAX_SESSIONS {
            sessions.retain(|_, (_, seen)| seen.elapsed() < SESSION_TTL);
        }
        if sessions.len() >= MAX_SESSIONS {
            sessions.clear();
        }
        sessions.insert((combo.to_owned(), session.to_owned()), (route.clone(), Instant::now()));
    }

    pub fn forget(&self, combo: &str, session: &str) {
        lock(&self.sessions).remove(&(combo.to_owned(), session.to_owned()));
    }
}

pub fn same(a: &Route, b: &Route) -> bool {
    (&a.provider, &a.model) == (&b.provider, &b.model)
}

/// Request bergambar: model yang bisa melihat di depan, tanpa membuang yang lain.
pub fn by_ability(routes: &mut [Route], body: &Value) {
    let need = Media::needed_by(body);
    if need.any() && routes.len() > 1 {
        routes.sort_by_key(|r| need.fit(&r.provider, &r.model));
    }
}
