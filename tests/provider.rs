use ambis_router::provider::HttpExecutor;
use ambis_router::{Credentials, Executor, Format, ProviderRequest};
use axum::{
    body::{Body, Bytes},
    extract::{Request, State},
    http::{header::CONTENT_TYPE, StatusCode},
    response::IntoResponse,
    routing::post,
    Router,
};
use futures_util::{stream, StreamExt};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Clone, Default)]
struct Observed {
    path: String,
    authorization: Option<String>,
    x_api_key: Option<String>,
    anthropic_version: Option<String>,
    x_goog_api_key: Option<String>,
    content_type: Option<String>,
    body: Bytes,
}

async fn capture(State(seen): State<Arc<Mutex<Observed>>>, req: Request) -> impl IntoResponse {
    let path = req.uri().path().to_owned();
    let authorization = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let x_api_key = req
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let anthropic_version = req
        .headers()
        .get("anthropic-version")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let x_goog_api_key = req
        .headers()
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_type = req
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    *seen.lock().unwrap() = Observed {
        path,
        authorization,
        x_api_key,
        anthropic_version,
        x_goog_api_key,
        content_type,
        body,
    };

    let frames = vec![
        Ok::<_, std::convert::Infallible>(Bytes::from_static(b"data: {\"ok\":true}\n\n")),
        Ok::<_, std::convert::Infallible>(Bytes::from_static(b"data: [DONE]\n\n")),
    ];
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream::iter(frames)),
    )
}

async fn spawn_upstream() -> (String, Arc<Mutex<Observed>>) {
    let seen = Arc::new(Mutex::new(Observed::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/chat/completions", post(capture))
        .route("/responses", post(capture))
        .with_state(seen.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), seen)
}

fn request(base_url: String, credentials: Credentials, target_format: Format) -> ProviderRequest {
    ProviderRequest {
        provider: "mock".into(),
        model: "mock-model".into(),
        body: json!({ "stream": true }),
        base_url,
        credentials: Some(credentials),
        target_format,
    }
}

#[tokio::test]
async fn chat_completions_sends_auth_and_streams_sse() {
    let (base, seen) = spawn_upstream().await;
    let res = HttpExecutor::new()
        .execute(request(
            format!("{base}///"),
            Credentials {
                api_key: Some("sk-key".into()),
                access_token: Some("ignored".into()),
                ..Default::default()
            },
            Format::OpenAI,
        ))
        .await
        .unwrap();

    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(
        res.headers.get(CONTENT_TYPE).unwrap().to_str().unwrap(),
        "text/event-stream"
    );
    let mut bytes = Vec::new();
    let mut stream = res.stream;
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("\"ok\":true"));
    assert!(text.contains("[DONE]"));

    let seen = seen.lock().unwrap();
    assert_eq!(seen.path, "/chat/completions");
    assert_eq!(seen.authorization.as_deref(), Some("Bearer sk-key"));
    assert_eq!(seen.content_type.as_deref(), Some("application/json"));
    assert_eq!(seen.body, Bytes::from_static(br#"{"stream":true}"#));
}

#[tokio::test]
async fn responses_path_falls_back_to_access_token_and_format_headers_are_set() {
    let (base, seen) = spawn_upstream().await;
    let executor = HttpExecutor::new();

    let _ = executor
        .execute(request(
            base.clone(),
            Credentials {
                api_key: None,
                access_token: Some("access-tok".into()),
                ..Default::default()
            },
            Format::OpenAiResponses,
        ))
        .await
        .unwrap();
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.path, "/responses");
        assert_eq!(seen.authorization.as_deref(), Some("Bearer access-tok"));
    }

    let _ = executor
        .execute(request(
            base.clone(),
            Credentials {
                api_key: Some("claude-key".into()),
                access_token: None,
                ..Default::default()
            },
            Format::Claude,
        ))
        .await
        .unwrap();
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.path, "/chat/completions");
        assert_eq!(seen.x_api_key.as_deref(), Some("claude-key"));
        assert_eq!(seen.anthropic_version.as_deref(), Some("2023-06-01"));
    }

    let _ = executor
        .execute(request(
            base,
            Credentials {
                api_key: Some("gemini-key".into()),
                access_token: None,
                ..Default::default()
            },
            Format::Gemini,
        ))
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.x_goog_api_key.as_deref(), Some("gemini-key"));
}
