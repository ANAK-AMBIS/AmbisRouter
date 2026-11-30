//! Executor HTTP generik: teruskan request ke upstream dan salin stream balikannya.

use axum::http::{header::CONTENT_TYPE, HeaderMap, HeaderValue};
use futures_util::StreamExt;

use crate::contracts::{
    BridgeError, ByteStream, Executor, Format, ProviderRequest, ProviderResponse,
};

pub struct HttpExecutor {
    pub client: reqwest::Client,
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
