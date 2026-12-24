//! Dari "provider, model, dan akun" ke "URL, header, dan body": bagian `chatCore.js` dan
//! `executors/index.js` yang menentukan ke mana dan dalam bentuk apa request dikirim.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};

use super::format::{
    detect_client_tool, get_target_format, is_native_passthrough, model_formats, resolve_transport,
};
use super::run::{object, translator, ChatError, ChatRequest};
use crate::executor::{
    Credentials, DefaultExecutor, ExecutorBase, ExecutorSpec, HostCtx, TransportConfig,
};
use crate::executor_specialized::credentials::{Credentials as SpecialCredentials, ProviderSpecificData};
use crate::executor_specialized::{
    azure, bedrock, codex, commandcode, gemini_cli, github, iflow, kiro, ollama_local, vertex, ProviderConfig,
};
use crate::modality::strip_unreadable;
use crate::registry::{Provider, Registry};
use crate::stream::now_unix_ms;
use crate::translator::kiro::profile_arn;
use crate::translator::antigravity::to_numeric_session_id;
use crate::translator::commandcode::to_command_code_session_uuid;
use crate::translator::kiro_session::extract_client_session_id;
use crate::translator::openai_claude::{apply_thinking, normalize_claude_passthrough, strip_thinking_suffix};
use crate::translator::responses_tools::ResponsesTools;
use crate::translator::{RequestContext, TranslatedRequest};
use crate::wire::Format;

/// Provider yang jalur chat-nya butuh protokol khusus (biner, sesi browser, atau login lain) dan
/// belum ada di versi Rust.
const UNSUPPORTED: &[&str] = &[
    "antigravity", "bedrock-xai", "chatgpt-web", "cursor", "deepseek-web", "gemini-web", "grok-web",
    "mimo-free", "muse-web", "opencode", "perplexity-web", "qoder", "qoder-cn", "uc-web",
    "veoaifree-web", "zed",
];

const SPECIAL: &[&str] = &[
    "azure", "bedrock", "codex", "commandcode", "gemini-cli", "github", "iflow", "kiro", "ollama-local",
    "vertex", "vertex-partner",
];

/// Request yang siap dikirim.
pub(super) struct Prepared {
    pub provider: String,
    /// Format yang dipakai upstream.
    pub target: Format,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Alamat dan header lain untuk layanan yang sama, dicoba bila yang pertama menolak.
    pub others: Vec<(String, Vec<(String, String)>)>,
    pub body: Value,
    /// Jawaban berbingkai biner Kiro, untuk model ini.
    pub kiro_model: Option<String>,
    /// Upstream diminta menjawab sebagai stream.
    pub stream: bool,
    /// `stream_options.include_usage` ditambahkan router, bukan diminta klien.
    pub usage_injected: bool,
    pub retry: Option<Value>,
    pub stall: Duration,
    pub tool_name_map: HashMap<String, String>,
    pub responses_tools: ResponsesTools,
}

/// Endpoint terpilih, sebelum body dibuat.
struct Route<'a> {
    id: String,
    entry: Option<&'a Provider>,
    target: Format,
    /// Entri `transports[]` untuk provider dengan beberapa endpoint.
    transport: Option<&'a Value>,
    /// URL lengkap dari alamat pengguna.
    custom_url: Option<String>,
}

pub(super) fn prepare(req: &ChatRequest<'_>) -> Result<Prepared, ChatError> {
    let route = select_route(req)?;
    let model = upstream_model(route.entry, req.model);
    let wants_stream = req.body["stream"].as_bool() == Some(true);
    // Bedrock menjawab stream dalam bingkai biner AWS; versi JSON-nya dipecah kembali jadi stream.
    let stream = route.id != "bedrock"
        && (wants_stream
            || matches!(route.target, Format::OpenaiResponses | Format::Commandcode | Format::Kiro)
            || route.entry.is_some_and(Provider::force_stream));

    let mut input = req.body.clone();
    input["model"] = json!(model);
    strip_unreadable(&mut input, &route.id, strip_thinking_suffix(&model).as_ref());
    if route.target == Format::Kiro {
        // Percakapan yang sama harus tetap satu percakapan di Kiro; id-nya sering hanya di header.
        if let Some(id) = extract_client_session_id(Some(&json!(req.headers)), req.body, "kiro") {
            input["session_id"] = json!(id);
        }
    }
    let tool = detect_client_tool(req.headers, req.body);
    let native = route.target == req.client_format && is_native_passthrough(tool, &route.id);
    let translated = if native {
        // CLI dan provider satu ekosistem: isi request dikirim apa adanya, hanya model yang diganti.
        native_request(input, &model, &route.id)
    } else {
        let context = RequestContext { model: &model, body: &input, stream, provider: &route.id };
        translator()
            .translate_chat_request(req.client_format, route.target, &context)
            .filter(|_| translator().can_translate_frames(route.target, req.client_format))
            .ok_or_else(|| {
                ChatError::new(
                    400,
                    format!("Request {} tidak bisa diterjemahkan ke {}", req.client_format, route.target),
                )
            })?
    };

    let stall = Duration::from_millis(route.entry.and_then(|e| e.stall_timeout_ms).unwrap_or(0));
    let retry = route.entry.and_then(|e| e.transport.get("retry")).cloned();
    if route.target == Format::Kiro {
        return kiro_request(req, route, translated, retry, stall);
    }

    let mut body = translated.body;
    let mut usage_injected = false;
    match route.target {
        Format::Openai => {
            body["stream"] = json!(stream);
            if !stream {
                body.as_object_mut().map(|b| b.remove("stream_options"));
            } else if body.pointer("/stream_options/include_usage").is_none() {
                body["stream_options"] = json!({ "include_usage": true });
                usage_injected = true;
            }
        }
        Format::Claude | Format::OpenaiResponses | Format::Ollama => body["stream"] = json!(stream),
        _ => {}
    }

    let (url, headers, body) = if SPECIAL.contains(&route.id.as_str()) {
        special_request(req, &route, &model, body, stream)?
    } else {
        default_request(req, &route, &model, body, stream)?
    };
    Ok(Prepared {
        provider: route.id,
        target: route.target,
        url,
        headers: unique_headers(headers),
        others: Vec::new(),
        body,
        kiro_model: None,
        stream,
        usage_injected,
        retry,
        stall,
        tool_name_map: translated.tool_name_map,
        responses_tools: translated.responses_tools,
    })
}

fn kiro_request(
    req: &ChatRequest<'_>,
    route: Route<'_>,
    translated: TranslatedRequest,
    retry: Option<Value>,
    stall: Duration,
) -> Result<Prepared, ChatError> {
    let mut body = translated.body;
    let Some(fields) = body.as_object_mut() else {
        return Err(ChatError::new(400, "Isi percakapan tidak bisa diterjemahkan untuk Kiro"));
    };
    let data = &req.connection.data;
    let specific = specific_data(data);
    match profile_arn(&json!({ "providerSpecificData": specific })).filter(|arn| !arn.is_empty()) {
        Some(arn) => fields.insert("profileArn".into(), json!(arn)),
        None => fields.remove("profileArn"),
    };
    let urls = match route.custom_url {
        Some(url) => vec![url],
        None => kiro::urls(&specific),
    };
    let mut targets = urls.into_iter().map(|url| {
        let headers = kiro::headers(data, &specific, &url, uuid());
        (url, headers)
    });
    let (url, headers) = targets.next().expect("daftar alamat Kiro tidak kosong");
    let model = body["conversationState"]["currentMessage"]["userInputMessage"]["modelId"].as_str();
    Ok(Prepared {
        provider: route.id,
        // Bingkai Kiro sudah menjadi SSE OpenAI saat dibaca transport.
        target: Format::Openai,
        url,
        headers,
        others: targets.collect(),
        kiro_model: Some(model.unwrap_or(req.model).to_string()),
        body,
        stream: true,
        usage_injected: false,
        retry,
        stall,
        tool_name_map: translated.tool_name_map,
        responses_tools: translated.responses_tools,
    })
}

fn native_request(mut body: Value, model: &str, provider: &str) -> TranslatedRequest {
    let base = strip_thinking_suffix(model);
    if provider == "codex" {
        // `gpt-x(high)`: level di nama model menang atas level dari klien.
        let mut thinking = json!({});
        apply_thinking(Format::OpenaiResponses.as_str(), model, &mut thinking, provider, None);
        let effort = thinking.pointer("/reasoning/effort").or_else(|| thinking.get("reasoning_effort"));
        if let Some(effort) = effort.filter(|_| base != model) {
            let mut reasoning = object(&body["reasoning"]);
            reasoning.insert("effort".into(), effort.clone());
            body["reasoning"] = Value::Object(reasoning);
        }
    } else {
        normalize_claude_passthrough(&mut body, &base);
    }
    body["model"] = json!(base);
    TranslatedRequest { body, ..Default::default() }
}

fn select_route<'a>(req: &ChatRequest<'_>) -> Result<Route<'a>, ChatError> {
    let entry = Registry::global().get(req.provider);
    let id = entry.map_or(req.provider, |e| e.id.as_str()).to_string();
    let base = req
        .connection
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|base| !base.is_empty() && !entry.is_some_and(|e| is_builtin_url(e, base)));

    if base.is_none() {
        if UNSUPPORTED.contains(&id.as_str()) {
            return Err(ChatError::new(501, format!("Provider {id} belum didukung di versi Rust")));
        }
        let reachable = SPECIAL.contains(&id.as_str())
            || entry.is_some_and(|e| e.base_url().is_some_and(|u| !u.is_empty()) || !e.transports.is_empty());
        if !reachable {
            return Err(ChatError::new(400, format!("Koneksi {id} belum punya baseUrl")));
        }
        let keyless = id == "ollama-local" || entry.is_some_and(|e| e.no_auth);
        if !keyless && !has_credentials(&req.connection.data) {
            return Err(ChatError::new(401, format!("Koneksi {id} belum punya kredensial")));
        }
    }

    let mut transport = None;
    let target = if let Some(format) = req.connection.format {
        format
    } else if let Some(entry) = entry.filter(|_| !UNSUPPORTED.contains(&id.as_str())) {
        if let Some(format) = base.and_then(format_from_url) {
            format
        } else if base.is_some() {
            get_target_format(entry, &Credentials::none())
        } else if id == "github" {
            // Model Claude di Copilot punya endpoint Messages asli; pakai bila kliennya Claude.
            if req.client_format == Format::Claude && github::is_claude_model(req.model) {
                Format::Claude
            } else {
                Format::Openai
            }
        } else {
            let (model_target, supported) = model_formats(entry, req.model);
            transport = if supported.is_empty() || supported.contains(&req.client_format) {
                resolve_transport(entry, req.client_format)
            } else {
                model_target.or(supported.first().copied()).and_then(|f| resolve_transport(entry, f))
            };
            transport
                .and_then(|t| t["format"].as_str()?.parse().ok())
                .or(model_target)
                .unwrap_or_else(|| get_target_format(entry, &Credentials::none()))
        }
    } else {
        unknown_provider_format(&id, &req.connection.data, base.unwrap_or(""))
    };
    let custom_url = base.map(|base| endpoint_url(base, target));
    Ok(Route { id, entry, target, transport, custom_url })
}

fn unknown_provider_format(id: &str, data: &Value, base: &str) -> Format {
    let api_type = data
        .pointer("/providerSpecificData/apiType")
        .or_else(|| data.get("apiType"))
        .and_then(Value::as_str);
    if id.contains("anthropic") {
        Format::Claude
    } else if api_type == Some("responses") {
        Format::OpenaiResponses
    } else if api_type == Some("chat") {
        Format::Openai
    } else if let Some(format) = format_from_url(base) {
        format
    } else if id.contains("responses") {
        Format::OpenaiResponses
    } else if id.contains("gemini") {
        Format::Gemini
    } else {
        Format::Openai
    }
}

const ENDPOINTS: &[(&str, Format)] = &[
    ("/chat/completions", Format::Openai),
    ("/responses", Format::OpenaiResponses),
    ("/messages", Format::Claude),
    ("/api/chat", Format::Ollama),
    ("/models", Format::Gemini),
];

fn split_endpoint(url: &str) -> (&str, Option<Format>, &str) {
    let (path, query) = url.find('?').map_or((url, ""), |i| url.split_at(i));
    let path = path.trim_end_matches('/');
    ENDPOINTS
        .iter()
        .find_map(|(suffix, format)| Some((path.strip_suffix(suffix)?, Some(*format), query)))
        .unwrap_or((path, None, query))
}

fn format_from_url(url: &str) -> Option<Format> {
    split_endpoint(url).1
}

/// Alamat pengguna, dengan atau tanpa akhiran endpoint, → URL endpoint untuk format itu.
fn endpoint_url(base: &str, target: Format) -> String {
    let (bare, _, query) = split_endpoint(base);
    let suffix = ENDPOINTS.iter().find(|(_, format)| *format == target).map_or("", |(s, _)| s);
    format!("{bare}{suffix}{query}")
}

/// Dashboard menyalin alamat bawaan ke koneksi; itu bukan alamat khusus.
fn is_builtin_url(entry: &Provider, base: &str) -> bool {
    let bare = split_endpoint(base).0;
    entry
        .base_url()
        .into_iter()
        .chain(entry.transports.iter().filter_map(|t| t["baseUrl"].as_str()))
        .any(|url| split_endpoint(url).0 == bare)
}

/// `getModelUpstreamId`: sebagian model dijual dengan nama lain di upstream.
fn upstream_model(entry: Option<&Provider>, model: &str) -> String {
    let base = strip_thinking_suffix(model);
    entry
        .and_then(|e| e.models.iter().find(|m| m.id == base)?.upstream_model_id.clone())
        .map_or_else(|| model.to_string(), |id| if id.ends_with(')') { id } else { id + &model[base.len()..] })
}

fn text(data: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| data[*key].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn has_credentials(data: &Value) -> bool {
    let specific = &data["providerSpecificData"];
    text(data, &["apiKey", "api_key", "accessToken"]).is_some()
        || ["copilotToken", "accessKeyId", "awsAccessKeyId", "serviceAccountJson"]
            .iter()
            .any(|key| text(specific, &[key]).is_some())
}

/// `providerSpecificData`, dengan field sisa koneksi sebagai cadangan. Rahasia tidak ikut.
fn specific_data(data: &Value) -> Value {
    let mut out = object(data);
    for secret in ["apiKey", "api_key", "accessToken", "refreshToken", "idToken", "providerSpecificData"] {
        out.remove(secret);
    }
    out.extend(object(&data["providerSpecificData"]));
    Value::Object(out)
}

/// API key Kimi yang tidak berawalan `sk-kimi-` milik platform Moonshot, bukan Kimi Code, dan
/// hanya diterima di alamat platform.
fn kimi_platform_transport(route: &Route<'_>, data: &Value) -> Option<Value> {
    let key = text(data, &["apiKey", "api_key"])?;
    if route.id != "kimi" || key.starts_with("sk-kimi-") || text(data, &["accessToken"]).is_some() {
        return None;
    }
    let path = match route.target {
        Format::Openai => "/v1/chat/completions",
        Format::Claude => "/anthropic/v1/messages",
        Format::OpenaiResponses => "/v1/responses",
        _ => return None,
    };
    let mut transport = route.transport.or(route.entry.map(|e| &e.transport))?.clone();
    transport["baseUrl"] = json!(format!("https://api.moonshot.ai{path}"));
    transport["auth"]["hooks"] = json!([]);
    transport.as_object_mut()?.remove("urlSuffix");
    Some(transport)
}

fn default_request(
    req: &ChatRequest<'_>,
    route: &Route<'_>,
    model: &str,
    body: Value,
    stream: bool,
) -> Result<(String, Vec<(String, String)>, Value), ChatError> {
    let data = &req.connection.data;
    let mut specific = specific_data(data);
    let mut config = route.entry.map(TransportConfig::from_provider).unwrap_or_default();
    let mut id = route.id.clone();

    let kimi = route.custom_url.is_none().then(|| kimi_platform_transport(route, data)).flatten();
    if let Some(transport) = kimi.as_ref().or(route.transport) {
        config.headers = TransportConfig::from_value(transport).headers;
        if let Some(auth) = transport.get("auth") {
            config.auth = Some(auth.clone());
        }
        specific["runtimeTransport"] = transport.clone();
    }
    if let Some(url) = &route.custom_url {
        // Alamat milik pengguna: header identitas provider asli hanya ikut bila formatnya sama.
        let same = route.entry.is_some_and(|e| get_target_format(e, &Credentials::none()) == route.target);
        if route.target == Format::Claude || !same {
            config = TransportConfig::default();
        }
        if route.target == Format::Claude && !id.starts_with("anthropic-compatible-") {
            id = format!("anthropic-compatible-{id}");
        }
        specific["baseUrl"] = json!(url);
        if route.target == Format::Gemini {
            config.base_url = Some(url.clone());
        } else {
            specific["runtimeTransport"] = json!({ "baseUrl": url });
        }
        if route.target == Format::Gemini && config.auth.is_none() {
            config.auth = Some(json!({
                "apiKey": { "header": "x-goog-api-key", "scheme": "raw" },
                "oauth": { "header": "Authorization", "scheme": "bearer" },
            }));
        }
    }
    config.format = Some(route.target.as_str().to_string());
    // Flag beta milik klien Claude ikut diteruskan, supaya fitur yang ia minta tidak ditolak.
    if req.client_format == Format::Claude {
        if let Some(beta) = req.headers.get("anthropic-beta") {
            specific["rawHeaders"] = json!({ "anthropic-beta": beta });
        }
    }

    let credentials = Credentials {
        api_key: text(data, &["apiKey", "api_key"]),
        access_token: text(data, &["accessToken"]),
        provider_specific_data: specific,
    };
    let hooks = config.auth.as_ref().map(|a| a["hooks"].clone()).unwrap_or_default();
    let host = HostCtx {
        os_name: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        ..HostCtx::default()
    };
    let base = ExecutorBase::from_parts(id, config, false);
    let executor = DefaultExecutor::from_base(base, host);
    let fail = |message: String| ChatError::new(400, message);
    let url = executor.build_url(model, stream, 0, &credentials).map_err(fail)?;
    let body = executor.transform_request(model, &body, stream, &credentials);
    let mut headers: Vec<(String, String)> = executor
        .build_headers_try(&credentials, stream, &url, model, &body)
        .map_err(|_| ChatError::new(401, format!("Koneksi {} belum punya kredensial", route.id)))?
        .into_iter()
        .collect();
    per_request_headers(&hooks, route, &credentials, &mut headers);
    Ok((url, headers, body))
}

/// Header yang nilainya harus baru di setiap request.
fn per_request_headers(
    hooks: &Value,
    route: &Route<'_>,
    credentials: &Credentials,
    headers: &mut Vec<(String, String)>,
) {
    let has = |hook: &str| hooks.as_array().is_some_and(|h| h.iter().any(|v| v == hook));
    // WorkBuddy memakai gateway CodeBuddy, tetapi hanya ada di katalog dashboard.
    if has("codebuddyHeaders") || route.id == "workbuddy" {
        if route.id == "workbuddy" {
            for (key, value) in [
                ("User-Agent", "IDE/2.108.1 CodeBuddy/2.108.1"),
                ("X-Product", "SaaS"),
                ("X-IDE-Type", "IDE"),
                ("X-IDE-Name", "IDE"),
                ("x-requested-with", "XMLHttpRequest"),
                ("x-codebuddy-request", "1"),
            ] {
                headers.push((key.into(), value.into()));
            }
        }
        let request_id = uuid();
        headers.push(("X-Request-ID".into(), request_id.clone()));
        headers.push(("X-Conversation-ID".into(), uuid()));
        headers.push(("X-Conversation-Request-ID".into(), request_id.clone()));
        headers.push(("X-Conversation-Message-ID".into(), request_id));
    }
    if has("minimaxHeaders") {
        headers.push(("X-Mavis-Session-Id".into(), uuid()));
    }
    if has("kimiHeaders") && text(&credentials.provider_specific_data, &["deviceId"]).is_none() {
        headers.push(("X-Msh-Device-Id".into(), format!("kimi-{}", now_unix_ms())));
    }
}

fn special_request(
    req: &ChatRequest<'_>,
    route: &Route<'_>,
    model: &str,
    mut body: Value,
    stream: bool,
) -> Result<(String, Vec<(String, String)>, Value), ChatError> {
    let data = &req.connection.data;
    let specific = specific_data(data);
    let mut creds = SpecialCredentials {
        api_key: text(data, &["apiKey", "api_key"]),
        access_token: text(data, &["accessToken"]),
        copilot_token: text(&specific, &["copilotToken"]),
        refresh_token: text(data, &["refreshToken"]),
        project_id: text(&specific, &["projectId"]).or_else(|| text(data, &["projectId"])),
        provider_specific: ProviderSpecificData::from_json(&specific),
    };
    let mut config = ProviderConfig::for_provider(&route.id);
    if let Some(url) = &route.custom_url {
        let bare = split_endpoint(url).0.to_string();
        config.base_urls = vec![url.clone()];
        config.messages_url = Some(url.clone());
        creds.provider_specific.base_url = Some(bare.clone());
        creds.provider_specific.azure_endpoint.get_or_insert(bare);
    }
    if route.id.starts_with("vertex") && creds.access_token.is_none()
        && creds.api_key.as_deref().is_some_and(|key| key.trim_start().starts_with('{'))
    {
        return Err(ChatError::new(401, "Service account Vertex tidak bisa ditukar menjadi token"));
    }
    let fail = |message: String| ChatError::new(400, message);
    // Satu percakapan tetap satu id di provider; tanpa id dari klien, setiap request berdiri sendiri.
    let session = || extract_client_session_id(Some(&json!(req.headers)), req.body, "").unwrap_or_else(uuid);
    let (url, headers, body) = match route.id.as_str() {
        "azure" => (
            azure::build_url(&config, model, stream, 0, &creds),
            azure::build_headers(&config, stream, &creds, None),
            azure::transform_request(&config, model, body, stream, &creds),
        ),
        "bedrock" => {
            let body = bedrock::transform_request(&config, model, body, stream, &creds);
            let aws = bedrock::resolve_static_credentials(&creds).map_err(fail)?;
            let now = chrono::Utc::now();
            let signed = bedrock::sign_bedrock_request(
                model,
                stream,
                &body.to_string(),
                &creds,
                &aws,
                &now.format("%Y%m%dT%H%M%SZ").to_string(),
                &now.format("%Y%m%d").to_string(),
            )
            .map_err(fail)?;
            (Ok(signed.url), signed.headers, body)
        }
        "codex" => {
            let mut body = codex::transform_request(&config, model, body, stream, &creds);
            body["store"] = json!(false);
            if text(&body, &["instructions"]).is_none() {
                body["instructions"] = json!("You are a helpful coding agent.");
            }
            (
                codex::build_url(&config, model, stream, 0, &creds),
                codex::build_headers(&config, stream, &creds, Some(&uuid())),
                body,
            )
        }
        "commandcode" => {
            let thread = to_command_code_session_uuid(Some(&session()));
            body["threadId"] = json!(thread);
            body["config"]["date"] = json!(chrono::Local::now().format("%Y-%m-%d").to_string());
            body["config"]["environment"] = json!(node_platform());
            (
                commandcode::build_url(&config, model, stream, 0, &creds),
                commandcode::build_headers(&config, stream, &creds, Some("workspace"), Some(&thread)),
                commandcode::transform_request(&config, model, body, stream, &creds),
            )
        }
        "gemini-cli" => {
            let project = creds
                .project_id
                .clone()
                .ok_or_else(|| ChatError::new(401, "Proyek Google akun ini belum diketahui. Login ulang."))?;
            body = gemini_cli::transform_request(&config, model, body, stream, &creds);
            body["project"] = json!(project);
            body["requestId"] = json!(format!("agent-{}", uuid()));
            body["request"]["sessionId"] = json!(to_numeric_session_id(Some(&session())));
            (
                gemini_cli::build_url(&config, model, stream, 0, &creds),
                gemini_cli::build_headers(&config, stream, &creds, Some(model)),
                body,
            )
        }
        "github" => {
            let id = uuid();
            let mut headers = github::build_headers(&config, stream, &creds, Some(&id));
            headers.push(("x-request-id".into(), id));
            if route.target == Format::Claude {
                let url = github::messages_url(&config).unwrap_or_default().to_string();
                (Ok(url), headers, body)
            } else {
                body = github::transform_request(&config, model, body, stream, &creds);
                (github::build_url(&config, model, stream, 0, &creds), headers, body)
            }
        }
        "iflow" => (
            iflow::build_url(&config, model, stream, 0, &creds),
            iflow::build_headers(
                &config,
                stream,
                &creds,
                Some(&format!("session-{}", uuid())),
                now_unix_ms() as i64,
            ),
            iflow::transform_request(&config, model, body, stream, &creds),
        ),
        "ollama-local" => (
            ollama_local::build_url(&config, model, stream, 0, &creds),
            ollama_local::build_headers(&config, stream, &creds, None),
            body,
        ),
        _ => (
            vertex::build_url(&config, model, stream, 0, &creds),
            vertex::build_headers(&config, stream, &creds, None),
            vertex::transform_request(&config, model, body, stream, &creds),
        ),
    };
    Ok((url.map_err(fail)?, headers, body))
}

/// Nama header tidak membedakan huruf besar; yang terakhir menang.
fn unique_headers(headers: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::with_capacity(headers.len());
    for (key, value) in headers {
        match out.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&key)) {
            Some(slot) => slot.1 = value,
            None => out.push((key, value)),
        }
    }
    out
}

/// Nama platform seperti `process.platform` di Node.
fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

fn uuid() -> String {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("sumber acak sistem harus tersedia");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

#[cfg(test)]
mod tests {
    use super::super::run::ChatConnection;
    use super::*;
    use crate::transport::ProxyRoute;
    use std::collections::BTreeMap;

    fn prepared(provider: &str, model: &str, client: Format, data: Value, base: Option<&str>) -> Prepared {
        try_prepare(provider, model, client, data, base).unwrap_or_else(|e| panic!("{e:?}"))
    }

    fn try_prepare(
        provider: &str,
        model: &str,
        client: Format,
        data: Value,
        base: Option<&str>,
    ) -> Result<Prepared, ChatError> {
        let body = match client {
            Format::OpenaiResponses => json!({ "model": "x", "input": "halo", "stream": true }),
            _ => json!({
                "model": "x", "stream": true, "max_tokens": 64,
                "messages": [{ "role": "user", "content": "halo" }],
            }),
        };
        let connection = ChatConnection { data, base_url: base.map(str::to_string), format: None };
        prepare(&ChatRequest {
            body: &body,
            client_format: client,
            provider,
            model,
            connection: &connection,
            headers: &BTreeMap::new(),
            proxy: &ProxyRoute::Direct,
            retry: false,
        })
    }

    #[test]
    fn moonshot_platform_keys_go_to_the_platform() {
        let url = |key: &str, client| {
            let p = prepared("kimi", "kimi-k3", client, json!({ "apiKey": key }), None);
            let device = header(&p, "X-Msh-Device-Id").is_some();
            (p.url, device)
        };
        assert_eq!(url("sk-abc", Format::Openai), ("https://api.moonshot.ai/v1/chat/completions".into(), false));
        assert_eq!(url("sk-abc", Format::Claude), ("https://api.moonshot.ai/anthropic/v1/messages".into(), false));
        let (code, device) = url("sk-kimi-abc", Format::Openai);
        assert_eq!((code.as_str(), device), ("https://api.kimi.com/coding/v1/chat/completions", true));
    }

    #[test]
    fn nvidia_only_receives_fields_it_accepts() {
        let mut body = json!({
            "user_id": "u", "service_tier": "x", "thinking": {},
            "tools": [{ "function": { "parameters": { "maxItems": "12", "title": "3", "minimum": true } } }],
        });
        let executor = DefaultExecutor::new(Registry::global().get("nvidia").unwrap());
        body = executor.transform_request("minimaxai/minimax-m2.7", &body, true, &Credentials::none());
        assert_eq!(body, json!({
            "tools": [{ "function": { "parameters": { "maxItems": 12, "title": "3", "minimum": true } } }],
        }));
        let model = "nvidia/nemotron-3.5-lightning-30b-a3b";
        let forced = executor.transform_request(model, &json!({ "model": model }), true, &Credentials::none());
        assert_eq!(forced["chat_template_kwargs"]["force_nonempty_content"], true);
    }

    fn header<'a>(p: &'a Prepared, name: &str) -> Option<&'a str> {
        p.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    #[test]
    fn no_test_identity_reaches_a_provider() {
        let send = |provider: &str, data: Value| prepared(provider, "m", Format::Openai, data, None);

        let google = || json!({ "accessToken": "t", "providerSpecificData": { "projectId": "proyek-saya" } });
        let (a, b) = (send("gemini-cli", google()).body, send("gemini-cli", google()).body);
        assert_eq!(a["project"], "proyek-saya");
        assert_ne!(a["requestId"], b["requestId"]);
        assert_ne!(a["request"]["sessionId"], b["request"]["sessionId"]);
        let e = try_prepare("gemini-cli", "m", Format::Openai, json!({ "accessToken": "t" }), None).err().unwrap();
        assert_eq!(e.status, 401);

        let key = || json!({ "apiKey": "k" });
        let (a, b) = (send("commandcode", key()), send("commandcode", key()));
        assert_ne!(a.body["threadId"], b.body["threadId"]);
        assert_eq!(header(&a, "x-session-id"), a.body["threadId"].as_str());
        assert_eq!(a.body["config"]["workingDir"], "/workspace");
        assert_eq!(a.body["config"]["date"], chrono::Local::now().format("%Y-%m-%d").to_string());
    }

    #[test]
    fn known_providers_use_their_own_endpoint_and_auth() {
        let key = || json!({ "apiKey": "sk-1" });
        let p = prepared("anthropic", "claude-sonnet-4-5", Format::Openai, key(), None);
        assert_eq!((p.url.as_str(), p.target), ("https://api.anthropic.com/v1/messages", Format::Claude));
        assert_eq!(header(&p, "x-api-key"), Some("sk-1"));
        assert_eq!(header(&p, "anthropic-version"), Some("2023-06-01"));
        assert_eq!(p.body["model"], "claude-sonnet-4-5");

        let p = prepared("openai", "gpt-5", Format::Claude, key(), None);
        assert_eq!(p.url, "https://api.openai.com/v1/chat/completions");
        assert_eq!(header(&p, "authorization"), Some("Bearer sk-1"));
        assert_eq!(p.body["stream_options"]["include_usage"], true);

        let p = prepared("gemini", "gemini-2.5-pro", Format::Openai, key(), None);
        assert!(p.url.ends_with("/models/gemini-2.5-pro:streamGenerateContent?alt=sse"), "{}", p.url);
        assert_eq!(header(&p, "x-goog-api-key"), Some("sk-1"));
    }

    #[test]
    fn kiro_has_spare_hosts_and_never_borrows_another_accounts_profile() {
        let model = "claude-sonnet-4.5";
        let p = prepared("kiro", model, Format::Claude, json!({ "accessToken": "t" }), None);
        assert!(p.url.starts_with("https://q.us-east-1.amazonaws.com/"), "{}", p.url);
        assert_eq!((p.others.len(), p.target, p.kiro_model.is_some()), (2, Format::Openai, true));
        assert!(p.body["profileArn"].as_str().is_some_and(|arn| !arn.is_empty()));
        let key = json!({ "apiKey": "k", "providerSpecificData": { "authMethod": "api_key" } });
        assert!(prepared("kiro", model, Format::Openai, key, None).body.get("profileArn").is_none());
    }

    #[test]
    fn multi_endpoint_provider_keeps_the_client_format() {
        let key = || json!({ "apiKey": "sk-1" });
        let claude = prepared("deepseek", "deepseek-chat", Format::Claude, key(), None);
        assert_eq!(claude.url, "https://api.deepseek.com/anthropic/v1/messages");
        let openai = prepared("deepseek", "deepseek-chat", Format::Openai, key(), None);
        assert_eq!(openai.url, "https://api.deepseek.com/chat/completions");
        // Model yang hanya punya chat/completions tidak dikirim ke /messages.
        let glm = prepared("opencode-go", "glm-5.3", Format::Claude, key(), None);
        assert_eq!(glm.target, Format::Openai);
        assert!(glm.url.ends_with("/chat/completions"), "{}", glm.url);
        let spark = prepared("opencode-zen", "gpt-baru", Format::Openai, key(), None);
        assert!(spark.url.ends_with("/responses") && spark.body["input"].is_array(), "{}", spark.url);
    }

    #[test]
    fn connection_base_url_wins_with_or_without_endpoint_suffix() {
        let key = || json!({ "apiKey": "sk-1" });
        for base in ["http://127.0.0.1:9/v1", "http://127.0.0.1:9/v1/", "http://127.0.0.1:9/v1/chat/completions"] {
            let p = prepared("openai", "m", Format::Openai, key(), Some(base));
            assert_eq!(p.url, "http://127.0.0.1:9/v1/chat/completions");
        }
        let p = prepared("anthropic", "claude-x", Format::Claude, key(), Some("http://127.0.0.1:9/v1"));
        assert_eq!(p.url, "http://127.0.0.1:9/v1/messages");
        assert_eq!(header(&p, "x-api-key"), Some("sk-1"));
        assert_eq!(header(&p, "authorization"), Some("Bearer sk-1"));
        let p = prepared("anthropic-compatible-abc", "claude-x", Format::Openai, key(), Some("http://h/v1"));
        assert_eq!((p.url.as_str(), p.target), ("http://h/v1/messages", Format::Claude));
        let p = prepared("openai-compatible-responses-abc", "m", Format::Openai, key(), Some("http://h/v1"));
        assert_eq!((p.url.as_str(), p.target), ("http://h/v1/responses", Format::OpenaiResponses));
        let p = prepared("gemini", "g", Format::Openai, key(), Some("http://h/v1beta"));
        assert_eq!(p.url, "http://h/v1beta/models/g:streamGenerateContent?alt=sse");
        // Alamat bawaan yang disalin dashboard bukan alamat khusus.
        let p = prepared("glm", "glm-5", Format::Openai, key(), Some("https://api.z.ai/api/anthropic/v1/messages"));
        assert_eq!(p.url, "https://api.z.ai/api/coding/paas/v4/chat/completions");
        let p = prepared("ollama-local", "llama3", Format::Openai, json!({}), Some("http://127.0.0.1:9"));
        assert_eq!(p.url, "http://127.0.0.1:9/api/chat");
    }

    #[test]
    fn unsupported_and_unreachable_providers_say_so() {
        let error = |id| try_prepare(id, "m", Format::Openai, json!({}), None).err().unwrap();
        assert_eq!(error("cursor").status, 501);
        assert_eq!(error("openai-compatible-tanpa-alamat").status, 400);
        assert!(try_prepare("cursor", "m", Format::Openai, json!({}), Some("http://h/v1")).is_ok());
    }

    #[test]
    fn per_request_ids_are_unique_uuids() {
        let id = |p: &Prepared| header(p, "x-request-id").unwrap().to_string();
        let one = prepared("codebuddy-cn", "m", Format::Openai, json!({ "apiKey": "k" }), None);
        let two = prepared("codebuddy-cn", "m", Format::Openai, json!({ "apiKey": "k" }), None);
        assert_ne!(id(&one), id(&two));
        assert_eq!(id(&one).len(), 36);
        assert_eq!(header(&one, "x-conversation-request-id"), Some(id(&one).as_str()));
    }

    #[test]
    fn unique_headers_ignore_case() {
        let h = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(unique_headers(vec![h("Accept", "a"), h("accept", "b")]), vec![h("Accept", "b")]);
    }
}
