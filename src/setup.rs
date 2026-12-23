//! Penyiapan saat start: password dashboard acak dan API key pertama, supaya instalasi baru
//! tidak pernah terbuka dan tidak pernah memakai password bawaan.

use crate::{dashboard_auth, BridgeError, Settings, WritableConfigStore};
use serde_json::{json, Value};

/// Nilai yang baru dibuat; ditampilkan sekali di terminal, tidak pernah masuk log.
#[derive(Debug, Default)]
pub struct FirstRun {
    pub password: Option<String>,
    pub api_key: Option<String>,
}

/// Lengkapi pengaturan akses yang belum ada. Pilihan yang sudah tersimpan tidak diubah.
/// Config yang gagal dibaca menghasilkan error, bukan ditimpa.
pub fn ensure_access(config: &dyn WritableConfigStore) -> Result<FirstRun, BridgeError> {
    let mut snap = config.load()?;
    let mut created = FirstRun::default();
    let mut changed = false;

    if !dashboard_auth::has_password(&snap) {
        let chosen = std::env::var("INITIAL_PASSWORD").ok().filter(|p| !p.is_empty());
        let password = chosen.clone().unwrap_or_else(|| crate::secrets::random_text(16));
        set_extra(&mut snap.settings, "password", json!(dashboard_auth::hash_password(&password)?));
        if chosen.is_none() {
            created.password = Some(password);
        }
        changed = true;
    }
    if snap.settings.extra.get("requireLogin").is_none() {
        set_extra(&mut snap.settings, "requireLogin", json!(true));
        changed = true;
    }
    if snap.api_keys.is_empty() {
        let key = crate::admin_api::keys::new_key(None, Some("default".into()));
        created.api_key = Some(key.key.clone());
        snap.api_keys.push(key);
        changed = true;
    }

    if changed {
        config.save(&snap)?;
    }
    Ok(created)
}

/// `ambis-router reset-password`: jalan keluar kalau password terlupa.
pub fn reset_password(config: &dyn WritableConfigStore) -> Result<String, BridgeError> {
    let mut snap = config.load()?;
    let password = crate::secrets::random_text(16);
    set_extra(&mut snap.settings, "password", json!(dashboard_auth::hash_password(&password)?));
    config.save(&snap)?;
    Ok(password)
}

/// Password dan wajib-login milik instalasi ini. Data dari luar (impor, restore, form dashboard)
/// tidak boleh menghapus password; `requireLogin` hanya berubah kalau dikirim eksplisit.
pub fn keep_access(next: &mut Settings, current: &Settings) {
    if let Some(map) = next.extra.as_object_mut() {
        for key in ["password", "passwordHash", "hasPassword", "oidcConfigured"] {
            map.remove(key);
        }
    }
    for key in ["password", "passwordHash"] {
        if let Some(value) = current.extra.get(key) {
            set_extra(next, key, value.clone());
        }
    }
    if !next.extra.get("requireLogin").is_some_and(Value::is_boolean) {
        if let Some(value) = current.extra.get("requireLogin") {
            set_extra(next, "requireLogin", value.clone());
        }
    }
}

pub(crate) fn set_extra(settings: &mut Settings, key: &str, value: Value) {
    if !settings.extra.is_object() {
        settings.extra = json!({});
    }
    settings.extra[key] = value;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_store::JsonConfigStore;
    use crate::ConfigStore;
    use std::path::PathBuf;

    fn store(tag: &str) -> JsonConfigStore {
        let dir = std::env::temp_dir().join(format!("ambis-setup-{tag}-{}", crate::secrets::random_text(8)));
        JsonConfigStore::new(dir.join("ambis-config.json"), PathBuf::new())
    }

    #[test]
    fn first_run_creates_password_and_key_once() {
        let store = store("first");
        let first = ensure_access(&store).unwrap();
        let password = first.password.unwrap();
        assert_eq!(password.len(), 16);
        let snap = store.load().unwrap();
        let hash = snap.settings.extra["password"].as_str().unwrap();
        assert!(bcrypt::verify(&password, hash).unwrap());
        assert_eq!(snap.settings.extra["requireLogin"], true);
        assert!(snap.settings.require_api_key);
        assert_eq!(snap.api_keys[0].key, first.api_key.unwrap());

        let second = ensure_access(&store).unwrap();
        assert!(second.password.is_none() && second.api_key.is_none());
        let _ = std::fs::remove_dir_all(store.path.parent().unwrap());
    }

    #[test]
    fn broken_config_is_an_error_not_overwritten() {
        let store = store("broken");
        std::fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        std::fs::write(&store.path, "{ rusak").unwrap();
        assert!(ensure_access(&store).is_err());
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), "{ rusak");
        let _ = std::fs::remove_dir_all(store.path.parent().unwrap());
    }

    #[test]
    fn keep_access_ignores_foreign_password() {
        let mut current = Settings::default();
        set_extra(&mut current, "password", json!("milik-sendiri"));
        set_extra(&mut current, "requireLogin", json!(true));
        let mut next = Settings::default();
        set_extra(&mut next, "password", json!("dari-luar"));
        keep_access(&mut next, &current);
        assert_eq!(next.extra["password"], "milik-sendiri");
        assert_eq!(next.extra["requireLogin"], true);
    }
}
