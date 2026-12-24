//! Impor dari 9router yang terpasang di komputer ini. Database aslinya hanya dibaca.
//!
//! `GET` menunjukkan apa yang akan berubah, `POST` menjalankannya. Data yang sudah ada di sini
//! tidak ditimpa kecuali diminta, dan impor boleh diulang tanpa membuat data ganda.

use crate::store::SqliteStore;
use crate::{reference_database, ApiError, ApiResult, Components, ConfigStore, Snapshot};
use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Default, Deserialize)]
pub struct Options {
    /// Ganti juga data di sini yang isinya berbeda dengan milik 9router.
    #[serde(default)]
    overwrite: bool,
}

/// Hasil perbandingan satu jenis data.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Change {
    pub added: usize,
    /// Sudah ada di sini dengan isi berbeda; hanya diganti kalau `overwrite`.
    pub different: usize,
    pub same: usize,
    /// Nama yang isinya berbeda, untuk ditampilkan sebelum menimpa.
    pub names: Vec<String>,
}

type Report = BTreeMap<&'static str, Change>;

/// GET /api/import/9router — pratinjau; tidak menulis apa pun.
pub async fn preview(State(state): State<Arc<Components>>) -> ApiResult {
    let Some(path) = reference_database() else {
        return Ok(Json(json!({ "found": false })));
    };
    blocking(move || {
        let source = SqliteStore::new(&path);
        let (_, report) = merge(&state.config.load()?, source.load()?, false);
        let history = source.usage_history()?;
        let added = state.db.import_usage(&history, true)?;
        Ok(json!({
            "found": true,
            "path": path,
            "items": report,
            "usage": { "added": added, "same": history.len() - added },
        }))
    })
    .await
}

/// POST /api/import/9router.
pub async fn import_9router(
    State(state): State<Arc<Components>>,
    options: Option<Json<Options>>,
) -> ApiResult {
    let overwrite = options.is_some_and(|Json(options)| options.overwrite);
    let path = reference_database()
        .ok_or_else(|| ApiError::not_found("database 9router tidak ditemukan di komputer ini"))?;
    blocking(move || {
        let source = SqliteStore::new(&path);
        let (imported, history, details) =
            (source.load()?, source.usage_history()?, source.request_details()?);
        let backup: Option<PathBuf> = state.db.backup("import-9router")?;
        let (snap, report) = merge(&state.config.load()?, imported, overwrite);
        state.config.save(&snap)?;
        state.loader.invalidate();
        let added = state.db.import_usage(&history, false)?;
        state.db.import_details(&details)?;
        Ok(json!({
            "items": report,
            "overwrite": overwrite,
            "usage": { "added": added, "same": history.len() - added },
            "backup": backup,
        }))
    })
    .await
}

/// Riwayat 9router bisa ratusan ribu baris; jangan menahan request lain.
async fn blocking(
    work: impl FnOnce() -> Result<Value, ApiError> + Send + 'static,
) -> ApiResult {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ApiError::internal(format!("impor berhenti: {e}")))?
        .map(Json)
}

/// Login, akses jarak jauh, dan API key wajib selalu diputuskan di instalasi ini.
fn local_setting(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["requireapikey", "requirelogin", "authmode", "ssotype"].contains(&key.as_str())
        || ["oidc", "saml", "tunnel", "tailscale", "cloud", "mitm"].iter().any(|p| key.starts_with(p))
        || key.contains("password")
}

/// `Settings` selalu menulis semua fieldnya; nilai kosong berarti belum pernah diatur.
fn unset(key: &str, value: &Value) -> bool {
    value.is_null()
        || value.as_str() == Some("")
        || (key == "comboStickyRoundRobinLimit" && value.as_u64() == Some(0))
}

fn merge(current: &Snapshot, imported: Snapshot, overwrite: bool) -> (Snapshot, Report) {
    let mut next = current.clone();
    let mut report = Report::new();

    report.insert(
        "connections",
        merge_list(
            &mut next.connections,
            imported.connections,
            overwrite,
            |a, b| a.id == b.id,
            |_, _| {},
            |c| {
                let label = c.name.as_ref().or(c.email.as_ref()).unwrap_or(&c.id);
                format!("{} ({label})", c.provider)
            },
        ),
    );
    report.insert(
        "nodes",
        merge_list(
            &mut next.nodes,
            imported.nodes,
            overwrite,
            |a, b| a.id == b.id,
            |_, _| {},
            |n| n.name.clone().unwrap_or_else(|| n.id.clone()),
        ),
    );
    // Nama combo dan isi API key harus unik, jadi itu yang dicocokkan lebih dulu; id di sini tetap.
    report.insert(
        "combos",
        merge_list(
            &mut next.combos,
            imported.combos,
            overwrite,
            |a, b| a.name == b.name,
            |new, old| new.id = old.id.clone(),
            |c| c.name.clone(),
        ),
    );
    report.insert(
        "apiKeys",
        merge_list(
            &mut next.api_keys,
            imported.api_keys,
            overwrite,
            |a, b| a.key == b.key,
            |new, old| new.id = old.id.clone(),
            |k| k.name.clone().unwrap_or_else(|| crate::secrets::mask(&k.key)),
        ),
    );
    report.insert(
        "proxyPools",
        merge_list(
            &mut next.proxy_pools,
            imported.proxy_pools,
            overwrite,
            |a, b| a["id"] == b["id"],
            |_, _| {},
            |p| p["name"].as_str().or(p["id"].as_str()).unwrap_or_default().to_owned(),
        ),
    );
    report.insert(
        "customModels",
        merge_list(
            &mut next.custom_models,
            imported.custom_models,
            overwrite,
            |a, b| ["providerAlias", "id", "type"].iter().all(|k| a[k] == b[k]),
            |_, _| {},
            |m| m["id"].as_str().unwrap_or_default().to_owned(),
        ),
    );
    // Id yang kebetulan sama untuk combo atau key yang berbeda.
    crate::database::make_unique(&mut next);

    report.insert("aliases", merge_map(&mut next.aliases, imported.aliases, overwrite));
    report.insert(
        "disabledModels",
        merge_map(&mut next.disabled_models, imported.disabled_models, overwrite),
    );
    next.mitm_alias.extend(
        imported.mitm_alias.into_iter().filter(|(k, _)| !current.mitm_alias.contains_key(k)),
    );

    let mut pricing: HashMap<String, Value> = entries(&next.pricing);
    report.insert("pricing", merge_map(&mut pricing, entries(&imported.pricing), overwrite));
    if !pricing.is_empty() {
        next.pricing = Value::Object(pricing.into_iter().collect());
    }

    let mut settings = entries(&next.settings.to_value());
    settings.retain(|key, value| local_setting(key) || !unset(key, value));
    let mut from_reference = entries(&imported.settings.to_value());
    from_reference.retain(|key, value| !local_setting(key) && !unset(key, value));
    report.insert("settings", merge_map(&mut settings, from_reference, overwrite));
    next.settings.apply(&Value::Object(settings.into_iter().collect()));

    (next, report)
}

fn entries(value: &Value) -> HashMap<String, Value> {
    let map: Map<String, Value> = value.as_object().cloned().unwrap_or_default();
    map.into_iter().collect()
}

fn merge_list<T: Serialize>(
    here: &mut Vec<T>,
    incoming: Vec<T>,
    overwrite: bool,
    matches: impl Fn(&T, &T) -> bool,
    adopt: impl Fn(&mut T, &T),
    name: impl Fn(&T) -> String,
) -> Change {
    let mut change = Change::default();
    for mut item in incoming {
        let Some(old) = here.iter_mut().find(|old| matches(old, &item)) else {
            change.added += 1;
            here.push(item);
            continue;
        };
        adopt(&mut item, old);
        if json!(item) == json!(old) {
            change.same += 1;
            continue;
        }
        change.different += 1;
        change.names.push(name(old));
        if overwrite {
            *old = item;
        }
    }
    change
}

fn merge_map<T: PartialEq>(
    here: &mut HashMap<String, T>,
    incoming: HashMap<String, T>,
    overwrite: bool,
) -> Change {
    let mut change = Change::default();
    for (key, value) in incoming {
        match here.get(&key) {
            None => {
                change.added += 1;
                here.insert(key, value);
            }
            Some(old) if *old == value => change.same += 1,
            Some(_) => {
                change.different += 1;
                change.names.push(key.clone());
                if overwrite {
                    here.insert(key, value);
                }
            }
        }
    }
    change.names.sort();
    change
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(value: Value) -> Snapshot {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn local_data_wins_until_overwrite_is_asked() {
        let current = snap(json!({
            "settings": { "requireApiKey": true, "password": "sendiri", "requireLogin": true },
            "connections": [
                { "id": "lokal", "provider": "openai" },
                { "id": "sama", "provider": "openai", "name": "nama saya" },
            ],
            "api_keys": [{ "id": "k1", "key": "sk-lokal", "isActive": true }],
            "combos": [{ "id": "c1", "name": "cepat", "models": ["openai/a"] }],
            "aliases": { "x": "openai/a" },
        }));
        let imported = || {
            snap(json!({
                "settings": {
                    "requireApiKey": false, "password": "luar", "requireLogin": false,
                    "oidcIssuerUrl": "https://luar", "tunnelDashboardAccess": true, "rtkEnabled": true,
                },
                "connections": [
                    { "id": "impor", "provider": "claude" },
                    { "id": "sama", "provider": "openai", "name": "nama 9router" },
                ],
                "api_keys": [{ "id": "k9", "key": "sk-lokal", "isActive": true }],
                "combos": [{ "id": "c9", "name": "cepat", "models": ["openai/b"] }],
                "aliases": { "x": "openai/b", "y": "openai/c" },
            }))
        };

        let (kept, report) = merge(&current, imported(), false);
        assert_eq!(kept.connections.len(), 3);
        assert_eq!(kept.connections[1].name.as_deref(), Some("nama saya"));
        assert_eq!(kept.combos[0].models, ["openai/a"]);
        assert_eq!(kept.aliases["x"], "openai/a");
        assert_eq!((report["connections"].added, report["connections"].different), (1, 1));
        assert_eq!(report["connections"].names, ["openai (nama saya)"]);
        assert_eq!(report["apiKeys"].same, 1);

        let (replaced, _) = merge(&current, imported(), true);
        assert_eq!(replaced.connections[1].name.as_deref(), Some("nama 9router"));
        assert_eq!((replaced.combos.len(), replaced.combos[0].id.as_str()), (1, "c1"));
        assert_eq!(replaced.combos[0].models, ["openai/b"]);

        for next in [kept, replaced] {
            assert!(next.settings.require_api_key);
            assert_eq!(next.settings.extra["password"], "sendiri");
            assert_eq!(next.settings.extra["requireLogin"], true);
            assert_eq!(next.settings.extra["rtkEnabled"], true);
            assert!(next.settings.extra.get("oidcIssuerUrl").is_none());
            assert!(next.settings.extra.get("tunnelDashboardAccess").is_none());
            // Impor kedua tidak menambah apa pun.
            let (again, report) = merge(&next, imported(), false);
            assert!(report.values().all(|change| change.added == 0), "{report:?}");
            assert_eq!(json!(again), json!(next));
        }
    }
}
