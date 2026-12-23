//! BaseExecutor — port `open-sse/executors/base.js`.
//!
//! Menyimpan provider + config transport, dan `execute()` loop retry/fallback
//! per-URL. Jaringan dipanggil lewat trait `HttpFetch` supaya golden test bisa
//! men-penetrasi tanpa network. `sleep_ms` di-abstraksi via trait `Sleep`
//! (golden test = no-op).

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::registry::Provider;

use super::{Credentials, FetchRequest, FetchResponse, HttpFetch};

/// `DEFAULT_RETRY_CONFIG` dari `open-sse/config/runtimeConfig.js`.
/// `{status: (attempts, delayMs)}`; konstanta angka HARUS dari referensi.
pub const DEFAULT_RETRY_CONFIG: &[(u16, usize, u64)] = &[
    (429, 0, 0),
    (502, 3, 3_000),
    (503, 3, 2_000),
    (504, 2, 3_000),
];
/// `RETRY_CONFIG.delayMs` (legacy) dari `open-sse/config/runtimeConfig.js`.
pub const RETRY_DELAY_MS: u64 = 2_000;

/// `FETCH_CONNECT_TIMEOUT_MS` default dari `open-sse/config/runtimeConfig.js`.
pub const FETCH_CONNECT_TIMEOUT_MS: u64 = 60_000;

/// Satu entri retry ternormalisasi `{attempts, delayMs}` — padanan `resolveRetryEntry`.
#[derive(Debug, Clone, Copy)]
pub struct RetryEntry {
    pub attempts: usize,
    pub delay_ms: u64,
}

/// `resolveRetryEntry` dari `open-sse/config/runtimeConfig.js`.
pub fn resolve_retry_entry(entry: &Value) -> RetryEntry {
    match entry {
        Value::Null => RetryEntry {
            attempts: 0,
            delay_ms: RETRY_DELAY_MS,
        },
        Value::Number(_) => RetryEntry {
            attempts: entry.as_u64().unwrap_or(0) as usize,
            delay_ms: RETRY_DELAY_MS,
        },
        Value::Object(map) => RetryEntry {
            attempts: map
                .get("attempts")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            delay_ms: map
                .get("delayMs")
                .and_then(Value::as_u64)
                .unwrap_or(RETRY_DELAY_MS),
        },
        _ => RetryEntry {
            attempts: 0,
            delay_ms: RETRY_DELAY_MS,
        },
    }
}

/// Config transport yang di-parse dari `Provider.transport` Value.
#[derive(Debug, Clone, Default)]
pub struct TransportConfig {
    pub base_urls: Vec<String>,
    pub base_url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub retry: Option<Value>,
    pub timeout_ms: Option<u64>,
    pub url_suffix: Option<String>,
    pub format: Option<String>,
    pub auth: Option<Value>,
    pub quirks: Option<Value>,
}

impl TransportConfig {
    /// Parse dari `transport` Value registry.
    pub fn from_value(transport: &Value) -> Self {
        let base_url = transport.get("baseUrl").and_then(Value::as_str).map(String::from);
        let mut base_urls = Vec::new();
        if let Some(list) = transport.get("baseUrls").and_then(Value::as_array) {
            base_urls.extend(list.iter().filter_map(Value::as_str).map(String::from));
        }
        let headers = transport
            .get("headers")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            base_url,
            base_urls,
            headers,
            retry: transport.get("retry").cloned(),
            timeout_ms: transport.get("timeoutMs").and_then(Value::as_u64),
            url_suffix: transport.get("urlSuffix").and_then(Value::as_str).map(String::from),
            format: transport.get("format").and_then(Value::as_str).map(String::from),
            auth: transport.get("auth").cloned(),
            quirks: transport.get("quirks").cloned(),
        }
    }

    pub fn from_provider(provider: &Provider) -> Self {
        Self::from_value(&provider.transport)
    }
}

/// Abstraksi tidur untuk retry (golden test = no-op).
pub trait Sleep {
    fn sleep_ms(&self, _ms: u64) {}
}

/// Permintaan `execute()` — padanan argumen `execute({...})` di referensi.
#[derive(Debug, Clone)]
pub struct ExecuteRequest<'a> {
    pub model: &'a str,
    pub body: Value,
    pub stream: bool,
    pub credentials: Credentials,
}

/// Error yang dilempar `execute()` ketika semua fallback gagal.
#[derive(Debug, Clone)]
pub enum ExecuteError {
    /// `All N URLs failed with status S`
    AllFailed {
        fallback_count: usize,
        last_status: u16,
    },
    /// Error jaringan terakhir setelah semua fallback habis.
    Network(String),
}

/// Hasil sukses `execute()`.
#[derive(Debug, Clone)]
pub struct ExecuteOk {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub response: FetchResponse,
}

/// Kontrak executor: membangun URL/header dan menjalankan retry/fallback.
pub trait ExecutorSpec {
    fn provider(&self) -> &str;

    fn get_base_urls(&self) -> Vec<String>;

    fn get_fallback_count(&self) -> usize;

    fn build_url(
        &self,
        model: &str,
        stream: bool,
        url_index: usize,
        credentials: &Credentials,
    ) -> Result<String, String>;

    fn transform_request(
        &self,
        model: &str,
        body: &Value,
        stream: bool,
        credentials: &Credentials,
    ) -> Value;

    fn build_headers(
        &self,
        credentials: &Credentials,
        stream: bool,
        url: &str,
        model: &str,
        body: &Value,
    ) -> BTreeMap<String, String>;

    fn should_retry(&self, status: u16, url_index: usize) -> bool;

    /// Jalankan loop retry/fallback per-URL (port `execute()` di base.js).
    fn execute(
        &self,
        request: &ExecuteRequest,
        fetch: &dyn HttpFetch,
        sleeper: &dyn Sleep,
        compute_retry_delay: Option<&dyn Fn(&FetchResponse, usize, u64) -> Option<Option<u64>>>,
    ) -> Result<ExecuteOk, ExecuteError>;
}

/// `resolveOpenAICompatibleApiType` dari `open-sse/services/provider.js`.
/// stored `apiType` menang; fallback ke substring id.
pub fn resolve_openai_compatible_api_type(provider: &str, credentials: &Credentials) -> &'static str {
    let stored = credentials
        .provider_specific_data
        .get("apiType")
        .and_then(Value::as_str);
    if stored == Some("chat") {
        return "chat";
    }
    if stored == Some("responses") {
        return "responses";
    }
    if provider.contains("responses") {
        "responses"
    } else {
        "chat"
    }
}

/// BaseExecutor — padanan class `BaseExecutor`.
#[derive(Debug, Clone)]
pub struct ExecutorBase {
    pub provider: String,
    pub config: TransportConfig,
    pub no_auth: bool,
}

impl ExecutorBase {
    pub fn new(provider: &Provider) -> Self {
        let config = TransportConfig::from_provider(provider);
        let no_auth = provider.no_auth;
        Self {
            provider: provider.id.clone(),
            config,
            no_auth,
        }
    }

    pub fn from_parts(provider: String, config: TransportConfig, no_auth: bool) -> Self {
        Self {
            provider,
            config,
            no_auth,
        }
    }

    pub fn get_base_urls(&self) -> Vec<String> {
        if !self.config.base_urls.is_empty() {
            self.config.base_urls.clone()
        } else if let Some(base) = &self.config.base_url {
            vec![base.clone()]
        } else {
            Vec::new()
        }
    }

    pub fn get_fallback_count(&self) -> usize {
        let n = self.get_base_urls().len();
        if n > 0 {
            n
        } else {
            1
        }
    }
}

impl ExecutorSpec for ExecutorBase {
    fn provider(&self) -> &str {
        &self.provider
    }

    fn get_base_urls(&self) -> Vec<String> {
        ExecutorBase::get_base_urls(self)
    }

    fn get_fallback_count(&self) -> usize {
        ExecutorBase::get_fallback_count(self)
    }

    fn build_url(
        &self,
        model: &str,
        stream: bool,
        url_index: usize,
        credentials: &Credentials,
    ) -> Result<String, String> {
        if self.provider.starts_with("openai-compatible-") {
            let base_url = credentials
                .provider_specific_data
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or(crate::executor::beta::OPENAI_COMPAT_BASE);
            let normalized = base_url.trim_end_matches('/');
            let path = if resolve_openai_compatible_api_type(&self.provider, credentials) == "responses" {
                "/responses"
            } else {
                "/chat/completions"
            };
            return Ok(format!("{normalized}{path}"));
        }
        if self.provider.starts_with("anthropic-compatible-") {
            let base_url = credentials
                .provider_specific_data
                .get("baseUrl")
                .and_then(Value::as_str)
                .unwrap_or(crate::executor::beta::ANTHROPIC_COMPAT_BASE);
            let normalized = base_url.trim_end_matches('/');
            return Ok(format!("{normalized}/messages"));
        }
        let base_urls = self.get_base_urls();
        let base = base_urls
            .get(url_index)
            .cloned()
            .or_else(|| base_urls.first().cloned())
            .or_else(|| self.config.base_url.clone())
            .unwrap_or_default();
        Ok(base)
    }

    fn transform_request(
        &self,
        _model: &str,
        body: &Value,
        _stream: bool,
        _credentials: &Credentials,
    ) -> Value {
        body.clone()
    }

    fn build_headers(
        &self,
        credentials: &Credentials,
        stream: bool,
        _url: &str,
        _model: &str,
        _body: &Value,
    ) -> BTreeMap<String, String> {
        let mut headers = BTreeMap::new();
        headers.insert("Content-Type".into(), "application/json".into());
        for (k, v) in &self.config.headers {
            headers.insert(k.clone(), v.clone());
        }
        if self.provider.starts_with("anthropic-compatible-") {
            if let Some(key) = &credentials.api_key {
                headers.insert("x-api-key".into(), key.clone());
            } else if let Some(token) = &credentials.access_token {
                headers.insert("Authorization".into(), format!("Bearer {token}"));
            }
            if !headers.contains_key("anthropic-version") {
                headers.insert("anthropic-version".into(), crate::executor::beta::ANTHROPIC_API_VERSION.into());
            }
        } else {
            if let Some(token) = &credentials.access_token {
                headers.insert("Authorization".into(), format!("Bearer {token}"));
            } else if let Some(key) = &credentials.api_key {
                headers.insert("Authorization".into(), format!("Bearer {key}"));
            }
        }
        if stream {
            headers.insert("Accept".into(), "text/event-stream".into());
        }
        headers
    }

    fn should_retry(&self, status: u16, url_index: usize) -> bool {
        status == 429 && url_index + 1 < self.get_fallback_count()
    }

    fn execute(
        &self,
        request: &ExecuteRequest,
        fetch: &dyn HttpFetch,
        sleeper: &dyn Sleep,
        compute_retry_delay: Option<&dyn Fn(&FetchResponse, usize, u64) -> Option<Option<u64>>>,
    ) -> Result<ExecuteOk, ExecuteError> {
        execute_with(self, &self.config.retry, request, fetch, sleeper, compute_retry_delay)
    }
}

/// Loop eksekusi generik: memakai `build_url`/`transform_request`/`build_headers`
/// milik `spec` (dispatch dinamis), sehingga override executor turunan ikut terpakai.
pub fn execute_with<E: ExecutorSpec + ?Sized>(
    spec: &E,
    retry_override: &Option<Value>,
    request: &ExecuteRequest,
    fetch: &dyn HttpFetch,
    sleeper: &dyn Sleep,
    compute_retry_delay: Option<&dyn Fn(&FetchResponse, usize, u64) -> Option<Option<u64>>>,
) -> Result<ExecuteOk, ExecuteError> {
        let fallback_count = spec.get_fallback_count();
        let mut last_error: Option<String> = None;
        let mut last_status: u16 = 0;
        let mut retry_attempts_by_url: HashMap<usize, usize> = HashMap::new();

        // Merge default retry config with provider-specific config.
        let mut retry_config: Vec<(u16, usize, u64)> = DEFAULT_RETRY_CONFIG.to_vec();
        if let Some(Value::Object(map)) = retry_override {
            for (key, entry) in map {
                if let Ok(status) = key.parse::<u16>() {
                    if let Some(slot) = retry_config.iter_mut().find(|(s, _, _)| *s == status) {
                        let resolved = resolve_retry_entry(entry);
                        *slot = (status, resolved.attempts, resolved.delay_ms);
                    }
                }
            }
        }

        let mut url_index = 0usize;
        while url_index < fallback_count {
            let url = match spec.build_url(request.model, request.stream, url_index, &request.credentials) {
                Ok(u) => u,
                Err(_) => {
                    last_error = Some(format!("{}/build_url failed", spec.provider()));
                    break;
                }
            };
            let transformed =
                spec.transform_request(request.model, &request.body, request.stream, &request.credentials);
            let headers =
                spec.build_headers(&request.credentials, request.stream, &url, request.model, &transformed);
            retry_attempts_by_url.entry(url_index).or_insert(0);

            let fetch_request = FetchRequest {
                url: url.clone(),
                method: "POST".into(),
                headers: headers.clone(),
                body: Some(serde_json::to_string(&transformed).unwrap_or_default()),
            };

            match fetch.fetch(&fetch_request) {
                Ok(response) => {
                    if try_retry(
                        url_index,
                        response.status,
                        &compute_retry_delay,
                        Some(&response),
                        &mut retry_attempts_by_url,
                        sleeper,
                        &retry_config,
                    ) {
                        continue;
                    }
                    if spec.should_retry(response.status, url_index) {
                        last_status = response.status;
                        url_index += 1;
                        continue;
                    }
                    return Ok(ExecuteOk {
                        url,
                        headers,
                        response,
                    });
                }
                Err(error) => {
                    last_error = Some(error.message.clone());
                    if try_retry(
                        url_index,
                        502,
                        &compute_retry_delay,
                        None,
                        &mut retry_attempts_by_url,
                        sleeper,
                        &retry_config,
                    ) {
                        continue;
                    }
                    if url_index + 1 < fallback_count {
                        url_index += 1;
                        continue;
                    }
                    return Err(ExecuteError::Network(error.message));
                }
            }
        }

        Err(ExecuteError::AllFailed {
            fallback_count,
            last_status,
        })
    }

/// Helper retry — padanan `tryRetry` di base.js.
#[allow(clippy::too_many_arguments)]
fn try_retry(
    url_index: usize,
    status: u16,
    compute_retry_delay: &Option<&dyn Fn(&FetchResponse, usize, u64) -> Option<Option<u64>>>,
    response: Option<&FetchResponse>,
    retry_attempts_by_url: &mut HashMap<usize, usize>,
    sleeper: &dyn Sleep,
    retry_config: &[(u16, usize, u64)],
) -> bool {
    let (attempts, delay_ms) = retry_config
        .iter()
        .find(|(s, _, _)| *s == status)
        .map(|(_, a, d)| (*a, *d))
        .unwrap_or((0, 0));
    if attempts == 0 || retry_attempts_by_url.get(&url_index).copied().unwrap_or(0) >= attempts {
        return false;
    }
    let mut wait_ms = delay_ms;
    if let Some(resp) = response {
        if let Some(hook) = compute_retry_delay {
            let attempt = retry_attempts_by_url.get(&url_index).copied().unwrap_or(0) + 1;
            if let Some(dynamic) = hook(resp, attempt, delay_ms) {
                match dynamic {
                    None => return false,
                    Some(d) => wait_ms = d,
                }
            }
        }
    }
    let counter = retry_attempts_by_url.entry(url_index).or_insert(0);
    *counter += 1;
    sleeper.sleep_ms(wait_ms);
    true
}