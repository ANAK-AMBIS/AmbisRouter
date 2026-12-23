//! API keys, salinan `repos/apiKeysRepo.js` plus generator/validator kunci dari
//! `src/shared/utils/apiKey.js`.
//!
//! Format kunci: `sk-{machineId}-{keyId24}-{crc8}` di mana crc8 = 8 hex pertama dari
//! HMAC-SHA256(`machineId` + `keyId`) dengan rahasia bersama. Rahasia default identik dengan
//! referensi supaya kunci yang sudah beredar tetap valid saat bermigrasi.

use hmac::{Hmac, Mac};
use serde_json::{json, Map, Value};
use sha2::Sha256;

use crate::connection::Connection;
use crate::error::Result;
use crate::key_access::{self, Access};
use crate::repos::connections::{new_uuid_v4, sql_to_json};

/// Rahasia HMAC. Referensi memakai `process.env.API_KEY_SECRET || "endpoint-proxy-api-key-secret"`.
const API_KEY_SECRET: &str = "endpoint-proxy-api-key-secret";

/// Bentuk kunci pada lapisan aplikasi.
pub type Record = Map<String, Value>;

fn hmac_crc8(machine_id: &str, key_id: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(API_KEY_SECRET.as_bytes())
        .expect("HMAC menerima kunci dengan panjang berapa pun");
    mac.update(machine_id.as_bytes());
    mac.update(key_id.as_bytes());
    let digest = mac.finalize().into_bytes();
    digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>().chars().take(8).collect()
}

fn random_key_id() -> String {
    // 24 karakter base36 (~124 bit) dengan rejection sampling supaya tidak bias.
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    const LEN: usize = 24;
    let limit = 256 - (256 % CHARS.len());
    let mut out = String::with_capacity(LEN);
    while out.len() < LEN {
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).expect("OS RNG selalu tersedia");
        for b in bytes {
            if (b as usize) < limit && out.len() < LEN {
                out.push(CHARS[b as usize % CHARS.len()] as char);
            }
        }
    }
    out
}

/// Hasil `generateApiKeyWithMachine`: `(key, keyId)`.
pub fn generate_key_with_machine(machine_id: &str) -> (String, String) {
    let key_id = random_key_id();
    let crc = hmac_crc8(machine_id, &key_id);
    (format!("sk-{machine_id}-{key_id}-{crc}"), key_id)
}

/// Hasil `parseApiKey`: `(machineId, keyId, isNewFormat)`, atau `None` bila format salah/CRC
/// tidak cocok. Format lama `sk-{8 karakter}` dianggap valid tanpa CRC.
pub fn parse_key(api_key: &str) -> Option<(Option<String>, String, bool)> {
    let rest = api_key.strip_prefix("sk-")?;
    let parts: Vec<&str> = rest.split('-').collect();
    match parts.as_slice() {
        [machine_id, key_id, crc] => {
            if hmac_crc8(machine_id, key_id) != *crc {
                return None;
            }
            Some((Some((*machine_id).to_string()), (*key_id).to_string(), true))
        }
        [key_id] if key_id.len() == 8 => Some((None, (*key_id).to_string(), false)),
        _ => None,
    }
}

/// `verifyApiKeyCrc`: format lama selalu lolos bila bentuknya benar.
pub fn verify_key_crc(api_key: &str) -> bool {
    parse_key(api_key).is_some()
}

fn row_to_key(row: &Map<String, Value>) -> Record {
    let restricted = match row.get("accessRestricted") {
        Some(Value::Number(number)) => number.as_i64() == Some(1),
        Some(Value::Bool(flag)) => *flag,
        _ => false,
    };
    let allow_col = row.get("accessAllow").and_then(Value::as_str);
    let access = key_access::from_columns(Some(i64::from(restricted)), allow_col);

    let mut record = Map::new();
    record.insert("id".into(), row.get("id").cloned().unwrap_or(Value::Null));
    record.insert("key".into(), row.get("key").cloned().unwrap_or(Value::Null));
    record.insert("name".into(), row.get("name").cloned().unwrap_or(Value::Null));
    record.insert("machineId".into(), row.get("machineId").cloned().unwrap_or(Value::Null));
    let is_active = match row.get("isActive") {
        Some(Value::Number(number)) => number.as_i64() == Some(1),
        Some(Value::Bool(flag)) => *flag,
        _ => false,
    };
    record.insert("isActive".into(), Value::Bool(is_active));
    record.insert("createdAt".into(), row.get("createdAt").cloned().unwrap_or(Value::Null));
    record.insert("access".into(), access.to_json());
    record
}

fn select_all(connection: &Connection, where_clause: &str, params: &[Value]) -> Result<Vec<Record>> {
    let sql = format!("SELECT * FROM apiKeys{where_clause} ORDER BY createdAt ASC");
    let rows = connection.all(&sql, params)?;
    Ok(rows.iter().map(row_to_key).collect())
}

pub fn get_all(connection: &Connection) -> Result<Vec<Record>> {
    select_all(connection, "", &[])
}

pub fn get_by_id(connection: &Connection, id: &str) -> Result<Option<Record>> {
    let rows = connection.all(
        "SELECT * FROM apiKeys WHERE id = ?1",
        &[Value::from(id)],
    )?;
    Ok(rows.first().map(row_to_key))
}

/// Dipakai handler `/v1` untuk membaca pengaturan akses kunci yang disajikan.
pub fn get_by_key(connection: &Connection, key: &str) -> Result<Option<Record>> {
    if key.is_empty() {
        return Ok(None);
    }
    let rows = connection.all(
        "SELECT * FROM apiKeys WHERE key = ?1",
        &[Value::from(key)],
    )?;
    Ok(rows.first().map(row_to_key))
}

/// Buat kunci baru. `Err` bila `machine_id` kosong (referensi melempar `Error`).
pub fn create(
    connection: &Connection,
    name: Option<&str>,
    machine_id: &str,
) -> Result<Record> {
    if machine_id.is_empty() {
        return Err(crate::error::Error::other("machineId is required"));
    }
    let (key, _) = generate_key_with_machine(machine_id);
    let now = crate::backup::now_iso8601();
    let id = uuid_v4();
    let (restricted, allow) = key_access::to_columns(Some(&Access::unrestricted()));

    connection.run(
        "INSERT INTO apiKeys(id, key, name, machineId, isActive, createdAt, accessRestricted, accessAllow)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        &[
            Value::from(id.clone()),
            Value::from(key.clone()),
            name.map(Value::from).unwrap_or(Value::Null),
            Value::from(machine_id),
            json!(1),
            Value::from(now),
            Value::from(restricted),
            Value::from(allow),
        ],
    )?;

    let mut record = Map::new();
    record.insert("id".into(), Value::from(id));
    record.insert("name".into(), name.map(Value::from).unwrap_or(Value::Null));
    record.insert("key".into(), Value::from(key));
    record.insert("machineId".into(), Value::from(machine_id));
    record.insert("isActive".into(), Value::Bool(true));
    record.insert("access".into(), Access::unrestricted().to_json());
    Ok(record)
}

/// Perbarui kunci: gabungkan dengan baris lama, tulis ulang kolom akses dari `access` gabungan.
pub fn update(connection: &mut Connection, id: &str, data: Record) -> Result<Option<Record>> {
    connection.transaction(|tx| {
        let mut statement = tx.prepare("SELECT * FROM apiKeys WHERE id = ?1")?;
        let mut cursor = statement.query([id])?;
        let row = match cursor.next()? {
            Some(row) => {
                let mut record = Map::new();
                for name in ["id", "key", "name", "machineId", "isActive", "createdAt", "accessRestricted", "accessAllow"] {
                    let index = row.as_ref().column_index(name).expect("kolom apiKeys");
                    let value: rusqlite::types::Value = row.get(index)?;
                    record.insert(name.to_string(), sql_to_json(value));
                }
                record
            }
            None => return Ok(None),
        };
        drop(cursor);
        drop(statement);

        let existing = row_to_key(&row);

        let mut merged = existing;
        if let Some(Value::Object(patch)) = data.get("access") {
            let restricted = patch.get("restricted").and_then(Value::as_bool);
            let allow = patch.get("allow").and_then(Value::as_array).cloned();
            let mut next = match merged.get("access") {
                Some(Value::Object(current)) => current.clone(),
                _ => Map::new(),
            };
            if let Some(restricted) = restricted {
                next.insert("restricted".into(), Value::Bool(restricted));
            }
            if let Some(allow) = allow {
                next.insert("allow".into(), Value::Array(allow));
            }
            merged.insert("access".into(), Value::Object(next));
        }
        for (key, value) in data {
            if key == "access" {
                continue;
            }
            merged.insert(key, value);
        }

        let access_json = merged
            .get("access")
            .cloned()
            .unwrap_or_else(|| Access::unrestricted().to_json());
        let access: Access = serde_json::from_value(access_json).unwrap_or_default();
        let (restricted, allow) = key_access::to_columns(Some(&access));
        let is_active = !matches!(merged.get("isActive"), Some(Value::Bool(false)));

        tx.execute(
            "UPDATE apiKeys SET key = ?1, name = ?2, machineId = ?3, isActive = ?4, accessRestricted = ?5, accessAllow = ?6 WHERE id = ?7",
            rusqlite::params![
                merged.get("key").cloned().unwrap_or(Value::Null).as_str().unwrap_or_default(),
                merged.get("name").cloned().unwrap_or(Value::Null).as_str(),
                merged.get("machineId").cloned().unwrap_or(Value::Null).as_str(),
                i64::from(is_active),
                restricted,
                allow,
                id
            ],
        )?;

        // Baca ulang baris hasil tulis supaya `isActive` dan `access` yang dilaporkan
        // memang keadaan database, bukan hasil gabungan di memori.
        let mut statement = tx.prepare("SELECT * FROM apiKeys WHERE id = ?1")?;
        let mut cursor = statement.query([id])?;
        let after = match cursor.next()? {
            Some(row) => {
                let mut record = Map::new();
                for name in ["id", "key", "name", "machineId", "isActive", "createdAt", "accessRestricted", "accessAllow"] {
                    let index = row.as_ref().column_index(name).expect("kolom apiKeys");
                    let value: rusqlite::types::Value = row.get(index)?;
                    record.insert(name.to_string(), sql_to_json(value));
                }
                record
            }
            None => return Ok(None),
        };
        Ok(Some(row_to_key(&after)))
    })
}

/// Hapus kunci; `true` bila ada baris yang hilang.
pub fn delete(connection: &Connection, id: &str) -> Result<bool> {
    let changes = connection.run("DELETE FROM apiKeys WHERE id = ?1", &[Value::from(id)])?;
    Ok(changes > 0)
}

/// `validateApiKey`: kunci harus ada dan aktif.
pub fn validate(connection: &Connection, key: &str) -> Result<bool> {
    let rows = connection.all(
        "SELECT isActive FROM apiKeys WHERE key = ?1",
        &[Value::from(key)],
    )?;
    let is_active = rows
        .first()
        .map(|row| match row.get("isActive") {
            Some(Value::Number(number)) => number.as_i64() == Some(1),
            Some(Value::Bool(flag)) => *flag,
            _ => false,
        })
        .unwrap_or(false);
    Ok(is_active)
}

/// UUID v4 dari [`crate::repos::connections`] supaya bentuk ID konsisten.
fn uuid_v4() -> String {
    new_uuid_v4()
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
    fn generated_key_matches_reference_format() {
        let (key, key_id) = generate_key_with_machine("abcdef0123456789");
        assert!(key.starts_with("sk-abcdef0123456789-"), "{key}");
        // Bentuk: sk-{machineId}-{keyId}-{crc8}; keyId di segmen kedua, CRC di akhir.
        let segments: Vec<&str> = key.split('-').collect();
        assert_eq!(segments.len(), 4, "{key}");
        assert_eq!(segments[2], key_id, "{key}");
        // keyId 24 karakter alfanumerik kecil.
        assert_eq!(key_id.len(), 24);
        assert!(key_id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        // CRC 8 hex di segmen terakhir.
        let crc = segments[3];
        assert_eq!(crc.len(), 8);
        assert!(crc.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn crc_matches_reference_hmac() {
        // Nilai acuan dihitung dari `src/shared/utils/apiKey.js` referensi:
        // crypto.createHmac('sha256', 'endpoint-proxy-api-key-secret')
        //       .update('abcdef0123456789' + 'aaaaaa').digest('hex').slice(0, 8)
        //   -> 06e76b9f
        assert_eq!(hmac_crc8("abcdef0123456789", "aaaaaa"), "06e76b9f");
        // CRC hanya 8 hex pertama; sisanya harus tidak mempengaruhi.
        assert_eq!(hmac_crc8("abcdef0123456789", "aaaaab").len(), 8);
    }

    #[test]
    fn parse_accepts_new_and_old_format_rejects_bad_crc() {
        let (key, _) = generate_key_with_machine("abcdef0123456789");
        let (machine, key_id, is_new) = parse_key(&key).expect("kunci baru harus terbaca");
        assert_eq!(machine.as_deref(), Some("abcdef0123456789"));
        assert_eq!(key_id.len(), 24);
        assert!(is_new);

        // Format lama: sk-{8 karakter}.
        let (machine, key_id, is_new) = parse_key("sk-oldstyle").expect("kunci lama terbaca");
        assert_eq!(machine, None);
        assert_eq!(key_id, "oldstyle");
        assert!(!is_new);

        // CRC yang dirusak ditolak.
        let mut tampered = key.clone();
        tampered.replace_range(key.len() - 1.., if key.ends_with('0') { "1" } else { "0" });
        assert!(parse_key(&tampered).is_none(), "CRC salah harus ditolak");
        assert!(!verify_key_crc(&tampered));
        assert!(verify_key_crc("sk-oldstyle"));
        assert!(parse_key("bukan-kunci").is_none());
        assert!(parse_key("sk-a-b-c-d").is_none());
    }

    #[test]
    fn create_stores_unrestricted_active_key() {
        let connection = db();
        let record = create(&connection, Some("Uji"), "abcdef0123456789").expect("buat");
        assert_eq!(record.get("isActive"), Some(&Value::Bool(true)));
        assert_eq!(
            record.get("access"),
            Some(&json!({ "restricted": false, "allow": [] }))
        );

        let stored = get_by_key(&connection, record.get("key").unwrap().as_str().unwrap())
            .expect("baca")
            .expect("ada");
        assert_eq!(stored.get("id"), record.get("id"));
        assert_eq!(stored.get("name"), Some(&json!("Uji")));
    }

    #[test]
    fn get_by_key_empty_is_none() {
        let connection = db();
        assert!(get_by_key(&connection, "").unwrap().is_none());
    }

    #[test]
    fn update_merges_fields_and_normalizes_access() {
        let mut connection = db();
        let created = create(&connection, Some("Uji"), "abcdef0123456789").expect("buat");
        let id = created.get("id").unwrap().as_str().unwrap().to_string();

        let mut patch = Map::new();
        patch.insert("name".into(), json!("Baru"));
        patch.insert(
            "access".into(),
            json!({ "restricted": true, "allow": ["gpt-4", " GPT-4 ", ""] }),
        );
        let updated = update(&mut connection, &id, patch).expect("update").expect("ada");

        assert_eq!(updated.get("name"), Some(&json!("Baru")));
        // Dedup case-insensitive: GPT-4 duplikat dan entri kosong dibuang.
        assert_eq!(updated.get("access"), Some(&json!({ "restricted": true, "allow": ["gpt-4"] })));

        // Kalau di-update lagi dengan patch akses kosong-parsial, daftar lama bertahan.
        let mut partial = Map::new();
        partial.insert("access".into(), json!({ "restricted": true }));
        let again = update(&mut connection, &id, partial).expect("update").expect("ada");
        assert_eq!(again.get("access"), Some(&json!({ "restricted": true, "allow": ["gpt-4"] })));

        // Tulis ke database memang benar-benar ternormalisasi.
        let stored = get_by_id(&connection, &id).expect("baca").expect("ada");
        assert_eq!(stored.get("access"), Some(&json!({ "restricted": true, "allow": ["gpt-4"] })));
    }

    #[test]
    fn update_missing_id_returns_none() {
        let mut connection = db();
        assert!(update(&mut connection, "tidak-ada", Map::new()).unwrap().is_none());
    }

    #[test]
    fn delete_and_validate() {
        let connection = db();
        let created = create(&connection, Some("Uji"), "abcdef0123456789").expect("buat");
        let key = created.get("key").unwrap().as_str().unwrap().to_string();
        assert!(validate(&connection, &key).unwrap());

        assert!(delete(&connection, created.get("id").unwrap().as_str().unwrap()).unwrap());
        assert!(!validate(&connection, &key).unwrap());
        assert!(!delete(&connection, "tidak-ada").unwrap());
    }

    #[test]
    fn keys_are_sorted_by_created_at() {
        let connection = db();
        create(&connection, Some("A"), "abcdef0123456789").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(4));
        create(&connection, Some("B"), "abcdef0123456789").unwrap();
        let list = get_all(&connection).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].get("name"), Some(&json!("A")));
    }
}
