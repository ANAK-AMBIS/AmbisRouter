//! Skema deklaratif, salinan `src/lib/db/schema.js`.
//!
//! Setiap perubahan tabel/kolom/index **wajib** menaikkan `SCHEMA_VERSION` di referensi dan
//! di sini. Versi itu yang memicu backup sebelum perubahan; lupa menaikkan hanya
//! menghilangkan backup, tidak merusak auto-sync aditif.

/// Naikkan +1 setiap kali `TABLES` berubah.
pub const SCHEMA_VERSION: i64 = 2;

/// PRAGMA yang dipasang setiap kali koneksi dibuka. `busy_timeout` penting karena dashboard
/// dan gateway menulis bersamaan.
pub const PRAGMA_SQL: &str = "\
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;
PRAGMA mmap_size = 30000000;
PRAGMA cache_size = -64000;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
";

pub struct TableDef {
    pub name: &'static str,
    pub columns: &'static [(&'static str, &'static str)],
    /// Klausa PRIMARY KEY komposit; `None` berarti kunci ada di definisi kolom.
    pub composite_primary_key: Option<&'static str>,
    pub indexes: &'static [&'static str],
}

impl TableDef {
    /// `CREATE TABLE IF NOT EXISTS ...` persis seperti `buildCreateTableSql()` referensi.
    pub fn create_sql(&self) -> String {
        let mut parts: Vec<String> = self
            .columns
            .iter()
            .map(|(name, def)| format!("{name} {def}"))
            .collect();
        if let Some(primary_key) = self.composite_primary_key {
            parts.push(primary_key.to_string());
        }
        format!("CREATE TABLE IF NOT EXISTS {} ({})", self.name, parts.join(", "))
    }
}

pub const TABLES: &[TableDef] = &[
    TableDef {
        name: "_meta",
        columns: &[("key", "TEXT PRIMARY KEY"), ("value", "TEXT NOT NULL")],
        composite_primary_key: None,
        indexes: &[],
    },
    TableDef {
        name: "settings",
        columns: &[("id", "INTEGER PRIMARY KEY CHECK (id = 1)"), ("data", "TEXT NOT NULL")],
        composite_primary_key: None,
        indexes: &[],
    },
    TableDef {
        name: "providerConnections",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("provider", "TEXT NOT NULL"),
            ("authType", "TEXT NOT NULL"),
            ("name", "TEXT"),
            ("email", "TEXT"),
            ("priority", "INTEGER"),
            ("isActive", "INTEGER DEFAULT 1"),
            ("data", "TEXT NOT NULL"),
            ("createdAt", "TEXT NOT NULL"),
            ("updatedAt", "TEXT NOT NULL"),
        ],
        composite_primary_key: None,
        indexes: &[
            "CREATE INDEX IF NOT EXISTS idx_pc_provider ON providerConnections(provider)",
            "CREATE INDEX IF NOT EXISTS idx_pc_provider_active ON providerConnections(provider, isActive)",
            "CREATE INDEX IF NOT EXISTS idx_pc_priority ON providerConnections(provider, priority)",
        ],
    },
    TableDef {
        name: "providerNodes",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("type", "TEXT"),
            ("name", "TEXT"),
            ("data", "TEXT NOT NULL"),
            ("createdAt", "TEXT NOT NULL"),
            ("updatedAt", "TEXT NOT NULL"),
        ],
        composite_primary_key: None,
        indexes: &["CREATE INDEX IF NOT EXISTS idx_pn_type ON providerNodes(type)"],
    },
    TableDef {
        name: "proxyPools",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("isActive", "INTEGER DEFAULT 1"),
            ("testStatus", "TEXT"),
            ("data", "TEXT NOT NULL"),
            ("createdAt", "TEXT NOT NULL"),
            ("updatedAt", "TEXT NOT NULL"),
        ],
        composite_primary_key: None,
        indexes: &[
            "CREATE INDEX IF NOT EXISTS idx_pp_active ON proxyPools(isActive)",
            "CREATE INDEX IF NOT EXISTS idx_pp_status ON proxyPools(testStatus)",
        ],
    },
    TableDef {
        name: "apiKeys",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("key", "TEXT UNIQUE NOT NULL"),
            ("name", "TEXT"),
            ("machineId", "TEXT"),
            ("isActive", "INTEGER DEFAULT 1"),
            ("createdAt", "TEXT NOT NULL"),
            ("accessRestricted", "INTEGER DEFAULT 0"),
            ("accessAllow", "TEXT"),
            ("note", "TEXT"),
            ("limitType", "TEXT"),
            ("limitValue", "REAL"),
            ("limitReset", "TEXT"),
            ("expiresAt", "TEXT"),
        ],
        composite_primary_key: None,
        indexes: &["CREATE INDEX IF NOT EXISTS idx_ak_key ON apiKeys(key)"],
    },
    TableDef {
        name: "combos",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("name", "TEXT UNIQUE NOT NULL"),
            ("kind", "TEXT"),
            ("models", "TEXT NOT NULL"),
            ("createdAt", "TEXT NOT NULL"),
            ("updatedAt", "TEXT NOT NULL"),
        ],
        composite_primary_key: None,
        indexes: &["CREATE INDEX IF NOT EXISTS idx_combo_name ON combos(name)"],
    },
    TableDef {
        name: "kv",
        columns: &[
            ("scope", "TEXT NOT NULL"),
            ("key", "TEXT NOT NULL"),
            ("value", "TEXT NOT NULL"),
        ],
        composite_primary_key: Some("PRIMARY KEY (scope, key)"),
        indexes: &["CREATE INDEX IF NOT EXISTS idx_kv_scope ON kv(scope)"],
    },
    TableDef {
        name: "usageHistory",
        columns: &[
            ("id", "INTEGER PRIMARY KEY AUTOINCREMENT"),
            ("timestamp", "TEXT NOT NULL"),
            ("provider", "TEXT"),
            ("model", "TEXT"),
            ("connectionId", "TEXT"),
            ("apiKey", "TEXT"),
            ("endpoint", "TEXT"),
            ("promptTokens", "INTEGER DEFAULT 0"),
            ("completionTokens", "INTEGER DEFAULT 0"),
            ("cost", "REAL DEFAULT 0"),
            ("status", "TEXT"),
            ("tokens", "TEXT"),
            ("meta", "TEXT"),
        ],
        composite_primary_key: None,
        indexes: &[
            "CREATE INDEX IF NOT EXISTS idx_uh_ts ON usageHistory(timestamp DESC)",
            "CREATE INDEX IF NOT EXISTS idx_uh_provider ON usageHistory(provider)",
            "CREATE INDEX IF NOT EXISTS idx_uh_model ON usageHistory(model)",
            "CREATE INDEX IF NOT EXISTS idx_uh_conn ON usageHistory(connectionId)",
            "CREATE INDEX IF NOT EXISTS idx_uh_key_ts ON usageHistory(apiKey, timestamp)",
        ],
    },
    TableDef {
        name: "usageDaily",
        columns: &[("dateKey", "TEXT PRIMARY KEY"), ("data", "TEXT NOT NULL")],
        composite_primary_key: None,
        indexes: &[],
    },
    TableDef {
        name: "requestDetails",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("timestamp", "TEXT NOT NULL"),
            ("provider", "TEXT"),
            ("model", "TEXT"),
            ("connectionId", "TEXT"),
            ("status", "TEXT"),
            ("data", "TEXT NOT NULL"),
        ],
        composite_primary_key: None,
        indexes: &[
            "CREATE INDEX IF NOT EXISTS idx_rd_ts ON requestDetails(timestamp DESC)",
            "CREATE INDEX IF NOT EXISTS idx_rd_provider ON requestDetails(provider)",
            "CREATE INDEX IF NOT EXISTS idx_rd_model ON requestDetails(model)",
            "CREATE INDEX IF NOT EXISTS idx_rd_conn ON requestDetails(connectionId)",
        ],
    },
];

pub fn table(name: &str) -> Option<&'static TableDef> {
    TABLES.iter().find(|def| def.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eleven_tables_match_reference() {
        let names: Vec<&str> = TABLES.iter().map(|def| def.name).collect();
        assert_eq!(
            names,
            vec![
                "_meta",
                "settings",
                "providerConnections",
                "providerNodes",
                "proxyPools",
                "apiKeys",
                "combos",
                "kv",
                "usageHistory",
                "usageDaily",
                "requestDetails",
            ]
        );
    }

    #[test]
    fn eighteen_indexes_match_reference() {
        let total: usize = TABLES.iter().map(|def| def.indexes.len()).sum();
        assert_eq!(total, 18);
    }

    #[test]
    fn create_sql_matches_reference_shape() {
        let kv = table("kv").expect("kv harus ada");
        assert_eq!(
            kv.create_sql(),
            "CREATE TABLE IF NOT EXISTS kv (scope TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (scope, key))"
        );

        let settings = table("settings").expect("settings harus ada");
        assert_eq!(
            settings.create_sql(),
            "CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL)"
        );
    }

    #[test]
    fn pragma_sql_matches_reference() {
        assert!(PRAGMA_SQL.contains("PRAGMA journal_mode = WAL;"));
        assert!(PRAGMA_SQL.contains("PRAGMA busy_timeout = 5000;"));
        assert_eq!(PRAGMA_SQL.lines().count(), 7);
    }
}
