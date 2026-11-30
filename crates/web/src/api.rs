//! Owner: agent-web-api. Fetch /api/* dari WASM.

use base64::Engine;
use gloo_net::http::{Request, Response};
use serde_json::Value;
use std::sync::OnceLock;

static PASSWORD: OnceLock<String> = OnceLock::new();

/// Dipanggil form login dashboard. Header Basic dikirim tiap request /api/*.
pub fn set_password(password: &str) {
    let _ = PASSWORD.set(password.to_owned());
}

fn auth_header() -> Option<String> {
    PASSWORD.get().map(|password| {
        let token =
            base64::engine::general_purpose::STANDARD.encode(format!("admin:{password}"));
        format!("Basic {token}")
    })
}

fn auth_builder(req: gloo_net::http::RequestBuilder) -> gloo_net::http::RequestBuilder {
    match auth_header() {
        Some(value) => req.header("Authorization", &value),
        None => req,
    }
}

fn auth_request(req: Request) -> Request {
    if let Some(value) = auth_header() {
        req.headers().set("Authorization", &value);
    }
    req
}

async fn parse(resp: Response) -> Result<Value, String> {
    if resp.ok() {
        resp.json::<Value>().await.map_err(|e| e.to_string())
    } else {
        Err(resp.text().await.unwrap_or_else(|e| e.to_string()))
    }
}

pub async fn get_json(path: &str) -> Result<Value, String> {
    // ponytail: fetch default credentials = same-origin. `.credentials(...)`
    // butuh web-sys sbg direct dep, dilarang di Cargo.toml. Add when diizinkan.
    let resp = auth_builder(Request::get(&format!("/api{path}")))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    parse(resp).await
}

pub async fn send_json(method: &str, path: &str, body: &Value) -> Result<Value, String> {
    let url = format!("/api{path}");
    // `.json()` juga set Content-Type: application/json.
    let req = match method {
        "POST" => Request::post(&url).json(body),
        "PUT" => Request::put(&url).json(body),
        "PATCH" => Request::patch(&url).json(body),
        "DELETE" => Request::delete(&url).json(body),
        other => return Err(format!("unsupported method: {other}")),
    }
    .map_err(|e| e.to_string())?;
    let resp = auth_request(req).send().await.map_err(|e| e.to_string())?;
    parse(resp).await
}

/// Endpoint OpenAI-compatible (/v1/*), tanpa prefix /api.
pub async fn get_json_plain(path: &str) -> Result<Value, String> {
    let resp = Request::get(&format!("/{path}"))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    parse(resp).await
}

pub async fn post_json_plain(path: &str, body: &Value) -> Result<Value, String> {
    let req = Request::post(&format!("/{path}"))
        .json(body)
        .map_err(|e| e.to_string())?;
    let resp = req.send().await.map_err(|e| e.to_string())?;
    parse(resp).await
}
