//! Golden test `url_headers` (Fase 3): memvalidasi `DefaultExecutor`
//! (`executor/base.rs` + `executor/default.rs`) terhadap snapshot referensi
//! `9router/tests/translator/__snapshots__/golden-url-header.test.js.snap`.
//!
//! Fixture `tests/golden/url_headers_snapshot.json` di-parse dari snapshot vitest
//! (lihat `scripts/parse-url-header-snapshot.py`), sumber kebenaran untuk
//! buildUrl + buildHeaders semua provider non-specialized.

use std::collections::BTreeMap;

use ambis_engine::executor::{Credentials, DefaultExecutor, ExecutorSpec};
use ambis_engine::registry::Registry;
use serde_json::{json, Value};

/// Provider yang memakai executor khusus (BUKAN DefaultExecutor) → dilewati golden ini.
const SPECIALIZED: &[&str] = &[
    "antigravity", "azure", "gemini-cli", "github", "iflow", "qoder", "kiro",
    "codex", "cursor", "vertex", "vertex-partner", "opencode",
    "opencode-go", "grok-web", "perplexity-web", "ollama-local", "commandcode",
    "xiaomi-tokenplan", "mimo-free",
];

/// Header per-proses/per-request yang dinamis → nilai jadi `<VOLATILE>`.
const VOLATILE_HEADERS: &[&str] = &["x-msh-device-name", "x-mavis-session-id"];

const MODEL: &str = "test-model";

fn snapshot() -> Value {
    serde_json::from_str(include_str!("golden/url_headers_snapshot.json"))
        .expect("fixture url_headers_snapshot.json harus JSON valid")
}

fn is_specialized(pid: &str) -> bool {
    SPECIALIZED.contains(&pid)
}

/// Sanitize header: khur token + field waktu dinamis (padanan `sanitize()` referensi).
fn sanitize_header(v: &str) -> String {
    let mut s = replace_bearer_tok(v);
    s = s.replace("sk-test-APIKEY", "<CRED>").replace("tok-test-ACCESS", "<CRED>");
    s = replace_kimi_ts(&s);
    s
}

/// `.replace(/Bearer .+/, "Bearer <TOK>")` — ganti dari "Bearer " pertama sampai akhir baris.
fn replace_bearer_tok(v: &str) -> String {
    match v.find("Bearer ") {
        Some(idx) => format!("{}Bearer <TOK>", &v[..idx]),
        None => v.to_string(),
    }
}

/// `.replace(/kimi-\d{10,}/g, "kimi-<TS>")`.
fn replace_kimi_ts(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let bytes = v.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if v[i..].starts_with("kimi-") {
            // konsumsi "kimi-" lalu digit; >=10 digit → ganti.
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let digits = j - (i + 5);
            if digits >= 10 {
                out.push_str("kimi-<TS>");
                i = j;
                continue;
            }
        }
        // salin satu karakter UTF-8.
        let ch = v[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn sanitize_map(headers: &BTreeMap<String, String>) -> Value {
    let mut out = serde_json::Map::new();
    for (k, v) in headers {
        let lk = k.to_ascii_lowercase();
        if VOLATILE_HEADERS.contains(&lk.as_str()) {
            out.insert(k.clone(), Value::String("<VOLATILE>".into()));
        } else {
            out.insert(k.clone(), Value::String(sanitize_header(v)));
        }
    }
    Value::Object(out)
}

/// Padanan `safe(fn)` referensi: Ok(url) → String, Err(msg) → "THROW: msg".
fn url_result(result: Result<String, String>) -> Value {
    match result {
        Ok(url) => Value::String(url),
        Err(msg) => Value::String(format!("THROW: {msg}")),
    }
}

/// Spot-check deterministik: memastikan fixture & sanitize berfungsi nyata
/// (mencegah lulus kosong bila fixture tidak terbaca / sanitize salah).
#[test]
fn sanitize_and_fixture_spot_checks() {
    // Fixture terbaca.
    let snap = snapshot();
    assert_eq!(snap["gemini"]["buildUrl"]["stream"], "https://generativelanguage.googleapis.com/v1beta/models/test-model:streamGenerateContent?alt=sse");
    assert_eq!(snap["bedrock"]["buildHeaders"]["apiKey"], "THROW: Cannot read properties of undefined (reading 'header')");

    // Sanitize Bearer → TOK dan CRED/kimi.
    let mut m = BTreeMap::new();
    m.insert("Authorization".into(), "Bearer sk-test-APIKEY".into());
    m.insert("x-api-key".into(), "sk-test-APIKEY".into());
    m.insert("X-Msh-Device-Id".into(), "kimi-1234567890".into());
    m.insert("X-Msh-Device-Name".into(), "somehost".into());
    let s = sanitize_map(&m);
    assert_eq!(s["Authorization"], "Bearer <TOK>");
    assert_eq!(s["x-api-key"], "<CRED>");
    assert_eq!(s["X-Msh-Device-Id"], "kimi-<TS>");
    assert_eq!(s["X-Msh-Device-Name"], "<VOLATILE>");
}

fn header_result(result: Result<BTreeMap<String, String>, String>) -> Value {
    match result {
        Ok(map) => sanitize_map(&map),
        Err(msg) => Value::String(format!("THROW: {msg}")),
    }
}

#[test]
fn default_executor_matches_reference_snapshot() {
    let snap = snapshot();
    let providers = snap
        .as_object()
        .expect("fixture harus objek")
        .keys()
        .cloned()
        .collect::<Vec<_>>();

    assert!(!providers.is_empty(), "fixture kosong");
    assert_eq!(
        providers.len(),
        76,
        "fixture harus memuat 76 provider non-specialized"
    );

    let registry = Registry::global();
    let mut failures: Vec<String> = Vec::new();
    let mut covered = 0usize;

    for pid in providers {
        if is_specialized(&pid) {
            continue;
        }
        let provider = match registry.get_by_id(&pid) {
            Some(p) => p,
            None => {
                failures.push(format!("{pid}: tidak ada di registry"));
                continue;
            }
        };
        let ex = DefaultExecutor::new(provider);
        let expected = &snap[&pid];

        // ---- buildUrl ----
        if let Some(expected_url) = expected.get("buildUrl") {
            for (stream, key) in [(true, "stream"), (false, "nonStream")] {
                let actual = url_result(ex.build_url(MODEL, stream, 0, &Credentials::special()));
                let exp = expected_url.get(key).unwrap_or(&Value::Null);
                if &actual != exp {
                    failures.push(format!("{pid} buildUrl[{key}]\n  actual={actual}\n  expect={exp}"));
                }
            }
        }

        // ---- buildHeaders ----
        if let Some(expected_headers) = expected.get("buildHeaders") {
            let cases: [(Credentials, &str, bool); 3] = [
                (Credentials::api_key("sk-test-APIKEY"), "apiKey", true),
                (Credentials::oauth("tok-test-ACCESS"), "oauth", true),
                (Credentials::api_key("sk-test-APIKEY"), "nonStream", false),
            ];
            for (cred, key, stream) in cases {
                // Referensi memanggil buildHeaders(cred, stream) — url/model/body
                // tidak diberikan (undefined) → golden pakai "" untuk model.
                let actual = ex.build_headers_try(&cred, stream, "", "", &json!({}));
                let actual = header_result(actual);
                let exp = expected_headers.get(key).unwrap_or(&Value::Null);
                if &actual != exp {
                    failures.push(format!("{pid} buildHeaders[{key}]\n  actual={actual}\n  expect={exp}"));
                }
            }
        }

        covered += 1;
    }

    assert!(
        failures.is_empty(),
        "{} provider gagal cocok snapshot:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    assert_eq!(covered, 76, "jumlah provider yang di-cover harus 76");
}