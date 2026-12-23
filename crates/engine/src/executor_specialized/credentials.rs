//! Struktur kredensial + resolusi lingkungan untuk executor khusus.
//!
//! Ini padanan ringkas bagian `credentials` yang dipakai buildUrl/buildHeaders
//! referensi: koneksi dibaca dari struct ini, dengan fallback env-var sama
//! seperti referensi (`process.env.AZURE_ENDPOINT`, dst.). Tidak ada I/O,
//! tidak ada jaringan — env dibaca dari tabel yang diberikan pemanggil supaya
//! bisa diuji deterministik.

use std::collections::HashMap;

/// Data providerSpecificData koneksi (subset yang dipakai executor khusus).
#[derive(Clone, Debug, Default)]
pub struct ProviderSpecificData {
    /// azure: endpoint, apiVersion, deployment, organization.
    pub azure_endpoint: Option<String>,
    pub api_version: Option<String>,
    pub deployment: Option<String>,
    pub organization: Option<String>,
    /// vertex: projectId, location.
    pub project_id: Option<String>,
    pub location: Option<String>,
    /// bedrock: region, accessKeyId, sessionToken.
    pub region: Option<String>,
    pub access_key_id: Option<String>,
    pub session_token: Option<String>,
    /// ollama-local: baseUrl host.
    pub base_url: Option<String>,
    /// codex: workspaceId / chatgptAccountId / accountId.
    pub workspace_id: Option<String>,
    pub chatgpt_account_id: Option<String>,
    pub account_id: Option<String>,
}

impl ProviderSpecificData {
    /// Bangun dari `serde_json::Value` (camelCase seperti JSON referensi).
    pub fn from_json(value: &serde_json::Value) -> Self {
        let get = |name: &str| -> Option<String> {
            value
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        Self {
            azure_endpoint: get("azureEndpoint"),
            api_version: get("apiVersion"),
            deployment: get("deployment"),
            organization: get("organization"),
            project_id: get("projectId"),
            location: get("location"),
            region: get("region"),
            access_key_id: get("accessKeyId"),
            session_token: get("sessionToken"),
            base_url: get("baseUrl"),
            workspace_id: get("workspaceId"),
            chatgpt_account_id: get("chatgptAccountId"),
            account_id: get("accountId"),
        }
    }
}

/// Kredensial koneksi, padanan objek `credentials` di referensi.
#[derive(Clone, Debug, Default)]
pub struct Credentials {
    pub api_key: Option<String>,
    pub access_token: Option<String>,
    /// github: copilot token hasil refresh (fallback ke access_token).
    pub copilot_token: Option<String>,
    /// gemini-cli / vertex: Google OAuth token.
    pub refresh_token: Option<String>,
    pub project_id: Option<String>,
    pub provider_specific: ProviderSpecificData,
}

impl Credentials {
    /// Kredensial API-key sederhana (punya apiKey saja).
    pub fn with_api_key(api_key: &str) -> Self {
        Self {
            api_key: Some(api_key.to_string()),
            ..Default::default()
        }
    }

    /// Kredensial OAuth sederhana (punya accessToken saja).
    pub fn with_access_token(access_token: &str) -> Self {
        Self {
            access_token: Some(access_token.to_string()),
            ..Default::default()
        }
    }
}

/// Tabel env-var untuk fallback deterministik (`AZURE_ENDPOINT`, dst.).
pub type EnvMap = HashMap<String, String>;

/// Baca satu env-var dari tabel env.
pub fn env_lookup(env: &EnvMap, key: &str) -> Option<String> {
    env.get(key).filter(|v| !v.is_empty()).cloned()
}
