//! Executor HTTP generik: teruskan request ke upstream dan salin stream balikannya.

use axum::http::{header::CONTENT_TYPE, HeaderMap, HeaderValue};
use futures_util::StreamExt;

use crate::contracts::{
    BridgeError, ByteStream, Executor, Format, ProviderRequest, ProviderResponse,
};

pub struct HttpExecutor {
    pub client: reqwest::Client,
}

/// UUID v4 sederhana (RFC 4122) tanpa dependensi eksternal; dipakai header
/// request-id CodeBuddy. Bukan CSPRNG — cukup untuk tanda request unik.
fn new_uuid_v4() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mixed = (nanos as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(COUNTER.fetch_add(1, Ordering::Relaxed));
    let second = (nanos >> 64) as u64 ^ mixed.rotate_left(17);
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&mixed.to_le_bytes());
    b[8..].copy_from_slice(&second.to_le_bytes());
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

impl HttpExecutor {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
        }
    }
}

#[async_trait::async_trait]
impl Executor for HttpExecutor {
    async fn execute(&self, req: ProviderRequest) -> Result<ProviderResponse, BridgeError> {
        let path = match req.target_format {
            Format::OpenAiResponses => "/responses",
            _ => "/chat/completions",
        };
        let url = format!("{}{path}", req.base_url.trim_end_matches('/'));
        // ponytail: access_token ikut memakai skema Bearer; kunci yang sama dipakai
        // untuk header spesifik format. Upgrade: bedakan skema OAuth bila perlu.
        let key = req.credentials.as_ref().and_then(|cred | {
            cred.api_key.clone().or_else(|| cred.access_token.clone())
        });

        let mut builder = self.client.post(&url).header(CONTENT_TYPE, "application/json");
        if let Some(key) = &key {
            let value = HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|e| BridgeError::Proxy(format!("authorization: {e}")))?;
            builder = builder.header("authorization", value);
        }
        // CodeBuddy/WorkBuddy gateway menolak request non-klien-resmi tanpa
        // header resmi (code 11128). Header statis dari registry.json transport
        // + conversation/request identifiers dari hook `codebuddyHeaders`.
        if req.provider.contains("codebuddy") || req.provider == "workbuddy" {
            let request_id = new_uuid_v4();
            let conversation_id = new_uuid_v4();
            for (k, v) in [
                ("Accept", "text/event-stream"),
                ("User-Agent", "IDE/2.108.1 CodeBuddy/2.108.1"),
                ("X-Product", "SaaS"),
                ("X-IDE-Type", "IDE"),
                ("X-IDE-Name", "IDE"),
                ("x-requested-with", "XMLHttpRequest"),
                ("x-codebuddy-request", "1"),
                ("X-Request-ID", &request_id),
                ("X-Conversation-ID", &conversation_id),
                ("X-Conversation-Request-ID", &request_id),
                ("X-Conversation-Message-ID", &request_id),
            ] {
                let value = HeaderValue::from_str(v)
                    .map_err(|e| BridgeError::Proxy(format!("header {k}: {e}")))?;
                builder = builder.header(k, value);
            }
        }
        match req.target_format {
            Format::Claude => {
                builder = builder.header("anthropic-version", "2023-06-01");
                if let Some(key) = &key {
                    let value = HeaderValue::from_str(key)
                        .map_err(|e| BridgeError::Proxy(format!("x-api-key: {e}")))?;
                    builder = builder.header("x-api-key", value);
                }
            }
            Format::Gemini => {
                if let Some(key) = &key {
                    let value = HeaderValue::from_str(key)
                        .map_err(|e| BridgeError::Proxy(format!("x-goog-api-key: {e}")))?;
                    builder = builder.header("x-goog-api-key", value);
                }
            }
            _ => {}
        }

        let body = serde_json::to_vec(&req.body)?;
        let request = builder
            .body(body)
            .build()
            .map_err(|e| BridgeError::Proxy(format!("request: {e}")))?;
        let upstream = self.client.execute(request).await?;

        let status = upstream.status();
        let mut headers = HeaderMap::new();
        if let Some(value) = upstream.headers().get(CONTENT_TYPE) {
            headers.insert(CONTENT_TYPE, value.clone());
        }
        let stream: ByteStream = Box::pin(
            upstream
                .bytes_stream()
                .map(|chunk| chunk.map_err(BridgeError::from)),
        );

        Ok(ProviderResponse {
            status,
            headers,
            stream,
        })
    }
}
