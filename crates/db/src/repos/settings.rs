//! Settings aplikasi (baris tunggal `settings.id = 1`), salinan `repos/settingsRepo.js`.
//!
//! Nilai disimpan sebagai satu objek JSON di kolom `data`. Pembacaan selalu digabung dengan
//! `DEFAULT_SETTINGS` supaya kunci baru otomatis terisi untuk database lama, dan penulisan
//! bersifat baca-gabung-tulis di dalam transaksi agar dua penulis tidak saling menimpa.

use serde_json::{json, Map, Value};

use crate::connection::Connection;
use crate::error::Result;
use crate::helpers::{parse_json, stringify_json};

const DEFAULT_MITM_ROUTER_BASE: &str = "http://localhost:20128";
const DEFAULT_HEADROOM_URL: &str = "http://localhost:8787";

/// Model yang diganti namanya saat memuat settings lama.
const RENAMED_CAPACITY_MODELS: &[(&str, &str)] = &[("oc/mimo-v2.5-free", "oc/mimo-v2.6-flash-free")];

/// Salinan `DEFAULT_SETTINGS` referensi. Urutan tidak penting, isi harus sama.
pub fn default_settings() -> Map<String, Value> {
    let capacity_entry = |enabled: bool| json!({ "enabled": enabled, "roundRobin": false, "models": [] });

    let mut settings = Map::new();
    settings.insert("cloudEnabled".into(), json!(false));
    settings.insert("tunnelEnabled".into(), json!(false));
    settings.insert("tunnelUrl".into(), json!(""));
    settings.insert("tunnelProvider".into(), json!("cloudflare"));
    settings.insert("tailscaleEnabled".into(), json!(false));
    settings.insert("tailscaleUrl".into(), json!(""));
    settings.insert("stickyRoundRobinLimit".into(), json!(3));
    settings.insert("providerStrategies".into(), json!({}));
    settings.insert("quotaVisibility".into(), json!({}));
    settings.insert("comboStrategy".into(), json!("fallback"));
    settings.insert("comboStickyRoundRobinLimit".into(), json!(1));
    settings.insert("comboStrategies".into(), json!({}));
    settings.insert(
        "capacityAdapter".into(),
        json!({
            "vision": capacity_entry(true),
            "pdf": capacity_entry(false),
            "audioInput": capacity_entry(true),
            "videoInput": capacity_entry(false),
        }),
    );
    settings.insert("requireLogin".into(), json!(true));
    settings.insert("requireApiKey".into(), json!(true));
    settings.insert("tunnelDashboardAccess".into(), json!(true));
    settings.insert("authMode".into(), json!("password"));
    settings.insert("ssoType".into(), json!("oidc"));
    settings.insert("oidcIssuerUrl".into(), json!(""));
    settings.insert("oidcClientId".into(), json!(""));
    settings.insert("oidcClientSecret".into(), json!(""));
    settings.insert("oidcScopes".into(), json!("openid profile email"));
    settings.insert("oidcLoginLabel".into(), json!("Sign in with OIDC"));
    settings.insert("samlEntryPoint".into(), json!(""));
    settings.insert("samlIssuer".into(), json!("urn:9router:sp"));
    settings.insert("samlCert".into(), json!(""));
    settings.insert("samlLoginLabel".into(), json!("Sign in with SAML SSO"));
    settings.insert("samlAttributeEmail".into(), json!("email"));
    settings.insert("samlAttributeName".into(), json!("name"));
    settings.insert("enableObservability".into(), json!(false));
    settings.insert("observabilityMaxRecords".into(), json!(1000));
    settings.insert("observabilityBatchSize".into(), json!(20));
    settings.insert("observabilityFlushIntervalMs".into(), json!(5000));
    settings.insert("observabilityMaxJsonSize".into(), json!(5));
    settings.insert("outboundProxyEnabled".into(), json!(false));
    settings.insert("outboundProxyUrl".into(), json!(""));
    settings.insert("outboundNoProxy".into(), json!(""));
    settings.insert("mitmRouterBaseUrl".into(), json!(DEFAULT_MITM_ROUTER_BASE));
    settings.insert("dnsToolEnabled".into(), json!({}));
    settings.insert("rtkEnabled".into(), json!(true));
    settings.insert("headroomEnabled".into(), json!(false));
    settings.insert(
        "headroomUrl".into(),
        json!(std::env::var("HEADROOM_URL").unwrap_or_else(|_| DEFAULT_HEADROOM_URL.to_string())),
    );
    settings.insert("headroomCompressUserMessages".into(), json!(false));
    settings.insert("headroomTimeoutMs".into(), json!(3000));
    settings.insert("cavemanEnabled".into(), json!(false));
    settings.insert("cavemanLevel".into(), json!("full"));
    settings.insert("ponytailEnabled".into(), json!(false));
    settings.insert("ponytailLevel".into(), json!("full"));
    settings.insert("customPromptEnabled".into(), json!(false));
    settings.insert("customPrompt".into(), json!(""));
    settings.insert("pxpipeEnabled".into(), json!(false));
    settings.insert("pxpipeAutoInstall".into(), json!(true));
    settings.insert("pxpipeMinChars".into(), json!(25_000));
    settings.insert("pxpipeTimeoutMs".into(), json!(15_000));
    settings.insert("providerOverrides".into(), json!({}));
    settings
}

/// Gabungkan settings tersimpan di atas default, mengikuti `mergeWithDefaults()`.
///
/// Perbedaan penting dengan penggabungan biasa: pengguna lama yang hanya mengisi
/// `outboundProxyUrl` dianggap sudah mengaktifkan proxy, dan nama model di `capacityAdapter`
/// yang sudah diganti ikut dimigrasikan saat dibaca.
pub fn merge_with_defaults(raw: Map<String, Value>) -> Map<String, Value> {
    let had_proxy_flag = raw.contains_key("outboundProxyEnabled");
    let proxy_url = raw.get("outboundProxyUrl").cloned();

    let mut merged = default_settings();
    for (key, value) in raw {
        merged.insert(key, value);
    }

    // Kunci yang hilang diisi default-nya. `null` yang tersimpan sengaja dipertahankan,
    // sama seperti `{...DEFAULT, ...raw}` di referensi.
    for (key, value) in default_settings() {
        if !merged.contains_key(&key) {
            merged.insert(key, value);
        }
    }

    // Database lama hanya menyimpan URL proxy tanpa flag aktif: URL yang terisi berarti aktif.
    // Flag yang memang tersimpan menyebut `false` tetap dihormati (pengguna mematikannya).
    if !had_proxy_flag {
        let proxy_enabled = proxy_url
            .as_ref()
            .and_then(Value::as_str)
            .map(|url| !url.trim().is_empty())
            .unwrap_or(false);
        if proxy_enabled {
            merged.insert("outboundProxyEnabled".into(), json!(true));
        }
    }

    if let Some(Value::Object(capacity)) = merged.get_mut("capacityAdapter") {
        for (_, entry) in capacity.iter_mut() {
            let Some(models) = entry.get_mut("models").and_then(Value::as_array_mut) else {
                continue;
            };
            for model in models.iter_mut() {
                let Some(name) = model.as_str() else { continue };
                if let Some((_, replacement)) =
                    RENAMED_CAPACITY_MODELS.iter().find(|(old, _)| *old == name)
                {
                    *model = json!(replacement);
                }
            }
        }
    }

    merged
}

/// Settings mentah dari database, tanpa penggabungan default.
pub fn read_raw(connection: &Connection) -> Result<Map<String, Value>> {
    let raw = connection.get_text("SELECT data FROM settings WHERE id = 1", &[])?;
    match parse_json(raw.as_deref(), json!({})) {
        Value::Object(map) => Ok(map),
        _ => Ok(Map::new()),
    }
}

/// Settings lengkap (default + tersimpan).
pub fn get_settings(connection: &Connection) -> Result<Map<String, Value>> {
    Ok(merge_with_defaults(read_raw(connection)?))
}

/// Baca-gabung-tulis atomik. Mengembalikan settings setelah penggabungan.
pub fn update_settings(
    connection: &mut Connection,
    updates: Map<String, Value>,
) -> Result<Map<String, Value>> {
    let next = connection.transaction(|tx| {
        let raw: Option<String> = tx
            .query_row("SELECT data FROM settings WHERE id = 1", [], |row| row.get(0))
            .ok();
        let mut current = match parse_json(raw.as_deref(), json!({})) {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        for (key, value) in &updates {
            current.insert(key.clone(), value.clone());
        }
        tx.execute(
            "INSERT INTO settings(id, data) VALUES(1, ?1) ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            rusqlite::params![stringify_json(&Value::Object(current.clone()))],
        )?;
        Ok(current)
    })?;

    Ok(merge_with_defaults(next))
}

pub fn is_cloud_enabled(connection: &Connection) -> Result<bool> {
    Ok(get_settings(connection)?
        .get("cloudEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

/// URL cloud: setting pengguna → `CLOUD_URL` → `NEXT_PUBLIC_CLOUD_URL`.
pub fn get_cloud_url(connection: &Connection) -> Result<String> {
    let settings = get_settings(connection)?;
    for candidate in [
        settings.get("cloudUrl").and_then(Value::as_str),
        std::env::var("CLOUD_URL").ok().as_deref(),
        std::env::var("NEXT_PUBLIC_CLOUD_URL").ok().as_deref(),
    ] {
        if let Some(url) = candidate.filter(|url| !url.is_empty()) {
            return Ok(url.to_string());
        }
    }
    Ok(String::new())
}

/// Nilai mentah untuk ekspor database; tidak digabung dengan default.
pub fn export_settings(connection: &Connection) -> Result<Map<String, Value>> {
    read_raw(connection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::run_migration;

    fn db() -> Connection {
        let connection = Connection::in_memory().expect("db");
        run_migration(&connection).expect("migrasi");
        connection
    }

    #[test]
    fn defaults_are_returned_for_empty_database() {
        let connection = db();
        let settings = get_settings(&connection).expect("settings");
        assert_eq!(settings.get("comboStrategy"), Some(&json!("fallback")));
        assert_eq!(settings.get("requireApiKey"), Some(&json!(true)));
        assert_eq!(settings.get("mitmRouterBaseUrl"), Some(&json!("http://localhost:20128")));
    }

    #[test]
    fn stored_values_override_defaults() {
        let mut connection = db();
        let mut updates = Map::new();
        updates.insert("comboStrategy".into(), json!("round-robin"));
        update_settings(&mut connection, updates).expect("update");

        let settings = get_settings(&connection).expect("settings");
        assert_eq!(settings.get("comboStrategy"), Some(&json!("round-robin")));
        assert_eq!(settings.get("requireLogin"), Some(&json!(true)));
    }

    #[test]
    fn update_keeps_previously_stored_keys() {
        let mut connection = db();
        let mut first = Map::new();
        first.insert("tunnelUrl".into(), json!("https://a.example"));
        update_settings(&mut connection, first).expect("update 1");

        let mut second = Map::new();
        second.insert("comboStrategy".into(), json!("sticky"));
        update_settings(&mut connection, second).expect("update 2");

        let settings = get_settings(&connection).expect("settings");
        assert_eq!(settings.get("tunnelUrl"), Some(&json!("https://a.example")));
        assert_eq!(settings.get("comboStrategy"), Some(&json!("sticky")));
    }

    #[test]
    fn legacy_proxy_url_without_flag_counts_as_enabled() {
        let mut raw = Map::new();
        raw.insert("outboundProxyUrl".into(), json!("  http://proxy:8080  "));
        let merged = merge_with_defaults(raw);
        assert_eq!(merged.get("outboundProxyEnabled"), Some(&json!(true)));
    }

    #[test]
    fn renamed_capacity_model_is_migrated_on_read() {
        let mut raw = Map::new();
        raw.insert(
            "capacityAdapter".into(),
            json!({ "vision": { "enabled": true, "roundRobin": false, "models": ["oc/mimo-v2.5-free"] } }),
        );
        let merged = merge_with_defaults(raw);
        let models = merged["capacityAdapter"]["vision"]["models"].as_array().unwrap();
        assert_eq!(models[0], json!("oc/mimo-v2.6-flash-free"));
    }

    #[test]
    fn export_returns_raw_not_defaults() {
        let connection = db();
        let exported = export_settings(&connection).expect("ekspor");
        assert!(exported.is_empty(), "database baru tidak punya settings tersimpan");
    }
}
