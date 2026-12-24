//! Unit test transport — semua murni, tanpa jaringan.

use super::*;
use serde_json::json;

// ─── NO_PROXY / parser proxy ────────────────────────────────────────────────

#[test]
fn no_proxy_suffix_matching_matches_reference() {
    // persis shouldBypassByNoProxy
    assert!(should_bypass_by_no_proxy("api.openai.com", "openai.com"));
    assert!(should_bypass_by_no_proxy("api.openai.com", "api.openai.com"));
    assert!(!should_bypass_by_no_proxy("notopenai.com", "openai.com"));
    assert!(should_bypass_by_no_proxy("notopenai.com", ".openai.com") == false);
    // ".domain" cocok suffix ATAU host persis tanpa titik
    assert!(should_bypass_by_no_proxy("openai.com", ".openai.com"));
    assert!(should_bypass_by_no_proxy("api.openai.com", ".openai.com"));
    assert!(should_bypass_by_no_proxy("localhost", "*"));
    assert!(should_bypass_by_no_proxy("LOCALHOST", "*.local, localhost"));
    assert!(!should_bypass_by_no_proxy("example.com", ""));
    assert!(!should_bypass_by_no_proxy("", "*"));
}

#[test]
fn normalize_proxy_url_allows_host_port() {
    assert_eq!(normalize_proxy_url("127.0.0.1:7890"), "http://127.0.0.1:7890");
    assert_eq!(normalize_proxy_url("http://p:8080"), "http://p:8080");
    assert_eq!(normalize_proxy_url("socks5://p:1080"), "socks5://p:1080");
    assert_eq!(normalize_proxy_url("  "), "");
}

#[test]
fn proxy_config_resolve_explicit_then_env() {
    // Eksplisit aktif → pakai url eksplisit (dinormalisasi)
    let cfg = ProxyConfig {
        enabled: true,
        url: "1.2.3.4:8080".into(),
        ..Default::default()
    };
    assert_eq!(cfg.resolve_for("https://api.openai.com/v1").as_deref(), Some("http://1.2.3.4:8080"));
    // NO_PROXY eksplisit menang
    let cfg = ProxyConfig {
        enabled: true,
        url: "1.2.3.4:8080".into(),
        no_proxy: vec!["openai.com".into()],
        ..Default::default()
    };
    assert_eq!(cfg.resolve_for("https://api.openai.com/v1"), None);
    assert_eq!(
        cfg.resolve_for("https://api.anthropic.com/v1").as_deref(),
        Some("http://1.2.3.4:8080")
    );
    // enabled=false → env (di test env tidak di-set → None)
    let cfg = ProxyConfig { enabled: false, url: "1.2.3.4:8080".into(), ..Default::default() };
    assert_eq!(cfg.resolve_for("https://api.openai.com/v1"), None);
}

#[test]
fn proxy_config_from_pool_shapes() {
    let pool = json!({
        "enabled": true,
        "url": "proxy.internal:3128",
        "noProxy": [".corp.local", "localhost"],
        "username": "u",
        "password": "p"
    });
    let cfg = ProxyConfig::from_pool(&pool);
    assert!(cfg.enabled);
    assert_eq!(cfg.url, "proxy.internal:3128");
    assert_eq!(cfg.no_proxy, vec![".corp.local".to_string(), "localhost".to_string()]);
    assert_eq!((cfg.username.as_str(), cfg.password.as_str()), ("u", "p"));

    // string mentah
    let cfg = ProxyConfig::from_pool(&json!("10.0.0.9:1080"));
    assert!(cfg.enabled);
    assert_eq!(cfg.url, "10.0.0.9:1080");

    // url tanpa enabled → enabled implisit true
    let cfg = ProxyConfig::from_pool(&json!({ "url": "10.0.0.9:1080" }));
    assert!(cfg.enabled);

    // bentuk aneh → default
    assert_eq!(ProxyConfig::from_pool(&json!(42)), ProxyConfig::default());
}

#[test]
fn url_protocol_keeps_the_colon() {
    assert_eq!(url_protocol("HTTPS://api.openai.com/v1").as_deref(), Some("https:"));
    assert_eq!(url_protocol("http://localhost").as_deref(), Some("http:"));
    assert_eq!(url_protocol("localhost"), None);
}

#[test]
fn proxy_userinfo_is_split_and_decoded() {
    assert_eq!(
        split_proxy_userinfo("http://budi:p%40ss%3A1@proxy.local:3128"),
        ("http://proxy.local:3128/".into(), "budi".into(), "p@ss:1".into())
    );
    assert_eq!(
        split_proxy_userinfo("http://proxy.local:3128"),
        ("http://proxy.local:3128".into(), String::new(), String::new())
    );
}

#[test]
fn proxy_route_follows_the_connection_pool() {
    let pools = [
        json!({ "id": "a", "proxyUrl": "10.0.0.1:8080", "isActive": true, "strictProxy": true, "type": "http" }),
        json!({ "id": "mati", "proxyUrl": "10.0.0.2:8080", "isActive": false, "strictProxy": true }),
        json!({ "id": "santai", "proxyUrl": "10.0.0.2:8080", "isActive": false }),
        json!({ "id": "relay", "proxyUrl": "https://relay.example", "isActive": true, "type": "deno" }),
    ];
    let route = |psd| ProxyRoute::for_connection(&psd, &pools);
    assert!(matches!(
        route(json!({ "proxyPoolId": "a" })),
        ProxyRoute::Proxy { config, strict: true } if config.url == "10.0.0.1:8080"
    ));
    // Pool wajib yang mati tidak boleh diam-diam keluar lewat IP asli.
    assert!(matches!(route(json!({ "proxyPoolId": "mati" })), ProxyRoute::Refused(_)));
    assert_eq!(route(json!({ "proxyPoolId": "santai" })), ProxyRoute::Direct);
    assert_eq!(route(json!({ "proxyPoolId": "__none__" })), ProxyRoute::Direct);
    assert_eq!(
        route(json!({ "proxyPoolId": "relay" })),
        ProxyRoute::Relay { url: "https://relay.example".into() }
    );
    assert!(matches!(
        route(json!({ "connectionProxyEnabled": true, "connectionProxyUrl": "p:1", "connectionNoProxy": "x.id" })),
        ProxyRoute::Proxy { config, strict: false } if config.no_proxy == ["x.id"]
    ));
    assert_eq!(route(json!({})), ProxyRoute::Direct);
}

// ─── parse_sse_frames ───────────────────────────────────────────────────────

#[test]
fn parse_sse_frames_multi_frame_done_and_comments() {
    let raw = b"\
: ping komentar\n\
\n\
data: {\"a\":1}\n\
\n\
event: response.completed\n\
id: 42\n\
data: {\"b\":2}\n\
\n\
data: [DONE]\n\
\n\
data: bukan-json\n\
\n";
    let frames = parse_sse_frames(raw);
    assert_eq!(frames, vec![json!({"a":1}), json!({"b":2})]);
}

#[test]
fn parse_sse_frames_handles_crlf_and_multi_line_data() {
    let raw = b"data: {\"x\":\r\ndata: 1}\r\n\r\ndata: [DONE]\r\n\r\n";
    let frames = parse_sse_frames(raw);
    assert_eq!(frames, vec![json!({"x": 1})]);
}

#[test]
fn parse_sse_frames_ignores_event_without_data() {
    let raw = b"event: ping\n\n:keepalive\n\ndata: {\"ok\":true}\n\n";
    assert_eq!(parse_sse_frames(raw), vec![json!({"ok": true})]);
}

// ─── decode UTF-8 inkremental ───────────────────────────────────────────────

#[test]
fn incremental_utf8_splits_multibyte_across_chunks() {
    // "héllo→🎉" — é=2B, →=3B (E2 86 92), 🎉=4B (F0 9F 8E 89)
    let full = "héllo→🎉".as_bytes();
    let mut dec = IncrementalUtf8::new();
    let mut out = String::new();

    // feed byte-per-byte di tengah karakter multibyte
    for (i, b) in full.iter().enumerate() {
        if let Some(text) = dec.feed(std::slice::from_ref(b)) {
            out.push_str(&text);
        }
        // tidak boleh ada karakter rusak di tengah
        assert!(!out.contains('\u{FFFD}'), "replacement char pada chunk {i}");
    }
    assert_eq!(dec.finish(), None);
    assert_eq!(out, "héllo→🎉");
}

#[test]
fn incremental_utf8_chunk_boundaries_every_position() {
    let full = "αβγδε日本語🎉".as_bytes();
    for split in 0..full.len() {
        let mut dec = IncrementalUtf8::new();
        let (a, b) = full.split_at(split);
        let mut out = String::new();
        if let Some(t) = dec.feed(a) {
            out.push_str(&t);
        }
        if let Some(t) = dec.feed(b) {
            out.push_str(&t);
        }
        if let Some(t) = dec.finish() {
            out.push_str(&t);
        }
        assert_eq!(out, "αβγδε日本語🎉", "split di byte {split}");
    }
}

#[test]
fn incremental_utf8_flushes_partial_tail_as_replacement() {
    // 4-byte emoji terpotong di tengah, lalu stream tamat → replacement char
    let mut dec = IncrementalUtf8::new();
    assert_eq!(dec.feed(&[0xF0, 0x9F]), None); // belum lengkap → ditahan
    let tail = dec.finish().unwrap();
    assert_eq!(tail, "\u{FFFD}");
}

// ─── SSE helpers ────────────────────────────────────────────────────────────

#[test]
fn sse_done_and_sse_chunk_shape() {
    assert_eq!(SSE_DONE, "data: [DONE]\n\n");
    assert_eq!(sse_chunk(&json!({"x":1})), "data: {\"x\":1}\n\n");
}

#[test]
fn chat_chunk_sse_key_order_is_golden_contract() {
    let frame = chat_chunk_sse("chatcmpl-1", 1_700_000_000, "gpt-test", &json!({"role":"assistant"}), None);
    // Key order: id, object, created, model, choices (JSON.stringify referensi)
    assert_eq!(
        frame,
        "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n"
    );
    let frame = chat_chunk_sse("id", 0, "m", &json!({"content":"h"}), Some("stop"));
    assert!(frame.contains("\"finish_reason\":\"stop\""));
}

// ─── konstanta kontrak ──────────────────────────────────────────────────────

#[test]
fn contract_constants_match_reference() {
    assert_eq!(PROXY_CLIENTS_MAX_SIZE, 20); // MEMORY_CONFIG.proxyDispatchersMaxSize
    assert_eq!(DNS_CACHE_TTL_MS, 5 * 60 * 1000); // MEMORY_CONFIG.dnsCacheTtlMs
    assert_eq!(FETCH_CONNECT_TIMEOUT_MS_DEFAULT, 60 * 1000); // runtimeConfig.js
}

// ─── stream backpressure (in-process, tanpa jaringan) ───────────────────────

#[tokio::test]
async fn upstream_stream_decodes_and_bounds_channel() {
    use futures_util::stream;
    // 40 chunk @ 1 byte dari karakter 4-byte → decoder harus menahan byte parsial
    let emoji = "🎉".as_bytes().to_vec();
    let chunks: Vec<reqwest::Result<Bytes>> = emoji
        .iter()
        .cycle()
        .take(40)
        .map(|b| Ok::<_, reqwest::Error>(Bytes::from(vec![*b])))
        .collect();
    let s = UpstreamStream::new(200, vec![], Decoder::Text(IncrementalUtf8::new()), stream::iter(chunks));
    assert_eq!(s.status, 200);
    let text: String = futures_util::StreamExt::filter_map(s, |r| async move { r.ok() })
        .fold(String::new(), |mut acc, t| async move {
            acc.push_str(&t);
            acc
        })
        .await;
    assert_eq!(text.matches("🎉").count(), 10); // 40 byte / 4 byte per emoji
}
