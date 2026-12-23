//! Domain di atas tabel `kv`: alias model, model kustom, alias MITM, harga, model dinonaktifkan.
//!
//! Salinan `repos/aliasRepo.js`, `repos/pricingRepo.js`, `repos/disabledModelsRepo.js`, dan
//! helper `helpers/kvStore.js`. Semua nilai `kv` adalah JSON; `stringify_json`/`parse_json`
//! menangani konversi, termasuk fallback teks mentah.

use serde_json::{json, Map, Value};

use crate::connection::Connection;
use crate::error::Result;
use crate::helpers::{parse_json, stringify_json};

pub type Record = Map<String, Value>;

// -+
// modelAliases: key=alias, value=string model
// ---------------------------------------------------------------------------

pub fn get_model_aliases(connection: &Connection) -> Result<Record> {
    connection.kv_get_all("modelAliases")
}

pub fn set_model_alias(connection: &Connection, alias: &str, model: &str) -> Result<()> {
    connection.kv_set("modelAliases", alias, &Value::from(model))
}

pub fn delete_model_alias(connection: &Connection, alias: &str) -> Result<()> {
    connection.kv_remove("modelAliases", alias)
}

// ---------------------------------------------------------------------------
// customModels: key=`{providerAlias}|{id}|{type}`, value=objek model lengkap
// ---------------------------------------------------------------------------

fn custom_key(provider_alias: &str, id: &str, model_type: &str) -> String {
    format!("{provider_alias}|{id}|{model_type}")
}

/// Daftar model kustom (nilai saja, seperti `Object.values(all)`).
pub fn get_custom_models(connection: &Connection) -> Result<Vec<Value>> {
    let all = connection.kv_get_all("customModels")?;
    Ok(all.into_values().collect())
}

/// Tambah/timpa model kustom secara atomik.
///
/// Menambah model yang sudah ada memperbarui `name`/`caps`/`transport` tanpa mereset field
/// yang tidak dikirim — itu kontrak referensi (`{ ...prev, ...patch }`).
pub fn add_custom_model(
    connection: &mut Connection,
    provider_alias: &str,
    id: &str,
    model_type: &str,
    name: Option<&str>,
    caps: Option<&Value>,
    transport: Option<&Value>,
) -> Result<bool> {
    let key = custom_key(provider_alias, id, model_type);
    connection.transaction(|tx| {
        let existing: Option<String> = tx
            .query_row(
                "SELECT value FROM kv WHERE scope = 'customModels' AND key = ?1",
                [&key],
                |row| row.get(0),
            )
            .ok();

        if let Some(raw) = existing {
            let prev = match parse_json(Some(&raw), json!({})) {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            let mut next = prev;
            if let Some(name) = name {
                next.insert("name".into(), Value::from(name));
            }
            if let Some(caps) = caps {
                next.insert("caps".into(), caps.clone());
            }
            if let Some(transport) = transport {
                next.insert("transport".into(), transport.clone());
            }
            tx.execute(
                "UPDATE kv SET value = ?1 WHERE scope = 'customModels' AND key = ?2",
                rusqlite::params![stringify_json(&Value::Object(next)), key],
            )?;
            return Ok(false);
        }

        let mut value = Map::new();
        value.insert("providerAlias".into(), Value::from(provider_alias));
        value.insert("id".into(), Value::from(id));
        value.insert("type".into(), Value::from(model_type));
        value.insert("name".into(), Value::from(name.unwrap_or(id)));
        if let Some(caps) = caps {
            value.insert("caps".into(), caps.clone());
        }
        if let Some(transport) = transport {
            value.insert("transport".into(), transport.clone());
        }
        tx.execute(
            "INSERT INTO kv(scope, key, value) VALUES('customModels', ?1, ?2)",
            rusqlite::params![key, stringify_json(&Value::Object(value))],
        )?;
        Ok(true)
    })
}

pub fn delete_custom_model(
    connection: &mut Connection,
    provider_alias: &str,
    id: &str,
    model_type: &str,
) -> Result<()> {
    connection.kv_remove("customModels", &custom_key(provider_alias, id, model_type))
}

// ---------------------------------------------------------------------------
// mitmAlias: key=toolName, value=objek mapping
// ---------------------------------------------------------------------------

pub fn get_mitm_alias(connection: &Connection, tool_name: Option<&str>) -> Result<Value> {
    match tool_name {
        Some(tool_name) => connection.kv_get("mitmAlias", tool_name, json!({})),
        None => Ok(Value::Object(connection.kv_get_all("mitmAlias")?)),
    }
}

pub fn set_mitm_alias_all(connection: &mut Connection, tool_name: &str, mappings: &Value) -> Result<()> {
    let empty = json!({});
    let mappings = if mappings.is_null() { &empty } else { mappings };
    connection.kv_set("mitmAlias", tool_name, mappings)
}

// ---------------------------------------------------------------------------
// disabledModels: key=providerAlias, value=array id model
// ---------------------------------------------------------------------------

const DISABLED_SCOPE: &str = "disabledModels";

fn disabled_list(connection: &Connection, provider_alias: &str) -> Result<Vec<Value>> {
    let rows = connection.all(
        "SELECT value FROM kv WHERE scope = ?1 AND key = ?2",
        &[Value::from(DISABLED_SCOPE), Value::from(provider_alias)],
    )?;
    let raw = rows.first().and_then(|row| row.get("value")).and_then(Value::as_str);
    Ok(parse_json(raw, json!([])).as_array().cloned().unwrap_or_default())
}

pub fn get_disabled_models(connection: &Connection) -> Result<Record> {
    let rows = connection.all(
        "SELECT key, value FROM kv WHERE scope = ?1",
        &[Value::from(DISABLED_SCOPE)],
    )?;
    let mut out = Record::new();
    for row in &rows {
        let Some(key) = row.get("key").and_then(Value::as_str) else { continue };
        let raw = row.get("value").and_then(Value::as_str);
        out.insert(key.to_string(), parse_json(raw, json!([])));
    }
    Ok(out)
}

pub fn get_disabled_by_provider(connection: &Connection, provider_alias: &str) -> Result<Vec<Value>> {
    disabled_list(connection, provider_alias)
}

/// Nonaktifkan model: gabungkan dengan daftar lama, unik, atomik.
pub fn disable_models(connection: &mut Connection, provider_alias: &str, ids: &[Value]) -> Result<()> {
    if provider_alias.is_empty() {
        return Ok(());
    }
    connection.transaction(|tx| {
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM kv WHERE scope = ?1 AND key = ?2",
                rusqlite::params![DISABLED_SCOPE, provider_alias],
                |row| row.get(0),
            )
            .ok();
        let mut current = raw
            .map(|raw| parse_json(Some(&raw), json!([])))
            .unwrap_or_else(|| json!([]))
            .as_array()
            .cloned()
            .unwrap_or_default();
        current.extend(ids.iter().cloned());
        dedup_in_place(&mut current);
        tx.execute(
            "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)
             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            rusqlite::params![DISABLED_SCOPE, provider_alias, stringify_json(&Value::Array(current))],
        )?;
        Ok(())
    })
}

/// Aktifkan kembali model. Daftar kosong (atau bukan array) menghapus baris provider.
pub fn enable_models(connection: &mut Connection, provider_alias: &str, ids: &[Value]) -> Result<()> {
    if provider_alias.is_empty() {
        return Ok(());
    }
    connection.transaction(|tx| {
        if ids.is_empty() {
            tx.execute(
                "DELETE FROM kv WHERE scope = ?1 AND key = ?2",
                rusqlite::params![DISABLED_SCOPE, provider_alias],
            )?;
            return Ok(());
        }
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM kv WHERE scope = ?1 AND key = ?2",
                rusqlite::params![DISABLED_SCOPE, provider_alias],
                |row| row.get(0),
            )
            .ok();
        let current = raw
            .map(|raw| parse_json(Some(&raw), json!([])))
            .unwrap_or_else(|| json!([]))
            .as_array()
            .cloned()
            .unwrap_or_default();
        let next: Vec<Value> = current
            .into_iter()
            .filter(|item| !ids.contains(item))
            .collect();
        if next.is_empty() {
            tx.execute(
                "DELETE FROM kv WHERE scope = ?1 AND key = ?2",
                rusqlite::params![DISABLED_SCOPE, provider_alias],
            )?;
        } else {
            tx.execute(
                "INSERT INTO kv(scope, key, value) VALUES(?1, ?2, ?3)
                 ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
                rusqlite::params![DISABLED_SCOPE, provider_alias, stringify_json(&Value::Array(next))],
            )?;
        }
        Ok(())
    })
}

fn dedup_in_place(items: &mut Vec<Value>) {
    let mut seen: Vec<String> = Vec::new();
    items.retain(|item| {
        let key = item.to_string();
        if seen.contains(&key) {
            return false;
        }
        seen.push(key);
        true
    });
}

// ---------------------------------------------------------------------------
// pricing: key=provider, value={ model: harga }
// ---------------------------------------------------------------------------

const PRICING_SCOPE: &str = "pricing";

pub fn get_user_pricing(connection: &Connection) -> Result<Record> {
    connection.kv_get_all(PRICING_SCOPE)
}

/// Gabungkan harga pengguna ke harga bawaan (`PROVIDER_PRICING` dari `open-sse`).
///
/// Harga pengguna menimpa field bawaan per model; provider yang hanya ada di sisi pengguna
/// ditambahkan utuh. TTL cache 5 detik milik referensi tidak dipindah — pemanggil di Rust
/// memanggil fungsi ini per permintaan dan SQLite cukup cepat; cache menambah keadaan tanpa
/// manfaat terukur.
pub fn get_pricing(connection: &Connection, provider_pricing: &Value) -> Result<Record> {
    let user_pricing = get_user_pricing(connection)?;
    let mut merged = Record::new();

    let defaults = provider_pricing.as_object().cloned().unwrap_or_default();
    for (provider, models) in &defaults {
        let mut entry = models.as_object().cloned().unwrap_or_default();
        if let Some(Value::Object(user_models)) = user_pricing.get(provider) {
            for (model, pricing) in user_models {
                match entry.get_mut(model) {
                    Some(Value::Object(existing)) => {
                        if let Value::Object(update) = pricing {
                            for (key, value) in update {
                                existing.insert(key.clone(), value.clone());
                            }
                        }
                    }
                    _ => {
                        entry.insert(model.clone(), pricing.clone());
                    }
                }
            }
        }
        merged.insert(provider.clone(), Value::Object(entry));
    }

    for (provider, models) in &user_pricing {
        match merged.get_mut(provider) {
            Some(Value::Object(existing)) => {
                if let Value::Object(user_models) = models {
                    for (model, pricing) in user_models {
                        existing.entry(model.clone()).or_insert_with(|| pricing.clone());
                    }
                }
            }
            _ => {
                merged.insert(provider.clone(), models.clone());
            }
        }
    }

    Ok(merged)
}

/// Harga satu model: milik pengguna menang, lalu bawaan.
pub fn get_pricing_for_model(
    connection: &Connection,
    provider: Option<&str>,
    model: &str,
    resolve_default: impl Fn(Option<&str>, &str) -> Value,
) -> Result<Value> {
    if model.is_empty() {
        return Ok(Value::Null);
    }
    if let Some(provider) = provider {
        let user = get_user_pricing(connection)?;
        if let Some(Value::Object(models)) = user.get(provider) {
            if let Some(pricing) = models.get(model) {
                return Ok(pricing.clone());
            }
        }
    }
    Ok(resolve_default(provider, model))
}

/// Gabungkan harga per provider dalam satu transaksi; kembalikan harga pengguna terkini.
pub fn update_pricing(connection: &mut Connection, pricing_data: &Record) -> Result<Record> {
    connection.transaction(|tx| {
        for (provider, models) in pricing_data {
            let raw: Option<String> = tx
                .query_row(
                    "SELECT value FROM kv WHERE scope = 'pricing' AND key = ?1",
                    [provider],
                    |row| row.get(0),
                )
                .ok();
            let mut current = raw
                .map(|raw| parse_json(Some(&raw), json!({})))
                .unwrap_or_else(|| json!({}))
                .as_object()
                .cloned()
                .unwrap_or_default();
            if let Value::Object(models) = models {
                for (model, pricing) in models {
                    current.insert(model.clone(), pricing.clone());
                }
            }
            tx.execute(
                "INSERT INTO kv(scope, key, value) VALUES('pricing', ?1, ?2)
                 ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
                rusqlite::params![provider, stringify_json(&Value::Object(current))],
            )?;
        }
        Ok(())
    })?;
    get_user_pricing(connection)
}

/// Reset harga satu provider (atau satu model bila `model` diisi).
pub fn reset_pricing(
    connection: &mut Connection,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<Record> {
    let Some(provider) = provider else {
        return get_user_pricing(connection);
    };
    connection.transaction(|tx| {
        let Some(model) = model else {
            tx.execute(
                "DELETE FROM kv WHERE scope = 'pricing' AND key = ?1",
                [provider],
            )?;
            return Ok(());
        };
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM kv WHERE scope = 'pricing' AND key = ?1",
                [provider],
                |row| row.get(0),
            )
            .ok();
        let mut current = raw
            .map(|raw| parse_json(Some(&raw), json!({})))
            .unwrap_or_else(|| json!({}))
            .as_object()
            .cloned()
            .unwrap_or_default();
        current.remove(model);
        if current.is_empty() {
            tx.execute(
                "DELETE FROM kv WHERE scope = 'pricing' AND key = ?1",
                [provider],
            )?;
        } else {
            tx.execute(
                "INSERT INTO kv(scope, key, value) VALUES('pricing', ?1, ?2)
                 ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
                rusqlite::params![provider, stringify_json(&Value::Object(current))],
            )?;
        }
        Ok(())
    })?;
    get_user_pricing(connection)
}

pub fn reset_all_pricing(connection: &mut Connection) -> Result<()> {
    connection.kv_clear(PRICING_SCOPE)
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
    fn kv_scope_roundtrip_and_isolation() {
        let mut connection = db();

        connection.kv_set("uji", "k1", &json!({ "a": 1 })).expect("set");
        connection
            .kv_set_many("uji", &{
                let mut map = Record::new();
                map.insert("k2".into(), json!([1, 2]));
                map
            })
            .expect("setMany");

        assert_eq!(connection.kv_get("uji", "k1", Value::Null).unwrap(), json!({ "a": 1 }));
        assert_eq!(
            connection.kv_get("uji", "hilang", json!("cadangan")).unwrap(),
            json!("cadangan")
        );
        assert_eq!(connection.kv_get_all("uji").unwrap().len(), 2);

        // Scope lain terisolasi.
        assert!(connection.kv_get_all("lain").unwrap().is_empty());

        connection.kv_remove("uji", "k1").expect("hapus");
        assert_eq!(connection.kv_get_all("uji").unwrap().len(), 1);
        connection.kv_clear("uji").expect("bersih");
        assert!(connection.kv_get_all("uji").unwrap().is_empty());
    }

    #[test]
    fn model_aliases_set_get_delete() {
        let connection = db();
        set_model_alias(&connection, "cepat", "gpt-4o-mini").expect("set");
        let aliases = get_model_aliases(&connection).expect("baca");
        assert_eq!(aliases.get("cepat"), Some(&json!("gpt-4o-mini")));

        delete_model_alias(&connection, "cepat").expect("hapus");
        assert!(get_model_aliases(&connection).unwrap().is_empty());
    }

    #[test]
    fn custom_model_add_then_update_keeps_omitted_fields() {
        let mut connection = db();
        let caps = json!({ "contextWindow": 128000 });

        let added = add_custom_model(&mut connection, "oc", "m1", "llm", Some("Model 1"), Some(&caps), None)
            .expect("tambah");
        assert!(added);

        // Tambah ulang dengan hanya `transport`: caps tidak boleh hilang.
        let transport = json!({ "kind": "openai" });
        let added_again = add_custom_model(&mut connection, "oc", "m1", "llm", None, None, Some(&transport))
            .expect("tambah lagi");
        assert!(!added_again, "baris lama harus di-update, bukan ditambah");

        let models = get_custom_models(&connection).expect("baca");
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model.get("caps"), Some(&caps), "caps lama harus bertahan");
        assert_eq!(model.get("transport"), Some(&transport));
        assert_eq!(model.get("name"), Some(&json!("Model 1")));

        delete_custom_model(&mut connection, "oc", "m1", "llm").expect("hapus");
        assert!(get_custom_models(&connection).unwrap().is_empty());
    }

    #[test]
    fn custom_model_default_name_is_id() {
        let mut connection = db();
        add_custom_model(&mut connection, "oc", "m2", "llm", None, None, None).expect("tambah");
        let models = get_custom_models(&connection).unwrap();
        assert_eq!(models[0].get("name"), Some(&json!("m2")));
        assert_eq!(models[0].get("type"), Some(&json!("llm")));
    }

    #[test]
    fn mitm_alias_per_tool_and_bulk() {
        let mut connection = db();
        set_mitm_alias_all(&mut connection, "webSearch", &json!({ "m": ["x"] })).expect("set");
        assert_eq!(
            get_mitm_alias(&connection, Some("webSearch")).unwrap(),
            json!({ "m": ["x"] })
        );
        // Tool tanpa mapping → objek kosong, bukan null.
        assert_eq!(get_mitm_alias(&connection, Some("lain")).unwrap(), json!({}));
        assert_eq!(
            get_mitm_alias(&connection, None).unwrap(),
            json!({ "webSearch": { "m": ["x"] } })
        );
    }

    #[test]
    fn disabled_models_merge_and_enable() {
        let mut connection = db();
        disable_models(&mut connection, "oc", &[json!("m1"), json!("m2")]).expect("nonaktifkan");
        // Duplikat tidak bertambah.
        disable_models(&mut connection, "oc", &[json!("m2"), json!("m3")]).expect("nonaktifkan lagi");

        assert_eq!(
            get_disabled_by_provider(&connection, "oc").unwrap(),
            vec![json!("m1"), json!("m2"), json!("m3")]
        );
        assert_eq!(get_disabled_models(&connection).unwrap().len(), 1);

        enable_models(&mut connection, "oc", &[json!("m2")]).expect("aktifkan");
        assert_eq!(
            get_disabled_by_provider(&connection, "oc").unwrap(),
            vec![json!("m1"), json!("m3")]
        );

        // Kosong → baris dihapus.
        enable_models(&mut connection, "oc", &[]).expect("aktifkan semua");
        assert!(get_disabled_models(&connection).unwrap().is_empty());
    }

    #[test]
    fn pricing_merge_user_overrides_default() {
        let mut connection = db();
        let defaults = json!({
            "openai": {
                "gpt-4o": { "input": 2.5, "output": 10.0 },
                "gpt-4o-mini": { "input": 0.15, "output": 0.6 }
            }
        });

        let mut user = Record::new();
        user.insert(
            "openai".into(),
            json!({ "gpt-4o": { "input": 1.0 } }),
        );
        user.insert(
            "providerBaru".into(),
            json!({ "model-x": { "input": 3.0 } }),
        );
        update_pricing(&mut connection, &user).expect("update");

        let merged = get_pricing(&connection, &defaults).expect("gabung");
        let gpt4o = merged.get("openai").unwrap().get("gpt-4o").unwrap();
        assert_eq!(gpt4o.get("input"), Some(&json!(1.0)), "harga pengguna menimpa");
        assert_eq!(gpt4o.get("output"), Some(&json!(10.0)), "field bawaan bertahan");
        assert!(merged.get("openai").unwrap().get("gpt-4o-mini").is_some());
        assert!(merged.get("providerBaru").is_some(), "provider pengguna ikut masuk");

        // Harga satu model: pengguna menang.
        let price = get_pricing_for_model(&connection, Some("openai"), "gpt-4o", |_, _| json!("bawaan"))
            .unwrap();
        assert_eq!(price, json!({ "input": 1.0 }));
        // Tanpa data pengguna → resolve bawaan.
        let price = get_pricing_for_model(&connection, Some("openai"), "model-lain", |_, _| json!("bawaan"))
            .unwrap();
        assert_eq!(price, json!("bawaan"));
        // Model kosong → null.
        let price = get_pricing_for_model(&connection, Some("openai"), "", |_, _| json!("bawaan")).unwrap();
        assert_eq!(price, Value::Null);
    }

    #[test]
    fn pricing_reset_removes_row_when_empty() {
        let mut connection = db();
        let mut user = Record::new();
        user.insert("oc".into(), json!({ "m1": { "input": 1 } }));
        update_pricing(&mut connection, &user).expect("update");

        // Hapus satu model → baris hilang karena kosong.
        reset_pricing(&mut connection, Some("oc"), Some("m1")).expect("reset");
        assert!(get_user_pricing(&connection).unwrap().is_empty());

        // Reset semua.
        update_pricing(&mut connection, &user).expect("update lagi");
        // Referensi: resetPricing(null) hanya membaca ulang, tidak menghapus apa pun.
        let untouched = reset_pricing(&mut connection, None, None).expect("reset tanpa provider");
        assert_eq!(untouched.get("oc").unwrap().get("m1").is_some(), true);
        reset_all_pricing(&mut connection).expect("reset semua");
        assert!(get_user_pricing(&connection).unwrap().is_empty());
    }
}