//! Koneksi provider, salinan `repos/connectionsRepo.js`.
//!
//! Dua perilaku di sini halus dan mudah salah kalau di-port ulang tanpa hati-hati:
//!
//! 1. **Dedup saat membuat koneksi.** Token refresh OAuth bersifat sekali pakai; menggabungkan
//!    login baru ke baris ber-email sama akan merusak akun yang sudah ada. Karena itu aturan
//!    identitas berbeda per provider (lihat [`find_existing`]).
//! 2. **Health state di-reset saat aktivasi.** Baris yang dipulihkan ke `active` harus lupa
//!    `rateLimitedUntil`/`backoffLevel`/`modelLock_*`; kalau tidak, akun yang sudah sehat tetap
//!    dilewati router.

use serde_json::{json, Map, Value};

use crate::connection::Connection;
use crate::error::Result;
use crate::helpers::{parse_json, stringify_json};

/// Field yang ikut dipindah dari payload ke kolom `data`, bila ada.
const OPTIONAL_FIELDS: &[&str] = &[
    "displayName",
    "email",
    "globalPriority",
    "defaultModel",
    "accessToken",
    "refreshToken",
    "expiresAt",
    "tokenType",
    "scope",
    "projectId",
    "apiKey",
    "testStatus",
    "lastTested",
    "lastError",
    "lastErrorAt",
    "rateLimitedUntil",
    "expiresIn",
    "errorCode",
    "consecutiveUseCount",
    "idToken",
    "lastRefreshAt",
];

/// Field yang dibersihkan oleh [`cleanup`]; null/undefined dihapus seluruhnya.
const CLEANUP_FIELDS: &[&str] = &[
    "displayName",
    "email",
    "globalPriority",
    "defaultModel",
    "accessToken",
    "refreshToken",
    "expiresAt",
    "tokenType",
    "scope",
    "projectId",
    "apiKey",
    "testStatus",
    "lastTested",
    "lastError",
    "lastErrorAt",
    "rateLimitedUntil",
    "expiresIn",
    "consecutiveUseCount",
];

const MODEL_LOCK_PREFIX: &str = "modelLock_";

/// Prioritas default bila tidak diset (referensi: `priority || 999`).
const DEFAULT_SORT_PRIORITY: i64 = 999;

/// Koneksi dalam bentuk yang dipakai lapisan aplikasi: kolom tabel + isi `data`.
pub type Record = Map<String, Value>;

pub struct Filter {
    pub provider: Option<String>,
    pub is_active: Option<bool>,
}

impl Filter {
    pub fn new() -> Self {
        Self {
            provider: None,
            is_active: None,
        }
    }

    pub fn provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }

    pub fn is_active(mut self, is_active: bool) -> Self {
        self.is_active = Some(is_active);
        self
    }
}

impl Default for Filter {
    fn default() -> Self {
        Self::new()
    }
}

/// Kesalahan khusus: nama koneksi apikey sudah dipakai dan `allowOverwrite` tidak diizinkan.
#[derive(Debug)]
pub struct NameConflict {
    pub existing_id: String,
    pub existing_name: String,
    pub provider: String,
}

impl NameConflict {
    pub fn message(&self) -> String {
        format!(
            "A connection named \"{}\" already exists for provider \"{}\". Pass allowOverwrite: true to replace it.",
            self.existing_name, self.provider
        )
    }
}

fn text_of(record: &Record, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).map(str::to_string)
}

fn as_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::Bool(true) => Some(1),
        Value::Bool(false) => Some(0),
        _ => None,
    }
}

/// Bentuk baris database → koneksi. `data` (JSON) menyebar ke permukaan; kolom menang.
pub fn row_to_connection(row: &Record) -> Record {
    let mut connection = match row.get("data").and_then(Value::as_str) {
        Some(raw) => match parse_json(Some(raw), json!({})) {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        None => Map::new(),
    };

    for key in ["id", "provider", "authType", "name", "email", "priority", "createdAt", "updatedAt"] {
        connection.insert(key.to_string(), row.get(key).cloned().unwrap_or(Value::Null));
    }
    let is_active = as_i64(row.get("isActive")).map(|value| value == 1).unwrap_or(false);
    connection.insert("isActive".into(), Value::Bool(is_active));
    connection
}

/// Koneksi → kolom tabel. Hanya kolom tabel yang diangkat; sisanya (termasuk field yang tidak
/// dikenal versi ini) tetap tersimpan di `data` supaya tidak hilang saat dibaca ulang.
fn connection_to_row(connection: &Record) -> Vec<Value> {
    let mut data = connection.clone();
    let mut take = |key: &str| -> Value { data.remove(key).unwrap_or(Value::Null) };

    let id = take("id");
    let provider = take("provider");
    let auth_type = take("authType");
    let name = take("name");
    let email = take("email");
    let priority = take("priority");
    let is_active = take("isActive");
    let created_at = take("createdAt");
    let updated_at = take("updatedAt");

    let is_active = match is_active {
        Value::Bool(false) => json!(0),
        Value::Null => json!(1),
        // `isActive === false ? 0 : 1` di referensi: nilai lain (termasuk 0) jadi 1.
        other => match other.as_bool() {
            Some(false) => json!(0),
            _ => json!(1),
        },
    };

    vec![
        id,
        provider,
        auth_type,
        name,
        email,
        priority,
        is_active,
        Value::from(stringify_json(&Value::Object(data))),
        created_at,
        updated_at,
    ]
}

/// Kolom tabel, dalam urutan yang sama dengan [`connection_to_row`].
const SELECT_COLUMNS: &str =
    "id, provider, authType, name, email, priority, isActive, data, createdAt, updatedAt";

/// Satu-satunya pernyataan tulis untuk tabel ini.
const UPSERT_SQL: &str =
    "INSERT INTO providerConnections(id, provider, authType, name, email, priority, isActive, data, createdAt, updatedAt)
     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
     ON CONFLICT(id) DO UPDATE SET
       provider=excluded.provider, authType=excluded.authType, name=excluded.name,
       email=excluded.email, priority=excluded.priority, isActive=excluded.isActive,
       data=excluded.data, updatedAt=excluded.updatedAt";

/// Baris database → `Record` mentah (kolom apa adanya; `data` masih berupa teks JSON).
fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Record> {
    let mut record = Map::new();
    let names = [
        "id",
        "provider",
        "authType",
        "name",
        "email",
        "priority",
        "isActive",
        "data",
        "createdAt",
        "updatedAt",
    ];
    for (index, key) in names.iter().enumerate() {
        record.insert(
            (*key).to_string(),
            sql_to_json(row.get::<_, rusqlite::types::Value>(index)?),
        );
    }
    Ok(record)
}

/// Baca semua baris tabel, mentah.
fn read_rows(
    statement: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<Record>> {
    let mut cursor = statement.query(params)?;
    let mut rows = Vec::new();
    while let Some(row) = cursor.next()? {
        rows.push(read_row(row)?);
    }
    Ok(rows)
}

fn upsert(connection: &Connection, record: &Record) -> Result<()> {
    let params = connection_to_row(record);
    connection.run(UPSERT_SQL, &params)?;
    Ok(())
}

/// Reset health state saat koneksi diaktifkan kembali.
///
/// Hanya berlaku bila patch menyatakan `testStatus: "active"`. `lastError`/`lastErrorAt`
/// dipertahankan bila patch menyebutnya secara eksplisit — itu jejak diagnosis pengguna.
pub fn reset_health_state_on_activation(existing: Option<&Record>, patch: Record) -> Record {
    if patch.get("testStatus").and_then(Value::as_str) != Some("active") {
        return patch;
    }

    let mut normalized = patch;
    normalized.insert("testStatus".into(), json!("active"));
    // Referensi memakai `Object.hasOwn`: kunci yang tidak dikirim patch **tidak** ditambahkan,
    // sehingga jejak galat lama dari baris yang dimerge tetap bertahan.
    normalized.insert("errorCode".into(), Value::Null);
    normalized.insert("rateLimitedUntil".into(), Value::Null);
    normalized.insert("backoffLevel".into(), json!(0));

    if let Some(existing) = existing {
        for key in existing.keys() {
            if key.starts_with(MODEL_LOCK_PREFIX) {
                normalized.insert(key.clone(), Value::Null);
            }
        }
    }

    normalized
}

pub fn get_all(connection: &Connection, filter: &Filter) -> Result<Vec<Record>> {
    let mut sql = format!("SELECT {SELECT_COLUMNS} FROM providerConnections");
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();

    if let Some(provider) = &filter.provider {
        params.push(Value::from(provider.clone()));
        clauses.push(format!("provider = ?{}", params.len()));
    }
    if let Some(is_active) = filter.is_active {
        params.push(Value::from(if is_active { 1 } else { 0 }));
        clauses.push(format!("isActive = ?{}", params.len()));
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }

    let rows = connection.all(&sql, &params)?;
    let mut list: Vec<Record> = rows.iter().map(row_to_connection).collect();
    list.sort_by_key(|record| {
        as_i64(record.get("priority")).unwrap_or(DEFAULT_SORT_PRIORITY)
    });
    Ok(list)
}

pub fn get_by_id(connection: &Connection, id: &str) -> Result<Option<Record>> {
    let rows = connection.all(
        &format!("SELECT {SELECT_COLUMNS} FROM providerConnections WHERE id = ?1"),
        &[Value::from(id)],
    )?;
    Ok(rows.first().map(row_to_connection))
}

/// Cari koneksi yang identitasnya sama dengan payload baru.
///
/// Aturan per provider sengaja berbeda; lihat komentar di badan fungsi.
fn find_existing(candidates: &[Record], data: &Record) -> Option<Record> {
    let auth_type = text_of(data, "authType").unwrap_or_default();
    let provider = text_of(data, "provider").unwrap_or_default();
    let email = text_of(data, "email");

    if auth_type == "oauth" {
        let email = email?;
        let specific = data.get("providerSpecificData");
        let incoming_ws = specific
            .and_then(|value| value.get("chatgptAccountId"))
            .and_then(Value::as_str);
        let incoming_username = specific
            .and_then(|value| value.get("username"))
            .and_then(Value::as_str);

        return candidates.iter().find(|candidate| {
            if text_of(candidate, "authType").as_deref() != Some("oauth") {
                return false;
            }
            if text_of(candidate, "email").as_deref() != Some(email.as_str()) {
                return false;
            }
            let candidate_specific = candidate.get("providerSpecificData");
            let existing_ws = candidate_specific
                .and_then(|value| value.get("chatgptAccountId"))
                .and_then(Value::as_str);

            // Codex bisa punya beberapa grant OAuth untuk email yang sama. Refresh token
            // bersifat sekali pakai, jadi login baru hanya boleh menimpa baris lama bila
            // keduanya menunjuk akun ChatGPT yang sama.
            if provider == "codex" {
                return match (incoming_ws, existing_ws) {
                    (Some(incoming), Some(existing)) => incoming == existing,
                    _ => false,
                };
            }

            match (incoming_ws, existing_ws) {
                (Some(incoming), Some(existing)) => return incoming == existing,
                (Some(_), None) => return false,
                (None, Some(_)) => return false,
                (None, None) => {}
            }

            // Non-workspace: cocokkan (email + username) supaya akun dari IdP berbeda tidak
            // saling menimpa. Bila hanya satu sisi punya username, anggap identitas berbeda.
            let existing_username = candidate_specific
                .and_then(|value| value.get("username"))
                .and_then(Value::as_str);
            match (incoming_username, existing_username) {
                (Some(incoming), Some(existing)) => incoming == existing,
                (Some(_), None) | (None, Some(_)) => false,
                (None, None) => true,
            }
        })
        .cloned();
    }

    if auth_type == "apikey" {
        let name = text_of(data, "name")?;
        return candidates
            .iter()
            .find(|candidate| {
                text_of(candidate, "authType").as_deref() == Some("apikey")
                    && text_of(candidate, "name").as_deref() == Some(name.as_str())
            })
            .cloned();
    }

    // access_token: tidak pernah dedup — pengguna mengelola duplikatnya sendiri.
    None
}

/// Nama koneksi untuk provider tertentu, mengikuti `deriveConnectionName()`.
fn derive_connection_name(data: &Record, fallback: &str) -> String {
    if text_of(data, "provider").as_deref() != Some("github") {
        return fallback.to_string();
    }
    let specific = data.get("providerSpecificData");
    for key in ["githubLogin", "githubEmail"] {
        if let Some(value) = specific.and_then(|value| value.get(key)).and_then(Value::as_str) {
            return value.to_string();
        }
    }
    if let Some(email) = text_of(data, "email") {
        return email;
    }
    if let Some(value) = specific
        .and_then(|value| value.get("githubName"))
        .and_then(Value::as_str)
    {
        return value.to_string();
    }
    fallback.to_string()
}

/// UUID v4 tanpa dependensi tambahan; dipakai juga repo lain supaya bentuk ID konsisten.
pub(crate) fn new_uuid_v4() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    // Sumber acak sederhana: waktu + alamat heap + penghitung proses. Bukan CSPRNG, cukup
    // untuk ID baris; kolom ini tidak dipakai sebagai rahasia.
    let counter = {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        COUNTER.fetch_add(1, Ordering::Relaxed)
    };
    let heap = Box::new(0u8);
    let address = heap.as_ref() as *const u8 as u64;
    let mixed = (nanos as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(address)
        .wrapping_add(counter.wrapping_mul(0xD6E8_FEB8_6659_FD93));
    let second = (nanos >> 64) as u64 ^ mixed.rotate_left(17);

    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&mixed.to_le_bytes());
    bytes[8..].copy_from_slice(&second.to_le_bytes());
    bytes[6] = (bytes[6] & 0x0F) | 0x40; // versi 4
    bytes[8] = (bytes[8] & 0x3F) | 0x80; // varian RFC 4122

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Buat atau gabungkan koneksi provider. `Err` hanya untuk konflik nama yang tidak diizinkan.
pub fn create(connection: &mut Connection, data: Record) -> Result<std::result::Result<Record, NameConflict>> {
    let now = crate::backup::now_iso8601();
    let provider = text_of(&data, "provider").unwrap_or_default();
    let auth_type = text_of(&data, "authType").unwrap_or_else(|| "oauth".to_string());

    let allow_overwrite = match data.get("allowOverwrite") {
        Some(Value::Bool(false)) => false,
        _ => true,
    };

    let candidates = if auth_type == "apikey" && data.contains_key("name") {
        let name = text_of(&data, "name").unwrap_or_default();
        connection.all(
            &format!("SELECT {SELECT_COLUMNS} FROM providerConnections WHERE provider = ?1 AND authType = ?2 AND name = ?3"),
            &[Value::from(provider.clone()), Value::from("apikey"), Value::from(name)],
        )?
    } else {
        connection.all(
            &format!("SELECT {SELECT_COLUMNS} FROM providerConnections WHERE provider = ?1"),
            &[Value::from(provider.clone())],
        )?
    }
    .iter()
    .map(row_to_connection)
    .collect::<Vec<_>>();

    let pool_size = connection
        .get_text(
            "SELECT COUNT(*) FROM providerConnections WHERE provider = ?1",
            &[Value::from(provider.clone())],
        )?
        .and_then(|text| text.parse::<i64>().ok())
        .unwrap_or(candidates.len() as i64);

    let existing = find_existing(&candidates, &data);

    if let Some(existing) = existing {
        // Konflik nama pada koneksi apikey dulu diam-diam menimpa apiKey tersimpan, sehingga
        // skrip yang memakai nama berulang menghapus isi pool tanpa peringatan.
        if !allow_overwrite {
            return Ok(Err(NameConflict {
                existing_id: text_of(&existing, "id").unwrap_or_default(),
                existing_name: text_of(&existing, "name").unwrap_or_default(),
                provider: provider.clone(),
            }));
        }

        let normalized = reset_health_state_on_activation(Some(&existing), data);
        let mut merged = existing;
        for (key, value) in normalized {
            merged.insert(key, value);
        }
        merged.insert("updatedAt".into(), Value::from(now));
        upsert(connection, &merged)?;
        return Ok(Ok(merged));
    }

    let mut connection_name = text_of(&data, "name");
    if connection_name.is_none() && (auth_type == "oauth" || auth_type == "access_token") {
        let fallback = text_of(&data, "email").unwrap_or_else(|| format!("Account {}", pool_size + 1));
        connection_name = Some(derive_connection_name(&data, &fallback));
    }

    let priority = match as_i64(data.get("priority")) {
        Some(value) if value != 0 => value,
        _ => {
            let max = connection
                .get_text(
                    "SELECT MAX(priority) FROM providerConnections WHERE provider = ?1",
                    &[Value::from(provider.clone())],
                )?
                .and_then(|text| text.parse::<i64>().ok())
                .unwrap_or(0);
            max + 1
        }
    };

    let is_active = match data.get("isActive") {
        Some(value) if !value.is_null() => value.clone(),
        _ => Value::Bool(true),
    };

    let mut record = Map::new();
    record.insert("id".into(), Value::from(new_uuid_v4()));
    record.insert("provider".into(), Value::from(provider));
    record.insert("authType".into(), Value::from(auth_type));
    record.insert(
        "name".into(),
        connection_name.map(Value::from).unwrap_or(Value::Null),
    );
    record.insert("priority".into(), Value::from(priority));
    record.insert("isActive".into(), is_active);
    record.insert("createdAt".into(), Value::from(now.clone()));
    record.insert("updatedAt".into(), Value::from(now));

    for field in OPTIONAL_FIELDS {
        if let Some(value) = data.get(*field) {
            if !value.is_null() {
                record.insert((*field).to_string(), value.clone());
            }
        }
    }
    if let Some(specific) = data.get("providerSpecificData") {
        if specific.as_object().map(|map| !map.is_empty()).unwrap_or(false) {
            record.insert("providerSpecificData".into(), specific.clone());
        }
    }
    if let Some(email) = data.get("email") {
        record.insert("email".into(), email.clone());
    }

    // Field yang tidak dikenal versi ini tetap disimpan di kolom `data`. Referensi membuangnya,
    // tetapi membuang data pengguna saat upgrade tidak bisa dibatalkan; kolom `data` memang
    // disediakan untuk itu, dan `row_to_connection` mengembalikannya apa adanya.
    let known: Vec<&str> = ["id", "provider", "authType", "name", "priority", "isActive", "createdAt", "updatedAt", "allowOverwrite"]
        .into_iter()
        .chain(OPTIONAL_FIELDS.iter().copied())
        .chain(["providerSpecificData", "email"])
        .collect();
    for (key, value) in &data {
        if known.contains(&key.as_str()) || value.is_null() {
            continue;
        }
        record.insert(key.clone(), value.clone());
    }

    upsert(connection, &record)?;
    Ok(Ok(record))
}

/// Perbarui koneksi secara atomik (baca-gabung-tulis) di dalam transaksi.
///
/// Atomik karena refresh token OAuth bisa berjalan bersamaan dengan pembaruan status dari
/// dashboard; tanpa transaksi, salah satunya hilang.
pub fn update(connection: &mut Connection, id: &str, data: Record) -> Result<Option<Record>> {
    let now = crate::backup::now_iso8601();
    let reorder_provider = data
        .contains_key("priority")
        .then(|| text_of(&data, "provider"));

    connection.transaction(|tx| {
        let raw = tx
            .query_row(
                &format!("SELECT {SELECT_COLUMNS} FROM providerConnections WHERE id = ?1"),
                [id],
                read_row,
            )
            .ok();

        let Some(raw) = raw else { return Ok(None) };
        let existing = row_to_connection(&raw);
        let provider = text_of(&existing, "provider").unwrap_or_default();

        let normalized = reset_health_state_on_activation(Some(&existing), data);
        let mut merged = existing;
        for (key, value) in normalized {
            merged.insert(key, value);
        }
        merged.insert("updatedAt".into(), Value::from(now.clone()));

        let params = connection_to_row(&merged);
        tx.execute(
            UPSERT_SQL,
            rusqlite::params_from_iter(bind_json(&params)),
        )?;

        if reorder_provider.is_some() {
            reorder_on(tx, &provider)?;
        }

        Ok(Some(merged))
    })
}

/// Hapus koneksi lalu normalisasi prioritas provider-nya.
pub fn delete(connection: &mut Connection, id: &str) -> Result<bool> {
    connection.transaction(|tx| {
        let provider: Option<String> = tx
            .query_row(
                "SELECT provider FROM providerConnections WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .ok();
        let Some(provider) = provider else {
            return Ok(false);
        };
        tx.execute("DELETE FROM providerConnections WHERE id = ?1", [id])?;
        reorder_on(tx, &provider)?;
        Ok(true)
    })
}

/// Hapus semua koneksi milik satu provider; mengembalikan jumlah yang terhapus.
pub fn delete_by_provider(connection: &Connection, provider: &str) -> Result<i64> {
    let before = connection
        .get_text(
            "SELECT COUNT(*) FROM providerConnections WHERE provider = ?1",
            &[Value::from(provider)],
        )?
        .and_then(|text| text.parse::<i64>().ok())
        .unwrap_or(0);
    connection.run(
        "DELETE FROM providerConnections WHERE provider = ?1",
        &[Value::from(provider)],
    )?;
    Ok(before)
}

pub fn reorder_provider(connection: &mut Connection, provider: &str) -> Result<()> {
    connection.transaction(|tx| reorder_on(tx, provider))
}

/// Buang field null dan `providerSpecificData` kosong. Mengembalikan jumlah field dibersihkan.
pub fn cleanup(connection: &mut Connection) -> Result<usize> {
    connection.transaction(|tx| {
        let rows = {
            let mut statement =
                tx.prepare(&format!("SELECT {SELECT_COLUMNS} FROM providerConnections"))?;
            read_rows(&mut statement, [])?
        };

        let mut cleaned = 0usize;
        for row in rows {
            let mut record = row_to_connection(&row);
            let mut dirty = false;
            for field in CLEANUP_FIELDS {
                let is_null = matches!(record.get(*field), None | Some(Value::Null));
                if is_null && record.remove(*field).is_some() {
                    cleaned += 1;
                    dirty = true;
                }
            }
            if let Some(Value::Object(specific)) = record.get("providerSpecificData") {
                if specific.is_empty() {
                    record.remove("providerSpecificData");
                    cleaned += 1;
                    dirty = true;
                }
            }
            if dirty {
                let params = connection_to_row(&record);
                tx.execute(UPSERT_SQL, rusqlite::params_from_iter(bind_json(&params)))?;
            }
        }
        Ok(cleaned)
    })
}

/// Normalisasi prioritas jadi 1..N.
///
/// Sengaja **tidak** dipanggil saat insert: koneksi baru sudah mendapat `MAX(priority)+1`
/// sehingga urutannya sama, dan melewatinya membuat impor O(n²).
fn reorder_on(tx: &rusqlite::Transaction<'_>, provider: &str) -> Result<()> {
    let rows = {
        let mut statement = tx.prepare(&format!(
            "SELECT {SELECT_COLUMNS} FROM providerConnections WHERE provider = ?1"
        ))?;
        read_rows(&mut statement, [provider])?
    };

    let mut list: Vec<Record> = rows.iter().map(row_to_connection).collect();
    list.sort_by(|left, right| {
        let left_priority = as_i64(left.get("priority")).unwrap_or(0);
        let right_priority = as_i64(right.get("priority")).unwrap_or(0);
        left_priority.cmp(&right_priority).then_with(|| {
            // Referensi: `new Date(b.updatedAt) - new Date(a.updatedAt)` (terbaru dulu).
            let left_stamp = text_of(left, "updatedAt").unwrap_or_default();
            let right_stamp = text_of(right, "updatedAt").unwrap_or_default();
            right_stamp.cmp(&left_stamp)
        })
    });

    for (index, record) in list.iter().enumerate() {
        let want = index as i64 + 1;
        if as_i64(record.get("priority")).unwrap_or(0) != want {
            tx.execute(
                "UPDATE providerConnections SET priority = ?1 WHERE id = ?2",
                rusqlite::params![want, text_of(record, "id").unwrap_or_default()],
            )?;
        }
    }
    Ok(())
}

/// Konversi nilai SQLite → JSON, dipakai lintas repo.
pub(crate) fn sql_to_json(value: rusqlite::types::Value) -> Value {
    use rusqlite::types::Value as Sql;
    match value {
        Sql::Null => Value::Null,
        Sql::Integer(number) => Value::from(number),
        Sql::Real(number) => Value::from(number),
        Sql::Text(text) => Value::from(text),
        Sql::Blob(bytes) => Value::from(String::from_utf8_lossy(&bytes).into_owned()),
    }
}

fn bind_json(values: &[Value]) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value as Sql;
    values
        .iter()
        .map(|value| match value {
            Value::Null => Sql::Null,
            Value::Bool(flag) => Sql::Integer(i64::from(*flag)),
            Value::Number(number) => {
                if let Some(int) = number.as_i64() {
                    Sql::Integer(int)
                } else if let Some(float) = number.as_f64() {
                    Sql::Real(float)
                } else {
                    Sql::Null
                }
            }
            Value::String(text) => Sql::Text(crate::helpers::strip_null_bytes(text).into_owned()),
            other => Sql::Text(other.to_string()),
        })
        .collect()
}

/// Versi publik [`bind_json`] untuk repo lain dalam crate ini.
pub(crate) fn bind_json_pub(values: &[Value]) -> Vec<rusqlite::types::Value> {
    bind_json(values)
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

    fn payload(provider: &str, auth_type: &str) -> Record {
        let mut record = Map::new();
        record.insert("provider".into(), json!(provider));
        record.insert("authType".into(), json!(auth_type));
        record
    }

    #[test]
    fn create_assigns_incrementing_priority_and_defaults_active() {
        let mut connection = db();
        let first = create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();
        let second = create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();

        assert_eq!(as_i64(first.get("priority")), Some(1));
        assert_eq!(as_i64(second.get("priority")), Some(2));
        assert_eq!(first.get("isActive"), Some(&Value::Bool(true)));
        assert_ne!(first.get("id"), second.get("id"));
    }

    #[test]
    fn create_generates_uuid_shaped_ids() {
        let mut connection = db();
        let record = create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();
        let id = text_of(&record, "id").unwrap();
        assert_eq!(id.len(), 36, "id tak berbentuk UUID: {id}");
        assert_eq!(&id[14..15], "4", "versi UUID harus 4: {id}");
    }

    #[test]
    fn oauth_same_email_and_username_updates_existing_row() {
        let mut connection = db();
        let mut first = payload("claude", "oauth");
        first.insert("email".into(), json!("a@example.com"));
        first.insert("providerSpecificData".into(), json!({ "username": "a" }));
        let created = create(&mut connection, first).unwrap().unwrap();

        let mut again = payload("claude", "oauth");
        again.insert("email".into(), json!("a@example.com"));
        again.insert("providerSpecificData".into(), json!({ "username": "a" }));
        again.insert("accessToken".into(), json!("baru"));
        let merged = create(&mut connection, again).unwrap().unwrap();

        assert_eq!(merged.get("id"), created.get("id"), "harusnya baris yang sama");
        assert_eq!(merged.get("accessToken"), Some(&json!("baru")));
        assert_eq!(get_all(&connection, &Filter::new()).unwrap().len(), 1);
    }

    #[test]
    fn codex_different_chatgpt_account_creates_second_row() {
        let mut connection = db();
        let mut first = payload("codex", "oauth");
        first.insert("email".into(), json!("a@example.com"));
        first.insert("providerSpecificData".into(), json!({ "chatgptAccountId": "ws-1" }));
        create(&mut connection, first).unwrap().unwrap();

        // Email sama, akun ChatGPT berbeda: grant OAuth baru tidak boleh menimpa yang lama.
        let mut second = payload("codex", "oauth");
        second.insert("email".into(), json!("a@example.com"));
        second.insert("providerSpecificData".into(), json!({ "chatgptAccountId": "ws-2" }));
        create(&mut connection, second).unwrap().unwrap();

        assert_eq!(
            get_all(&connection, &Filter::new()).unwrap().len(),
            2,
            "akun Codex berbeda harus jadi dua baris"
        );
    }

    #[test]
    fn workspace_id_wins_over_username() {
        let mut connection = db();
        let mut first = payload("claude", "oauth");
        first.insert("email".into(), json!("a@example.com"));
        first.insert(
            "providerSpecificData".into(),
            json!({ "chatgptAccountId": "ws-1", "username": "lama" }),
        );
        let created = create(&mut connection, first).unwrap().unwrap();

        let mut second = payload("claude", "oauth");
        second.insert("email".into(), json!("a@example.com"));
        second.insert(
            "providerSpecificData".into(),
            json!({ "chatgptAccountId": "ws-1", "username": "baru" }),
        );
        let merged = create(&mut connection, second).unwrap().unwrap();

        assert_eq!(merged.get("id"), created.get("id"));
    }

    #[test]
    fn apikey_name_conflict_is_reported_not_silently_overwritten() {
        let mut connection = db();
        let mut first = payload("openai", "apikey");
        first.insert("name".into(), json!("Key 1"));
        first.insert("apiKey".into(), json!("sk-lama"));
        create(&mut connection, first).unwrap().unwrap();

        let mut second = payload("openai", "apikey");
        second.insert("name".into(), json!("Key 1"));
        second.insert("apiKey".into(), json!("sk-baru"));
        second.insert("allowOverwrite".into(), json!(false));

        let conflict = create(&mut connection, second).unwrap().unwrap_err();
        assert_eq!(conflict.existing_name, "Key 1");
        assert_eq!(conflict.provider, "openai");
        assert!(conflict.message().contains("allowOverwrite"));

        // Tanpa allowOverwrite eksplisit, penimpaan tetap diizinkan (perilaku referensi).
        let mut third = payload("openai", "apikey");
        third.insert("name".into(), json!("Key 1"));
        third.insert("apiKey".into(), json!("sk-baru"));
        let merged = create(&mut connection, third).unwrap().unwrap();
        assert_eq!(merged.get("apiKey"), Some(&json!("sk-baru")));
        assert_eq!(get_all(&connection, &Filter::new()).unwrap().len(), 1);
    }

    #[test]
    fn access_token_never_dedupes() {
        let mut connection = db();
        let mut first = payload("openai", "access_token");
        first.insert("email".into(), json!("a@example.com"));
        create(&mut connection, first).unwrap().unwrap();

        let mut second = payload("openai", "access_token");
        second.insert("email".into(), json!("a@example.com"));
        create(&mut connection, second).unwrap().unwrap();

        assert_eq!(get_all(&connection, &Filter::new()).unwrap().len(), 2);
    }

    #[test]
    fn activation_clears_rate_limit_backoff_and_model_locks() {
        let mut connection = db();
        let mut first = payload("claude", "oauth");
        first.insert("name".into(), json!("Akun"));
        let created = create(&mut connection, first).unwrap().unwrap();
        let id = text_of(&created, "id").unwrap();

        let mut broken = Map::new();
        broken.insert("rateLimitedUntil".into(), json!("2030-01-01T00:00:00.000Z"));
        broken.insert("backoffLevel".into(), json!(7));
        broken.insert("errorCode".into(), json!("429"));
        broken.insert("modelLock_gpt".into(), json!("2030-01-01T00:00:00.000Z"));
        broken.insert("lastError".into(), json!("rate limited"));
        update(&mut connection, &id, broken).unwrap().unwrap();

        let mut heal = Map::new();
        heal.insert("testStatus".into(), json!("active"));
        let healed = update(&mut connection, &id, heal).unwrap().unwrap();

        assert_eq!(healed.get("rateLimitedUntil"), Some(&Value::Null));
        assert_eq!(healed.get("backoffLevel"), Some(&json!(0)));
        assert_eq!(healed.get("errorCode"), Some(&Value::Null));
        assert_eq!(healed.get("modelLock_gpt"), Some(&Value::Null));
        // Jejak diagnosis tetap ada.
        assert_eq!(healed.get("lastError"), Some(&json!("rate limited")));
    }

    #[test]
    fn non_active_patch_keeps_health_state() {
        let mut connection = db();
        let first = create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();
        let id = text_of(&first, "id").unwrap();

        let mut patch = Map::new();
        patch.insert("rateLimitedUntil".into(), json!("2030-01-01T00:00:00.000Z"));
        update(&mut connection, &id, patch).unwrap().unwrap();

        let updated = get_by_id(&connection, &id).unwrap().unwrap();
        assert_eq!(
            updated.get("rateLimitedUntil"),
            Some(&json!("2030-01-01T00:00:00.000Z")),
            "tanpa testStatus active, cooldown harus dipertahankan"
        );
    }

    #[test]
    fn filter_by_provider_and_active() {
        let mut connection = db();
        create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();
        let mut inactive = payload("openai", "apikey");
        inactive.insert("isActive".into(), json!(false));
        create(&mut connection, inactive).unwrap().unwrap();

        assert_eq!(
            get_all(&connection, &Filter::new().provider("claude")).unwrap().len(),
            1
        );
        assert_eq!(
            get_all(&connection, &Filter::new().is_active(true)).unwrap().len(),
            1
        );
        assert_eq!(
            get_all(&connection, &Filter::new().is_active(false)).unwrap().len(),
            1
        );
    }

    #[test]
    fn delete_renumbers_priorities_contiguously() {
        let mut connection = db();
        for _ in 0..3 {
            create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();
        }
        let list = get_all(&connection, &Filter::new()).unwrap();
        let middle = text_of(&list[1], "id").unwrap();

        assert!(delete(&mut connection, &middle).unwrap());

        let remaining = get_all(&connection, &Filter::new()).unwrap();
        assert_eq!(remaining.len(), 2);
        let priorities: Vec<i64> = remaining
            .iter()
            .map(|record| as_i64(record.get("priority")).unwrap_or(-1))
            .collect();
        assert_eq!(priorities, vec![1, 2], "prioritas harus rapat 1..N");
    }

    #[test]
    fn delete_by_provider_reports_count() {
        let mut connection = db();
        create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();
        create(&mut connection, payload("claude", "oauth")).unwrap().unwrap();
        create(&mut connection, payload("openai", "apikey")).unwrap().unwrap();

        assert_eq!(delete_by_provider(&connection, "claude").unwrap(), 2);
        assert_eq!(get_all(&connection, &Filter::new()).unwrap().len(), 1);
    }

    #[test]
    fn cleanup_removes_null_fields_and_empty_specific_data() {
        let mut connection = db();
        let mut record = payload("claude", "oauth");
        record.insert("lastError".into(), Value::Null);
        record.insert("providerSpecificData".into(), json!({}));
        create(&mut connection, record).unwrap().unwrap();

        let cleaned = cleanup(&mut connection).unwrap();
        assert!(cleaned >= 1, "harus ada field yang dibersihkan");

        let stored = get_all(&connection, &Filter::new()).unwrap();
        let row = stored.first().expect("baris");
        assert!(!row.contains_key("providerSpecificData"));
    }

    #[test]
    fn roundtrip_preserves_unknown_fields_in_data_column() {
        let mut connection = db();
        let mut record = payload("claude", "oauth");
        record.insert("fieldTakDikenal".into(), json!({ "nested": [1, 2, 3] }));
        let created = create(&mut connection, record).unwrap().unwrap();
        let id = text_of(&created, "id").unwrap();

        let reread = get_by_id(&connection, &id).unwrap().unwrap();
        assert_eq!(
            reread.get("fieldTakDikenal"),
            Some(&json!({ "nested": [1, 2, 3] })),
            "field masa depan harus selamat lewat kolom data"
        );
    }
}
