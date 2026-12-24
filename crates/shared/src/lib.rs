//! Tipe murni, aman dikompilasi ke `wasm32-unknown-unknown`.
//! Tidak boleh import axum / reqwest / rusqlite / futures di sini.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub mod providers;

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    OpenAI,
    OpenAiResponses,
    Claude,
    Gemini,
    GeminiCli,
    Antigravity,
    Vertex,
    Kiro,
    Commandcode,
    Ollama,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    /// Default `true`: instalasi baru tidak membuka `/v1` tanpa API key.
    #[serde(default = "default_require_api_key", alias = "requireApiKey")]
    pub require_api_key: bool,
    #[serde(default, alias = "comboStrategy")]
    pub combo_strategy: String,
    #[serde(default, alias = "comboStickyRoundRobinLimit")]
    pub combo_sticky_round_robin_limit: usize,
    /// Field settings 9router lain dipertahankan apa adanya supaya PUT/PATCH tidak hilang.
    #[serde(default, flatten)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub extra: Value,
}

fn default_require_api_key() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            require_api_key: default_require_api_key(),
            combo_strategy: String::new(),
            combo_sticky_round_robin_limit: 0,
            extra: Value::default(),
        }
    }
}

impl Settings {
    pub fn to_value(&self) -> Value {
        let mut m = match &self.extra {
            Value::Object(m) => m.clone(),
            _ => Map::new(),
        };
        m.insert("requireApiKey".into(), Value::Bool(self.require_api_key));
        m.insert("comboStrategy".into(), Value::String(self.combo_strategy.clone()));
        m.insert(
            "comboStickyRoundRobinLimit".into(),
            Value::from(self.combo_sticky_round_robin_limit),
        );
        Value::Object(m)
    }

    pub fn apply(&mut self, patch: &Value) {
        let Some(obj) = patch.as_object() else { return };
        for (k, v) in obj {
            match k.as_str() {
                "requireApiKey" | "require_api_key" => {
                    if let Some(b) = v.as_bool() { self.require_api_key = b }
                }
                "comboStrategy" | "combo_strategy" => {
                    if let Some(s) = v.as_str() { self.combo_strategy = s.to_owned() }
                }
                "comboStickyRoundRobinLimit" | "combo_sticky_round_robin_limit" => {
                    if let Some(n) = v.as_u64() { self.combo_sticky_round_robin_limit = n as usize }
                }
                _ => {
                    if !self.extra.is_object() { self.extra = Value::Object(Map::new()); }
                    if let Some(m) = self.extra.as_object_mut() { m.insert(k.clone(), v.clone()); }
                }
            }
        }
    }
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub provider: String,
    #[serde(default, alias = "authType")]
    pub auth_type: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default, alias = "isActive")]
    pub is_active: bool,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub data: Value,
}

impl Connection {
    pub fn string(&self, key: &str) -> Option<String> {
        self.data.get(key).and_then(Value::as_str).map(str::to_owned)
    }
    pub fn object(&self, key: &str) -> Option<&Value> {
        self.data.get(key)
    }
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderNode {
    pub id: String,
    #[serde(default, alias = "type")]
    pub node_type: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, alias = "baseUrl")]
    pub base_url: Option<String>,
    #[serde(default, alias = "apiType")]
    pub api_type: Option<String>,
    /// Nama pendek di depan model (`prefix/model`) kalau berbeda dari `id`.
    #[serde(default)]
    pub prefix: Option<String>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ApiKey {
    pub id: String,
    pub key: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, alias = "machineId")]
    pub machine_id: Option<String>,
    #[serde(default, rename = "isActive", alias = "is_active")]
    pub is_active: bool,
    #[serde(default, alias = "accessRestricted")]
    pub access_restricted: bool,
    #[serde(default, alias = "accessAllow")]
    pub access_allow: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub limit: Option<KeyLimit>,
    /// ISO 8601; kosong berarti berlaku terus.
    #[serde(default, rename = "expiresAt", alias = "expires_at")]
    pub expires_at: Option<String>,
}

/// Satu batas pemakaian per periode untuk sebuah API key.
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyLimit {
    #[serde(rename = "type")]
    pub kind: LimitKind,
    pub value: f64,
    pub reset: LimitReset,
}

impl KeyLimit {
    /// Dari kolom `limitType`, `limitValue`, dan `limitReset`, dibaca seperti 9router.
    pub fn from_columns(kind: Option<&str>, value: Option<f64>, reset: Option<&str>) -> Option<Self> {
        let kind = match kind? {
            "" => return None,
            "tokens" => LimitKind::Tokens,
            _ => LimitKind::Usd,
        };
        let reset = match reset.unwrap_or_default() {
            "daily" => LimitReset::Daily,
            "weekly" => LimitReset::Weekly,
            "monthly" => LimitReset::Monthly,
            _ => LimitReset::Never,
        };
        value.filter(|value| *value > 0.0).map(|value| Self { kind, value, reset })
    }
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LimitKind {
    Usd,
    Tokens,
}

impl LimitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usd => "usd",
            Self::Tokens => "tokens",
        }
    }
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LimitReset {
    Never,
    Daily,
    Weekly,
    Monthly,
}

impl LimitReset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Combo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub settings: Settings,
    pub connections: Vec<Connection>,
    pub nodes: Vec<ProviderNode>,
    pub api_keys: Vec<ApiKey>,
    pub combos: Vec<Combo>,
    pub aliases: HashMap<String, String>,
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub pricing: Value,
    #[serde(default, alias = "customModels")]
    #[cfg_attr(feature = "ts", ts(type = "Array<unknown>"))]
    pub custom_models: Vec<Value>,
    #[serde(default, alias = "disabledModels")]
    pub disabled_models: HashMap<String, Vec<String>>,
    #[serde(default, alias = "mitmAlias")]
    pub mitm_alias: HashMap<String, String>,
    #[serde(default, alias = "proxyPools")]
    #[cfg_attr(feature = "ts", ts(type = "Array<unknown>"))]
    pub proxy_pools: Vec<Value>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Default)]
pub struct Credentials {
    pub api_key: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub copilot_token: Option<String>,
    pub project_id: Option<String>,
    /// `providerSpecificData` mentah (Bedrock/Vertex/Azure/Codex ...).
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub provider_specific: Value,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Route {
    pub provider: String,
    pub model: String,
    pub combo_name: Option<String>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UsageEvent {
    // ponytail: JSON number, bukan bigint (ts-rs default untuk u128/u64).
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub ts_ms: u128,
    pub model: String,
    pub provider: String,
    pub connection_id: Option<String>,
    pub status: u16,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub latency_ms: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub prompt_tokens: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub completion_tokens: u64,
    /// Bagian dari `prompt_tokens` yang dilayani dari cache provider (prompt caching).
    /// 0 bila provider tidak melapor. `default` agar JSONL lama tetap terbaca.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub cached_tokens: u64,
    /// Taksiran token input yang dihemat Token Saver untuk request ini (0 bila mati).
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub saved_tokens: u64,
    /// Dolar menurut harga API; taksiran untuk akun langganan.
    #[serde(default)]
    pub cost: f64,
    /// API key `/v1` yang dipakai. Tidak pernah ikut keluar lewat JSON.
    #[serde(skip)]
    pub api_key: Option<String>,
}

#[cfg(all(test, feature = "ts"))]
mod ts_export {
    use super::providers::{ModelPreset, ProviderPreset};
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use ts_rs::TS;

    /// ts-rs declaration without its generated header/import lines.
    fn decl<T: TS + 'static>() -> String {
        T::export_to_string()
            .expect("ts-rs export")
            .lines()
            .filter(|line| !line.starts_with("//") && !line.starts_with("import "))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned()
    }

    /// Turn `export type X = { ... };` into a formatted `export interface X { ... }`,
    /// injecting optional serde-alias fields (accepted on input by the backend).
    fn iface<T: TS + 'static>(aliases: &[&str]) -> String {
        let mut s = decl::<T>();
        s = s.replacen("export type ", "export interface ", 1);
        s = s.replacen(" = {", " {", 1);
        let s = s.trim_end_matches(';');
        let open = s.find(" { ").expect("struct declaration") + 3;
        let close = s.rfind(" }").expect("struct declaration end");
        let mut fields: Vec<String> = aliases.iter().map(|a| (*a).to_owned()).collect();
        fields.extend(
            s[open..close]
                .split(", ")
                .map(str::trim)
                .map(|f| f.trim_end_matches(',').trim())
                .filter(|f| !f.is_empty())
                .map(str::to_owned),
        );
        let body = fields
            .iter()
            .map(|f| format!("  {f},"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("{} {{\n{body}\n}}", &s[..open - 3])
    }

    #[test]
    fn export_types() {
        let mut out = String::new();
        out.push_str("// Generated from crates/shared/src/lib.rs by `cargo test -p ambis-shared --features ts export_types`.\n");
        out.push_str("// Mirrors the serialized JSON shapes of the Rust DTOs; do not edit by hand.\n\n");
        out.push_str(&decl::<Format>());
        out.push_str("\n\n");
        out.push_str(&iface::<Settings>(&[
            "[key: string]: unknown",
            "requireApiKey?: boolean",
            "comboStrategy?: string",
            "comboStickyRoundRobinLimit?: number",
        ]));
        out.push_str("\n\n");
        out.push_str(&iface::<Connection>(&[
            "authType?: string",
            "isActive?: boolean",
        ]));
        out.push_str("\n\n");
        out.push_str(&iface::<ProviderNode>(&[
            "type?: string | null",
            "baseUrl?: string | null",
            "apiType?: string | null",
        ]));
        out.push_str("\n\n");
        out.push_str(&iface::<ApiKey>(&[
            "machineId?: string | null",
            "is_active?: boolean",
            "accessRestricted?: boolean",
            "accessAllow?: Array<string>",
        ]));
        for part in [decl::<LimitKind>(), decl::<LimitReset>(), iface::<KeyLimit>(&[])] {
            out.push_str("\n\n");
            out.push_str(&part);
        }
        out.push_str("\n\n");
        out.push_str(&iface::<Combo>(&[]));
        out.push_str("\n\n");
        out.push_str(&iface::<Snapshot>(&[
            "customModels?: Array<unknown>",
            "disabledModels?: { [key: string]: Array<string> }",
            "mitmAlias?: { [key: string]: string }",
            "proxyPools?: Array<unknown>",
            "usageHistory?: Array<unknown>",
            "requestDetails?: Array<unknown>",
        ]));
        out.push_str("\n\n");
        out.push_str(&iface::<Credentials>(&[]));
        out.push_str("\n\n");
        out.push_str(&iface::<Route>(&[]));
        out.push_str("\n\n");
        out.push_str(&iface::<UsageEvent>(&[]));
        for part in [iface::<ProviderPreset>(&[]), iface::<ModelPreset>(&[])] {
            out.push_str("\n\n");
            out.push_str(&part);
        }
        out.push('\n');

        // ponytail: self-check — every required DTO must be present before we overwrite the file.
        for name in [
            "Format", "Settings", "Connection", "ProviderNode", "ApiKey", "Combo", "Snapshot",
            "Credentials", "Route", "UsageEvent", "ProviderPreset", "ModelPreset",
        ] {
            assert!(
                out.contains(&format!(" {name} ")),
                "missing exported type {name}"
            );
        }

        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("web/src/lib/types.generated.ts");
        fs::create_dir_all(path.parent().expect("parent dir")).expect("create web/src/lib");
        fs::write(&path, out).expect("write types.generated.ts");
    }
}

#[cfg(test)]
mod tests {
    use super::providers;

    #[test]
    fn provider_catalog_matches_9router_registry() {
        assert!(providers::catalog().presets.len() > 100);
        let openrouter = providers::get("openrouter").expect("openrouter preset");
        assert_eq!(openrouter.name, "OpenRouter");
        assert_eq!(openrouter.alias, "openrouter");
        assert!(providers::visible().all(|p| !p.hidden));
        assert!(!providers::models_for("antigravity").is_empty());
        assert!(!providers::models_for("ag").is_empty());
    }
}
