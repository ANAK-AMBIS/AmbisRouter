//! Tipe murni, aman dikompilasi ke `wasm32-unknown-unknown`.
//! Tidak boleh import axum / reqwest / rusqlite / futures di sini.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub mod providers;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    OpenAI,
    OpenAiResponses,
    Claude,
    Gemini,
    Antigravity,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, alias = "requireApiKey")]
    pub require_api_key: bool,
    #[serde(default, alias = "comboStrategy")]
    pub combo_strategy: String,
    #[serde(default, alias = "comboStickyRoundRobinLimit")]
    pub combo_sticky_round_robin_limit: usize,
    /// Field settings 9router lain dipertahankan apa adanya supaya PUT/PATCH tidak hilang.
    #[serde(default, flatten)]
    pub extra: Value,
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
}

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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Combo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub settings: Settings,
    pub connections: Vec<Connection>,
    pub nodes: Vec<ProviderNode>,
    pub api_keys: Vec<ApiKey>,
    pub combos: Vec<Combo>,
    pub aliases: HashMap<String, String>,
    pub pricing: Value,
    #[serde(default, alias = "customModels")]
    pub custom_models: Vec<Value>,
    #[serde(default, alias = "disabledModels")]
    pub disabled_models: HashMap<String, Vec<String>>,
    #[serde(default, alias = "mitmAlias")]
    pub mitm_alias: HashMap<String, String>,
    #[serde(default, alias = "proxyPools")]
    pub proxy_pools: Vec<Value>,
    #[serde(default, alias = "usageHistory")]
    pub usage_history: Vec<Value>,
    #[serde(default, alias = "requestDetails")]
    pub request_details: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct Credentials {
    pub api_key: Option<String>,
    pub access_token: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProviderRequest {
    pub provider: String,
    pub model: String,
    pub body: Value,
    pub base_url: String,
    pub credentials: Option<Credentials>,
    pub target_format: Format,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Route {
    pub provider: String,
    pub model: String,
    pub combo_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UsageEvent {
    pub ts_ms: u128,
    pub model: String,
    pub provider: String,
    pub connection_id: Option<String>,
    pub status: u16,
    pub latency_ms: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::providers;

    #[test]
    fn provider_catalog_matches_9router_registry() {
        assert!(providers::PRESETS.len() > 100);
        let openrouter = providers::get("openrouter").expect("openrouter preset");
        assert_eq!(openrouter.name, "OpenRouter");
        assert_eq!(openrouter.alias, "openrouter");
        assert!(providers::visible().all(|p| !p.hidden));
        assert!(!providers::models_for("antigravity").is_empty());
        assert!(!providers::models_for("ag").is_empty());
    }
}
