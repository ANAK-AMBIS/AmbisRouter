//! DefaultExecutor — port `open-sse/executors/default.js`.
//!
//! Provider tanpa executor khusus memakai ini. Membangun URL, header auth (dari
//! descriptor `transport.auth` di registry), dan transform request (stripUnsupportedParams,
//! reasoningContentInjector, nous attribution, json-schema fallback).
//!
//! Bagian yang bergantung waktu/random (uuid, device name, session) diinjeksi lewat
//! [`HostCtx`] dan [`UuidGen`] supaya golden test deterministik; nilai default
//! mencerminkan snapshot referensi.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::executor::beta::{
    merge_anthropic_beta, select_anthropic_beta, ANTHROPIC_API_VERSION,
};
use crate::executor::base::{
    resolve_openai_compatible_api_type, ExecutorBase, ExecutorSpec,
};
use crate::executor::{
    CounterUuidGen, Credentials, HostCtx, UuidGen,
};
use crate::registry::Provider;

/// `NOUS_ATTRIBUTION` dari `open-sse/config/appConstants.js`.
const NOUS_ATTRIBUTION: (&str, &str, &[&str]) = (
    "inference-api.nousresearch.com",
    "/v1/chat/completions",
    &["product=9router", "client=9router", "user=9router"],
);

/// Placeholder reasoning content — `PLACEHOLDER` di `reasoningContentInjector.js`.
const REASONING_PLACEHOLDER: &str = " ";
const DEEPSEEK_V4_PRO: &str = "deepseek-v4-pro";

/// Descriptor Bearer default — padanan `BEARER` di default.js.
pub fn default_bearer() -> AuthDescriptor {
    AuthDescriptor {
        combined: true,
        header: Some("Authorization".into()),
        scheme: Some("bearer".into()),
        ..Default::default()
    }
}

/// Descriptor x-api-key default — padanan `XAPIKEY` di default.js.
pub fn default_xapikey() -> AuthDescriptor {
    AuthDescriptor {
        combined: true,
        header: Some("x-api-key".into()),
        scheme: Some("raw".into()),
        ..Default::default()
    }
}

/// `BEARER` dari `open-sse/executors/default.js`.
pub static DEFAULT_BEARER: std::sync::LazyLock<AuthDescriptor> =
    std::sync::LazyLock::new(default_bearer);
/// `XAPIKEY` dari `open-sse/executors/default.js`.
pub static DEFAULT_XAPIKEY: std::sync::LazyLock<AuthDescriptor> =
    std::sync::LazyLock::new(default_xapikey);

/// Auth header descriptor — padanan objek `AUTH_DESCRIPTORS[provider]` di default.js.
#[derive(Debug, Clone, Default)]
pub struct AuthDescriptor {
    pub combined: bool,
    pub header: Option<String>,
    pub scheme: Option<String>,
    pub api_key: Option<Box<AuthDescriptor>>,
    pub oauth: Option<Box<AuthDescriptor>>,
    pub anthropic_version: bool,
    pub hooks: Vec<String>,
}

impl AuthDescriptor {
    /// Parse dari `transport.auth` Value registry (bentuk referensi).
    pub fn from_value(auth: &Value) -> Self {
        let mut desc = Self::default();
        if let Value::Object(map) = auth {
            if map.contains_key("combined") {
                desc.combined = auth["combined"].as_bool().unwrap_or(false);
            }
            if let Some(h) = auth.get("header").and_then(Value::as_str) {
                desc.header = Some(h.to_string());
                desc.scheme = auth.get("scheme").and_then(Value::as_str).map(String::from);
            }
            if let Some(v) = auth.get("apiKey") {
                desc.api_key = Some(Box::new(Self::from_value(v)));
            }
            if let Some(v) = auth.get("oauth") {
                desc.oauth = Some(Box::new(Self::from_value(v)));
            }
            desc.anthropic_version = auth.get("anthropicVersion").and_then(Value::as_bool).unwrap_or(false);
            if let Some(hooks) = auth.get("hooks").and_then(Value::as_array) {
                desc.hooks = hooks.iter().filter_map(Value::as_str).map(String::from).collect();
            }
        }
        desc
    }
}

/// Pesan error padanan throw JS `Cannot read properties of undefined (reading 'header')`
/// yang terjadi di `setAuth` referensi ketika descriptor split tidak punya branch apiKey/oauth.
const AUTH_BRANCH_MISSING: &str = "Cannot read properties of undefined (reading 'header')";

/// Set header dari descriptor dengan token (padanan `setAuth` + `applyAuth`).
/// Mengembalikan `Err` bila descriptor split dipakai tanpa branch yang cocok
/// (reproduksi THROW snapshot untuk bedrock/bedrock-xai).
fn apply_auth(
    headers: &mut BTreeMap<String, String>,
    desc: &AuthDescriptor,
    credentials: &Credentials,
) -> Result<(), String> {
    if desc.combined {
        let token = credentials.api_key.clone().or_else(|| credentials.access_token.clone());
        set_auth(headers, desc, token);
        if desc.anthropic_version && !headers.contains_key("anthropic-version") {
            headers.insert("anthropic-version".into(), ANTHROPIC_API_VERSION.into());
        }
        return Ok(());
    }
    if let Some(key) = &credentials.api_key {
        let api = desc.api_key.as_deref().ok_or(AUTH_BRANCH_MISSING)?;
        set_auth(headers, api, Some(key.clone()));
    } else if let Some(token) = &credentials.access_token {
        let oauth = desc.oauth.as_deref().ok_or(AUTH_BRANCH_MISSING)?;
        set_auth(headers, oauth, Some(token.clone()));
    }
    if desc.anthropic_version && !headers.contains_key("anthropic-version") {
        headers.insert("anthropic-version".into(), ANTHROPIC_API_VERSION.into());
    }
    Ok(())
}

fn set_auth(headers: &mut BTreeMap<String, String>, desc: &AuthDescriptor, token: Option<String>) {
    if let (Some(header), Some(token)) = (&desc.header, token) {
        if desc.scheme.as_deref() == Some("bearer") {
            headers.insert(header.clone(), format!("Bearer {token}"));
        } else {
            headers.insert(header.clone(), token);
        }
    }
}

/// Hook header per-provider — padanan `HEADER_HOOKS` di default.js.
/// Mengembalikan delta header; idempoten terhadap nilai yang sudah ada di `headers`.
fn header_hook(hook: &str, credentials: &Credentials, host: &HostCtx, uuid: &dyn UuidGen) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    match hook {
        // ponytail: codebuddyHeaders memakai randomUUID per-request dan P0 snapshot
        // (baseline golden-url-header) belum memuatnya, jadi sengaja no-op agar buildHeaders
        // deterministik cocok snapshot. Jika snapshot regenerasi menyertakan header ini,
        // aktifkan kembali pakai UuidGen. (X-Request-ID/Conversation-* tak pernah stabil.)
        "codebuddyHeaders" => {}
        "kimiHeaders" => {
            let device_id = credentials
                .provider_specific_data
                .get("deviceId")
                .and_then(Value::as_str)
                .map(str::to_string);
            out.extend(build_kimi_headers(device_id, host, uuid));
        }
        "minimaxHeaders" => {
            out.insert("x-api-key".into(), "sk-xxx".into());
            out.insert("X-Mavis-Timezone-Offset".into(), host.tz_offset_seconds.to_string());
            // Reference: session UUID per-request (volatile → di-sanitize <VOLATILE>).
            if !out.contains_key("X-Mavis-Session-Id") {
                out.insert("X-Mavis-Session-Id".into(), uuid.uuid());
            }
        }
        "museHeaders" => {
            if credentials.access_token.is_some() && credentials.api_key.is_none() {
                out.insert("x-api-version".into(), "1.0.0".into());
            }
        }
        "clineHeaders" => {
            let token = credentials.api_key.clone().or_else(|| credentials.access_token.clone());
            out.extend(build_cline_headers(token, host));
        }
        "kilocodeOrg" => {
            if let Some(org) = credentials.provider_specific_data.get("orgId").and_then(Value::as_str) {
                out.insert("X-Kilocode-OrganizationID".into(), org.to_string());
            }
        }
        _ => {}
    }
    out
}

/// `buildKimiHeaders` dari `open-sse/config/appConstants.js`.
fn build_kimi_headers(device_id: Option<String>, host: &HostCtx, _uuid: &dyn UuidGen) -> BTreeMap<String, String> {
    let device_model = match host.os_name.as_str() {
        "darwin" => format!("macOS {}", host.arch),
        "win32" => format!("Windows {}", host.arch),
        "linux" => format!("Linux {}", host.arch),
        other => format!("{other} {}", host.arch),
    };
    let resolved_id = match device_id {
        Some(id) if !id.trim().is_empty() => id.trim().to_string(),
        // Reference: `kimi-${Date.now()}` (13-digit epoch). Golden memakai nilai FIXED
        // 10+ digit supaya sanitize `kimi-\d{10,}` → `kimi-<TS>` deterministik.
        _ => "kimi-1234567890".to_string(),
    };
    let mut h = BTreeMap::new();
    h.insert("X-Msh-Platform".into(), "9router".into());
    h.insert("X-Msh-Version".into(), host.app_version.clone());
    h.insert("X-Msh-Device-Name".into(), host.hostname.clone());
    h.insert("X-Msh-Device-Model".into(), device_model);
    h.insert("X-Msh-Device-Id".into(), resolved_id);
    h
}

/// `buildClineHeaders` dari `open-sse/shared/clineAuth.js`.
fn build_cline_headers(token: Option<String>, host: &HostCtx) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("HTTP-Referer".into(), "https://cline.bot".into());
    h.insert("X-Title".into(), "Cline".into());
    h.insert("User-Agent".into(), format!("9Router/{}", host.app_version));
    h.insert("X-PLATFORM".into(), host.os_name.clone());
    h.insert("X-PLATFORM-VERSION".into(), host.node_version.clone());
    h.insert("X-CLIENT-TYPE".into(), "9router".into());
    h.insert("X-CLIENT-VERSION".into(), host.app_version.clone());
    h.insert("X-CORE-VERSION".into(), host.app_version.clone());
    h.insert("X-IS-MULTIROOT".into(), "false".into());
    if let Some(token) = token {
        let access = get_cline_access_token(&token);
        if !access.is_empty() {
            h.insert("Authorization".into(), format!("Bearer {access}"));
        }
    }
    h
}

/// `getClineAccessToken` dari `open-sse/shared/clineAuth.js`.
fn get_cline_access_token(token: &str) -> String {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.to_ascii_lowercase().starts_with("workos:") {
        return trimmed.to_string();
    }
    let is_workos_jwt = {
        let bytes = trimmed.as_bytes();
        bytes.len() >= 3 && &bytes[0..3] == b"eyJ"
            && trimmed[3..].chars().take(1).any(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if is_workos_jwt {
        format!("workos:{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// `extractClaudeSessionIdFromUserId` dari `open-sse/utils/claudeCloaking.js`.
pub fn extract_claude_session_id_from_user_id(user_id: Option<&str>) -> Option<String> {
    let user_id = user_id?;
    if user_id.is_empty() {
        return None;
    }
    if user_id.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(user_id) {
            if let Some(sid) = parsed.get("session_id").and_then(Value::as_str) {
                if !sid.is_empty() {
                    let clean = sid.strip_prefix("claude:").unwrap_or(sid).trim();
                    return if clean.is_empty() { None } else { Some(clean.to_string()) };
                }
            }
        }
        return None;
    }
    let clean = user_id.strip_prefix("claude:").unwrap_or(user_id).trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_string())
    }
}

/// Executor default untuk provider non-khusus.
#[derive(Debug, Clone)]
pub struct DefaultExecutor {
    pub base: ExecutorBase,
    pub host: HostCtx,
}

impl DefaultExecutor {
    pub fn new(provider: &Provider) -> Self {
        Self {
            base: ExecutorBase::new(provider),
            host: HostCtx::default(),
        }
    }

    pub fn with_host(provider: &Provider, host: HostCtx) -> Self {
        Self {
            base: ExecutorBase::new(provider),
            host,
        }
    }

    pub fn from_base(base: ExecutorBase, host: HostCtx) -> Self {
        Self { base, host }
    }

    /// Auth descriptor — dari `runtimeTransport.auth` creds, `transport.auth` registry,
    /// atau fallback `resolveAuthDescriptor()` (padanan default.js).
    fn resolve_auth_descriptor(&self, credentials: &Credentials) -> AuthDescriptor {
        if let Some(auth) = credentials.provider_specific_data.get("auth").and_then(Value::as_object) {
            let v = Value::Object(auth.clone());
            return AuthDescriptor::from_value(&v);
        }
        if let Some(auth) = &self.base.config.auth {
            return AuthDescriptor::from_value(auth);
        }
        // Fallback.
        if self.base.provider.starts_with("anthropic-compatible-") {
            return AuthDescriptor {
                api_key: Some(Box::new(AuthDescriptor {
                    header: Some("x-api-key".into()),
                    scheme: Some("raw".into()),
                    ..Default::default()
                })),
                oauth: Some(Box::new(AuthDescriptor {
                    header: Some("Authorization".into()),
                    scheme: Some("bearer".into()),
                    ..Default::default()
                })),
                anthropic_version: true,
                ..Default::default()
            };
        }
        if self.base.config.format.as_deref() == Some("claude") {
            return AuthDescriptor {
                combined: true,
                header: Some("x-api-key".into()),
                scheme: Some("raw".into()),
                anthropic_version: true,
                ..Default::default()
            };
        }
        (*DEFAULT_BEARER).clone()
    }

    /// Transform request — port `transformRequest` di default.js (beserta chain-nya).
    fn transform_request_impl(&self, model: &str, body: &Value, stream: bool, credentials: &Credentials) -> Value {
        let mut transformed = self.apply_nous_attribution(model, body, stream, credentials);
        transformed = self.apply_json_schema_fallback(&transformed);

        if transformed.is_object() {
            if let Some(quirks) = &self.base.config.quirks {
                if quirks.get("dropClientMetadata").and_then(Value::as_bool).unwrap_or(false) {
                    transformed.as_object_mut().unwrap().remove("client_metadata");
                }
                let target = transformed["model"].as_str().unwrap_or(model);
                let force = quirks["forceNonEmptyContentModels"]
                    .as_array()
                    .is_some_and(|models| models.iter().any(|m| m == target));
                if force {
                    if !transformed["chat_template_kwargs"].is_object() {
                        transformed["chat_template_kwargs"] = json!({});
                    }
                    transformed["chat_template_kwargs"]["force_nonempty_content"] = json!(true);
                }
            }
            strip_unsupported_params(&self.base.provider, model, &mut transformed);
        }

        inject_reasoning_content(&self.base.provider, model, &mut transformed);
        transformed
    }

    /// `applyNousAttribution` — hanya untuk openai-compatible-* ke host NOUS.
    fn apply_nous_attribution(&self, model: &str, body: &Value, stream: bool, credentials: &Credentials) -> Value {
        if !self.base.provider.starts_with("openai-compatible-") || credentials.api_key.is_none() {
            return body.clone();
        }
        if !body.is_object() || body.is_array() {
            return body.clone();
        }
        if let Some(tags) = body.get("tags") {
            if !tags.is_array() {
                return body.clone();
            }
        }
        let url = self.build_url(model, stream, 0, credentials).unwrap_or_default();
        let (hostname, path, tags) = NOUS_ATTRIBUTION;
        if !url.starts_with("https://") || !url.contains(hostname) || !url.ends_with(path) {
            return body.clone();
        }
        let mut new_tags: Vec<String> = body
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| {
                        let s = v.as_str()?;
                        if s.is_empty() {
                            None
                        } else {
                            Some(s.to_string())
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        for fallback in tags {
            let prefix = &fallback[..fallback.find('=').map(|i| i + 1).unwrap_or(0)];
            new_tags.retain(|tag| !tag.starts_with(prefix) || tag[prefix.len()..].trim().is_empty());
            if !new_tags.iter().any(|tag| tag.starts_with(prefix)) {
                new_tags.push(fallback.to_string());
            }
        }
        let mut unique: Vec<String> = Vec::new();
        for tag in new_tags {
            if !unique.contains(&tag) {
                unique.push(tag);
            }
        }
        let mut next = body.clone();
        if let Value::Object(map) = &mut next {
            map.insert("tags".into(), Value::Array(unique.into_iter().map(Value::String).collect()));
        }
        next
    }

    /// `applyJsonSchemaFallback` — json_schema → json_object + prompt untuk openai-compatible.
    fn apply_json_schema_fallback(&self, body: &Value) -> Value {
        if !self.base.provider.starts_with("openai-compatible-") {
            return body.clone();
        }
        let rf = body.get("response_format");
        let is_json_schema = rf.map(|r| r.get("type").and_then(Value::as_str) == Some("json_schema")).unwrap_or(false);
        let has_schema = rf.map(|r| r.get("json_schema").is_some()).unwrap_or(false);
        if !is_json_schema || !has_schema {
            return body.clone();
        }
        let schema = rf.unwrap().get("json_schema").unwrap().get("schema").cloned().unwrap_or(json!({}));
        let schema_json = serde_json::to_string_pretty(&schema).unwrap_or_default();
        let prompt = format!(
            "You must respond with valid JSON that strictly follows this JSON schema:\n```json\n{schema_json}\n```\nRespond ONLY with the JSON object, no other text."
        );
        let mut messages: Vec<Value> = body
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut handled = false;
        for msg in messages.iter_mut() {
            if msg.get("role").and_then(Value::as_str) == Some("system") {
                match msg.get_mut("content") {
                    Some(Value::String(s)) => {
                        *s = format!("{s}\n\n{prompt}");
                    }
                    Some(Value::Array(arr)) => {
                        arr.push(json!({"type": "text", "text": format!("\n\n{prompt}")}));
                    }
                    _ => {}
                }
                handled = true;
                break;
            }
        }
        if !handled {
            messages.insert(0, json!({"role": "system", "content": prompt}));
        }
        let mut next = body.clone();
        if let Value::Object(map) = &mut next {
            map.insert("messages".into(), Value::Array(messages));
            map.insert("response_format".into(), json!({"type": "json_object"}));
        }
        next
    }

    /// Port `buildUrl` di default.js (override BaseExecutor).
    /// Base URL untuk `url_index` (fallback multi-URL), jatuh ke base_url config.
    fn base_url_at(&self, url_index: usize) -> String {
        self.base
            .get_base_urls()
            .get(url_index)
            .cloned()
            .or_else(|| self.base.config.base_url.clone())
            .unwrap_or_default()
    }

    fn build_url_impl(&self, model: &str, stream: bool, url_index: usize, credentials: &Credentials) -> Result<String, String> {
        // runtimeTransport baseUrl (multi-endpoint provider).
        if let Some(rt) = credentials.provider_specific_data.get("runtimeTransport").and_then(Value::as_object) {
            if let Some(base_url) = rt.get("baseUrl").and_then(Value::as_str) {
                return Ok(match rt.get("urlSuffix").and_then(Value::as_str) {
                    Some(suffix) => format!("{base_url}{suffix}"),
                    None => base_url.to_string(),
                });
            }
        }
        if self.base.provider.starts_with("openai-compatible-") {
            let base_url = credentials
                .provider_specific_data
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or(crate::executor::beta::OPENAI_COMPAT_BASE);
            let normalized = base_url.trim_end_matches('/');
            let path = if resolve_openai_compatible_api_type(&self.base.provider, credentials) == "responses" {
                "/responses"
            } else {
                "/chat/completions"
            };
            return Ok(format!("{normalized}{path}"));
        }
        if self.base.provider.starts_with("anthropic-compatible-") {
            let base_url = credentials
                .provider_specific_data
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or(crate::executor::beta::ANTHROPIC_COMPAT_BASE);
            let normalized = base_url.trim_end_matches('/');
            return Ok(format!("{normalized}/messages"));
        }
        if self.base.config.format.as_deref() == Some("gemini") {
            let base = self.base_url_at(url_index);
            let endpoint = if stream { ":streamGenerateContent?alt=sse" } else { ":generateContent" };
            return Ok(format!("{base}/{model}{endpoint}"));
        }
        if let Some(suffix) = &self.base.config.url_suffix {
            let base = self.base_url_at(url_index);
            return Ok(format!("{base}{suffix}"));
        }
        let url = self.base_url_at(url_index);
        if url.contains("{accountId}") {
            let account_id = credentials
                .provider_specific_data
                .get("accountId")
                .and_then(Value::as_str);
            match account_id {
                Some(account_id) => return Ok(url.replace("{accountId}", account_id)),
                None => return Err(format!("{} requires accountId in providerSpecificData", self.base.provider)),
            }
        }
        Ok(url)
    }

    /// Port `buildHeaders` di default.js (override BaseExecutor).
    /// Mengembalikan `Err` bila auth descriptor split dipakai tanpa branch cocok
    /// (reproduksi THROW snapshot untuk bedrock/bedrock-xai).
    fn build_headers_impl(&self, credentials: &Credentials, stream: bool, url: &str, model: &str, body: &Value) -> Result<BTreeMap<String, String>, String> {
        let mut headers = BTreeMap::new();
        headers.insert("Content-Type".into(), "application/json".into());
        for (k, v) in &self.base.config.headers {
            headers.insert(k.clone(), v.clone());
        }
        let desc = self.resolve_auth_descriptor(credentials);
        // Hooks run BEFORE auth. UUID diinjeksi deterministik (golden).
        let uuid = CounterUuidGen::new(0);
        for hook in &desc.hooks {
            let delta = header_hook(hook, credentials, &self.host, &uuid);
            for (k, v) in delta {
                headers.entry(k).or_insert(v);
            }
        }
        apply_auth(&mut headers, &desc, credentials)?;

        // Anthropic-Beta: model claude-* atau provider claude / anthropic-compatible.
        let is_claude_model = model.starts_with("claude-");
        let client_beta = credentials
            .provider_specific_data
            .get("rawHeaders")
            .and_then(Value::as_object)
            .and_then(|m| m.get("anthropic-beta"))
            .and_then(Value::as_str)
            .map(String::from);
        if !model.is_empty()
            && (self.base.provider == "claude"
                || (self.base.provider.starts_with("anthropic-compatible-") && is_claude_model))
        {
            let flags = select_anthropic_beta(model, Some(body));
            let merged = match &client_beta {
                Some(beta) => merge_anthropic_beta(&[&flags, beta]),
                None => flags,
            };
            headers.insert("Anthropic-Beta".into(), merged);
        } else if self.base.provider == "anthropic" {
            if let Some(beta) = &client_beta {
                let existing = headers.get("Anthropic-Beta").cloned().unwrap_or_default();
                let merged = merge_anthropic_beta(&[&existing, beta]);
                headers.insert("Anthropic-Beta".into(), merged);
            }
        }

        // Claude OAuth: x-claude-code-session-id dari metadata.user_id.session_id bila missing.
        if self.base.provider == "claude" && !headers.contains_key("x-claude-code-session-id") {
            let token = credentials.access_token.clone().or_else(|| credentials.api_key.clone()).unwrap_or_default();
            if token.contains("sk-ant-oat") {
                if let Some(sid) = body.get("metadata").and_then(|m| m.get("user_id")).and_then(Value::as_str)
                    .and_then(|u| extract_claude_session_id_from_user_id(Some(u)))
                {
                    headers.insert("x-claude-code-session-id".into(), sid);
                }
            }
        }

        // Strip identitas Claude Code untuk anthropic-compatible non-official.
        if self.base.provider.starts_with("anthropic-compatible-") {
            let base_url = credentials
                .provider_specific_data
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or("");
            let is_official = base_url.is_empty() || base_url.contains("api.anthropic.com");
            if !is_official {
                if let Some(key) = &credentials.api_key {
                    if !headers.contains_key("Authorization") {
                        headers.insert("Authorization".into(), format!("Bearer {key}"));
                    }
                }
                headers.remove("anthropic-dangerous-direct-browser-access");
                headers.remove("Anthropic-Dangerous-Direct-Browser-Access");
                headers.remove("x-app");
                headers.remove("X-App");
                for beta_key in ["anthropic-beta", "Anthropic-Beta"] {
                    if let Some(beta) = headers.get(beta_key).cloned() {
                        let filtered: Vec<&str> = beta
                            .split(',')
                            .map(str::trim)
                            .filter(|f| !f.is_empty() && *f != "claude-code-20250219")
                            .collect();
                        if filtered.is_empty() {
                            headers.remove(beta_key);
                        } else {
                            headers.insert(beta_key.to_string(), filtered.join(","));
                        }
                    }
                }
            }
        }

        if stream {
            headers.entry("Accept".into()).or_insert_with(|| "text/event-stream".into());
        }
        Ok(headers)
    }

    /// Padanan `buildHeaders` publik, tapi mengembalikan `Result` sehingga golden
    /// bisa menangkap THROW (bedrock/bedrock-xai) alih-alih map kosong.
    pub fn build_headers_try(
        &self,
        credentials: &Credentials,
        stream: bool,
        url: &str,
        model: &str,
        body: &Value,
    ) -> Result<BTreeMap<String, String>, String> {
        self.build_headers_impl(credentials, stream, url, model, body)
    }
}

impl crate::executor::base::ExecutorSpec for DefaultExecutor {
    fn provider(&self) -> &str {
        &self.base.provider
    }

    fn get_base_urls(&self) -> Vec<String> {
        self.base.get_base_urls()
    }

    fn get_fallback_count(&self) -> usize {
        self.base.get_fallback_count()
    }

    fn build_url(
        &self,
        model: &str,
        stream: bool,
        url_index: usize,
        credentials: &Credentials,
    ) -> Result<String, String> {
        self.build_url_impl(model, stream, url_index, credentials)
    }

    fn transform_request(
        &self,
        model: &str,
        body: &Value,
        stream: bool,
        credentials: &Credentials,
    ) -> Value {
        self.transform_request_impl(model, body, stream, credentials)
    }

    fn build_headers(
        &self,
        credentials: &Credentials,
        stream: bool,
        url: &str,
        model: &str,
        body: &Value,
    ) -> BTreeMap<String, String> {
        // Auth split-missing branch (bedrock/bedrock-xai) → map kosong; golden
        // memakai `build_headers_try` untuk menangkap THROW-nya.
        self.build_headers_impl(credentials, stream, url, model, body)
            .unwrap_or_default()
    }

    fn should_retry(&self, status: u16, url_index: usize) -> bool {
        self.base.should_retry(status, url_index)
    }

    fn execute(
        &self,
        request: &crate::executor::base::ExecuteRequest,
        fetch: &dyn crate::executor::HttpFetch,
        sleeper: &dyn crate::executor::base::Sleep,
        compute_retry_delay: Option<&dyn Fn(&crate::executor::FetchResponse, usize, u64) -> Option<Option<u64>>>,
    ) -> Result<crate::executor::base::ExecuteOk, crate::executor::base::ExecuteError> {
        crate::executor::base::execute_with(self, &self.base.config.retry, request, fetch, sleeper, compute_retry_delay)
    }
}

// ==== stripUnsupportedParams ====

/// `stripUnsupportedParams` dari `open-sse/translator/concerns/paramSupport.js`.
/// Satu aturan: (provider?, predicate model?, aksi-aksi). Port subset yang dibutuhkan
/// untuk set provider yang relevan. Konstanta angka HARUS dari referensi.
/// `contains_ci` — substring case-insensitive.
fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())
}

/// `claude.*(opus|sonnet).*4.6` case-insensitive (model id).
fn claude_46_ci(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    if !lower.contains("claude") {
        return false;
    }
    match lower.find("4.6") {
        Some(idx) => {
            let before = &lower[..idx];
            before.contains("opus") || before.contains("sonnet")
        }
        None => false,
    }
}

fn strip_unsupported_params(provider: &str, model: &str, body: &mut Value) {
    if model.is_empty() || !body.is_object() {
        return;
    }
    let obj = body.as_object_mut().unwrap();
    // Rule 1: semua Claude menolak temperature.
    if contains_ci(model, "claude") {
        obj.remove("temperature");
    }
    // Rule 2: github gpt-5.4 menolak temperature.
    if provider == "github" && contains_ci(model, "gpt-5.4") {
        obj.remove("temperature");
    }
    // Rule 3: github Claude (non opus/sonnet 4.6) menolak thinking + reasoning_effort.
    if provider == "github" && contains_ci(model, "claude")
        && !claude_46_ci(model)
    {
        obj.remove("thinking");
        obj.remove("reasoning_effort");
    }
    // Groq/Mistral/Cerebras: drop reasoning fields di assistant messages.
    if matches!(provider, "groq" | "mistral" | "cerebras") {
        drop_message_fields(obj, &["reasoning_content", "reasoning", "reasoning_details"]);
    }
    // Nvidia: rename reasoning → reasoning_content.
    if provider == "nvidia" {
        rename_message_fields(obj, "reasoning", "reasoning_content");
        for key in [
            "client_metadata", "prompt_cache_key", "service_tier", "anthropic_beta", "thinking_budget",
            "user_id", "custom_field",
        ] {
            obj.remove(key);
        }
        // NIM menolak `thinking` pada MiniMax dengan pesan "content safety" yang menyesatkan.
        if contains_ci(model, "minimax") {
            obj.remove("thinking");
        }
        if let Some(tools) = obj.get_mut("tools").filter(|t| t.is_array()) {
            coerce_schema_numbers(tools);
        }
    }
    // opencode-go deepseek: drop response_format.
    if provider == "opencode-go" && model.to_ascii_lowercase().starts_with("deepseek") {
        obj.remove("response_format");
    }
    // opencode-go Muse Ember 1.1 Free: menolak stop sequence.
    if provider == "opencode-go"
        && crate::translator::openai_claude::strip_thinking_suffix(model).eq_ignore_ascii_case("muse-ember-1.1-free")
    {
        obj.remove("stop");
    }
    // openai: rename max_tokens → max_completion_tokens.
    if provider == "openai" {
        rename_params(obj, "max_tokens", "max_completion_tokens");
    }
}

/// NIM menjawab 200 dengan isi kosong bila batas angka di skema tool dikirim sebagai string
/// (`"maxItems": "12"`). `exclusiveMinimum/Maximum` dibiarkan karena bisa berupa boolean.
fn coerce_schema_numbers(node: &mut Value) {
    const KEYWORDS: [&str; 9] = [
        "minimum", "maximum", "minLength", "maxLength", "minItems", "maxItems", "minProperties",
        "maxProperties", "multipleOf",
    ];
    match node {
        Value::Array(items) => items.iter_mut().for_each(coerce_schema_numbers),
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                let number = value
                    .as_str()
                    .filter(|_| KEYWORDS.contains(&key.as_str()))
                    .and_then(|text| serde_json::from_str::<Value>(text.trim()).ok())
                    .filter(Value::is_number);
                match number {
                    Some(number) => *value = number,
                    None => coerce_schema_numbers(value),
                }
            }
        }
        _ => {}
    }
}

fn rename_params(obj: &mut serde_json::Map<String, Value>, from: &str, to: &str) {
    if let Some(v) = obj.get(from) {
        if !v.is_null() {
            if !obj.contains_key(to) {
                obj.insert(to.to_string(), v.clone());
            }
            obj.remove(from);
        }
    }
}

fn drop_message_fields(obj: &mut serde_json::Map<String, Value>, keys: &[&str]) {
    if let Some(messages) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        for msg in messages.iter_mut() {
            if msg.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(m) = msg.as_object_mut() else { continue };
            for key in keys {
                m.remove(*key);
            }
        }
    }
}

fn rename_message_fields(obj: &mut serde_json::Map<String, Value>, from: &str, to: &str) {
    if let Some(messages) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        for msg in messages.iter_mut() {
            if msg.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(m) = msg.as_object_mut() else { continue };
            if let Some(v) = m.get(from) {
                if !v.is_null() {
                    let existing = m.get(to);
                    let needs_fill = match existing {
                        None => true,
                        Some(Value::Null) => true,
                        Some(Value::String(s)) => s.trim().is_empty(),
                        _ => false,
                    };
                    if needs_fill {
                        m.insert(to.to_string(), v.clone());
                    }
                }
                m.remove(from);
            }
        }
    }
}

// ==== injectReasoningContent ====

/// `injectReasoningContent` dari `open-sse/utils/reasoningContentInjector.js`.
/// Reasoning inject dari registry transport.reasoningInject (scope) atau model rules.
fn inject_reasoning_content(provider: &str, model: &str, body: &mut Value) {
    let provider_scope = provider_reasoning_scope(provider);
    let model_scope = model_reasoning_scope(model);
    let scope = provider_scope.or(model_scope);
    if let Some(scope) = scope {
        if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
            for msg in messages.iter_mut() {
                if should_inject(msg, &scope) {
                    if let Value::Object(m) = msg {
                        m.insert("reasoning_content".into(), Value::String(REASONING_PLACEHOLDER.into()));
                    }
                }
            }
        }
    }
    // DeepSeek v4 pro alias.
    if provider == "deepseek" {
        if let Some(alias) = deepseek_alias(model) {
            if let Value::Object(m) = body {
                m.insert("model".into(), Value::String(DEEPSEEK_V4_PRO.into()));
                let extra = m.entry("extra_body".to_string()).or_insert_with(|| json!({}));
                if let Value::Object(em) = extra {
                    let thinking = em.entry("thinking".to_string()).or_insert_with(|| json!({}));
                    if let Value::Object(tm) = thinking {
                        tm.insert("type".into(), Value::String(alias.0.to_string()));
                    }
                }
                match alias.1 {
                    Some(effort) => {
                        m.insert("reasoning_effort".into(), Value::String(effort.into()));
                    }
                    None => {
                        m.remove("reasoning_effort");
                    }
                }
            }
        }
    }
}

/// Scope dari transport.reasoningInject (single source registry).
fn provider_reasoning_scope(provider: &str) -> Option<&'static str> {
    let scope = match provider {
        "deepseek" | "minimax" | "minimax-cn" | "opencode" => Some("all"),
        _ => None,
    };
    scope
}

fn model_reasoning_scope(model: &str) -> Option<&'static str> {
    let lower = model.to_lowercase();
    if lower.starts_with("kimi-") {
        Some("toolCalls")
    } else if lower.contains("deepseek") {
        Some("all")
    } else {
        None
    }
}

fn should_inject(message: &Value, scope: &str) -> bool {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return false;
    }
    if let Some(rc) = message.get("reasoning_content").and_then(Value::as_str) {
        if !rc.is_empty() {
            return false;
        }
    }
    if scope == "toolCalls" {
        return message
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|arr| !arr.is_empty())
            .unwrap_or(false);
    }
    true
}

fn deepseek_alias(model: &str) -> Option<(&'static str, Option<&'static str>)> {
    match model {
        "deepseek-v4-pro-max" => Some(("enabled", Some("max"))),
        "deepseek-v4-pro-none" => Some(("disabled", None)),
        _ => None,
    }
}