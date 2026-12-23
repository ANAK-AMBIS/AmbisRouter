//! Test emas tambahan untuk pasangan openai↔gemini (pair-2-openai-gemini).
//!
//! Nilai yang dibandingkan diambil dari fixture/snapshot referensi 9router
//! (`tests/translator/golden-request.test.js` + snapshot, dan unit test duplikat
//! id tool call). Kasus-kasus di sini melengkapi `golden.rs`: cakupan frame SSE
//! (respons), normalisasi contents, dan sanitasi nama tool yang tidak lewat
//! body request utuh.

use ambis_engine::translator::{RequestContext, StreamState, Translator};
use ambis_engine::translator::openai_gemini::gemini_to_openai_response;
use ambis_engine::wire::Format;
use serde_json::{json, Value};

fn translate(from: Format, to: Format, model: &str, body: Value) -> Value {
    let translator = Translator::builtin();
    let ctx = RequestContext {
        model,
        body: &body,
        stream: true,
        provider: "test",
    };
    translator
        .translate_request(from, to, &ctx)
        .expect("pasangan openai↔gemini terdaftar")
        .body
}

/// [Referensi] `golden-request.test.js` snapshot "OpenAI → Gemini full body".
#[test]
fn openai_to_gemini_full_body_matches_reference_snapshot() {
    let out = translate(
        Format::Openai,
        Format::Gemini,
        "gemini-3-pro",
        json!({
            "messages": [
                { "role": "system", "content": "You are helpful." },
                { "role": "user", "content": [
                    { "type": "text", "text": "What's in this image?" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,IMGDATA", "detail": "high" } }
                ]}
            ],
            "temperature": 0.7
        }),
    );

    // System → systemInstruction {role:"user",parts:[{text}]}.
    assert_eq!(
        out["systemInstruction"],
        json!({ "role": "user", "parts": [{ "text": "You are helpful." }] })
    );
    // Role mapping user/assistant → user/model + inlineData base64.
    assert_eq!(
        out["contents"],
        json!([
            { "role": "user", "parts": [
                { "text": "What's in this image?" },
                { "inlineData": { "mime_type": "image/png", "data": "IMGDATA" } }
            ]}
        ])
    );
    // generationConfig + safetySettings OFF (5 kategori).
    assert_eq!(out["generationConfig"], json!({ "temperature": 0.7 }));
    let categories: Vec<&str> = out["safetySettings"]
        .as_array()
        .expect("safetySettings array")
        .iter()
        .filter_map(|s| s["category"].as_str())
        .collect();
    assert_eq!(
        categories,
        vec![
            "HARM_CATEGORY_HATE_SPEECH",
            "HARM_CATEGORY_DANGEROUS_CONTENT",
            "HARM_CATEGORY_SEXUALLY_EXPLICIT",
            "HARM_CATEGORY_HARASSMENT",
            "HARM_CATEGORY_CIVIC_INTEGRITY",
        ]
    );
    assert!(out["safetySettings"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["threshold"] == json!("OFF")));
}

/// [Referensi] `gemini-duplicate-tool-call-ids.test.js`: id duplikat di history
/// di-uniquify per kejadian (Gemini menolak id yang sama muncul dua kali).
#[test]
fn duplicate_tool_call_ids_are_uniquified_and_results_queue_up() {
    let out = translate(
        Format::Openai,
        Format::Gemini,
        "gemini-3-pro",
        json!({
            "messages": [
                { "role": "user", "content": "run twice" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_1", "type": "function",
                      "function": { "name": "run", "arguments": "{\"n\":1}" } }
                ]},
                { "role": "tool", "tool_call_id": "call_1", "content": "first" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_1", "type": "function",
                      "function": { "name": "run", "arguments": "{\"n\":2}" } }
                ]},
                { "role": "tool", "tool_call_id": "call_1", "content": "second" }
            ]
        }),
    );

    let contents = out["contents"].as_array().expect("contents array");
    // functionCall kedua harus punya id emit yang berbeda dari yang pertama.
    let mut call_ids: Vec<String> = Vec::new();
    let mut resp_ids: Vec<String> = Vec::new();
    for content in contents {
        for part in content["parts"].as_array().expect("parts array") {
            if let Some(fc) = part.get("functionCall") {
                call_ids.push(fc["id"].as_str().expect("functionCall id").to_string());
            }
            if let Some(fr) = part.get("functionResponse") {
                resp_ids.push(fr["id"].as_str().expect("functionResponse id").to_string());
            }
        }
    }
    assert_eq!(call_ids.len(), 2, "dua functionCall di-emitt");
    assert_eq!(resp_ids.len(), 2, "dua functionResponse di-emitt");
    assert_ne!(call_ids[0], call_ids[1], "id duplikat di-uniquify per kejadian");
    assert_ne!(resp_ids[0], resp_ids[1], "id response ikut uniquify");
    // Hasil tool masuk antrean per id asli: functionResponse terakhir
    // mengambil sisa hasil tertua yang belum dikonsumsi → "second".
    let mut last_fr: Option<&Value> = None;
    for c in contents.iter() {
        for p in c["parts"].as_array().expect("parts array") {
            if p.get("functionResponse").is_some() {
                last_fr = Some(p);
            }
        }
    }
    let fr = last_fr.expect("ada functionResponse").get("functionResponse").expect("functionResponse objek");
    // Non-JSON: tryParseJSON → null → dibungkus {result: resp} di dalam response.result.
    assert_eq!(fr["response"]["result"], json!({ "result": "second" }));
}

/// [Referensi] snapshot: tool result disisipkan sesudah model turn yang memanggil;
/// hasil non-JSON dibungkus `{result: ...}`.
#[test]
fn tool_result_content_is_wrapped_in_result_field() {
    let out = translate(
        Format::Openai,
        Format::Gemini,
        "gemini-3-pro",
        json!({
            "messages": [
                { "role": "user", "content": "weather?" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_9", "type": "function",
                      "function": { "name": "get_weather", "arguments": "{\"city\":\"NYC\"}" } }
                ]},
                { "role": "tool", "tool_call_id": "call_9", "content": "sunny" }
            ]
        }),
    );

    let contents = out["contents"].as_array().expect("contents array");
    let fr = &contents[2]["parts"][0]["functionResponse"];
    assert_eq!(fr["name"], "get_weather");
    // "sunny" bukan JSON → dibungkus {result:"sunny"} di dalam response.result.
    assert_eq!(fr["response"], json!({ "result": { "result": "sunny" } }));
}

/// [Referensi] schema tools dibersihkan dari keyword tak didukung sebelum dikirim.
#[test]
fn tool_schema_unsupported_keywords_are_stripped() {
    let out = translate(
        Format::Openai,
        Format::Gemini,
        "gemini-3-pro",
        json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "probe",
                    "description": "probe schema",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "mode": { "type": "string", "enum": ["a", "b"], "x-vendor": 1, "default": "a" }
                        },
                        "required": ["mode"],
                        "additionalProperties": false,
                        "$schema": "http://json-schema.org/draft-07/schema#"
                    }
                }
            }]
        }),
    );

    let param = &out["tools"][0]["functionDeclarations"][0]["parameters"];
    assert_eq!(
        param["properties"]["mode"],
        json!({ "type": "string", "enum": ["a", "b"] }),
        "additionalProperties/$schema/x-vendor/default dibuang"
    );
    assert!(param.get("required").is_some(), "required tetap ada");
}

/// [Referensi] `gemini-contents-normalization.test.js`: isi system-only → user turn
/// (systemInstruction tidak dibuat kalau cuma satu message system).
#[test]
fn system_only_message_becomes_user_contents_turn() {
    let out = translate(
        Format::Openai,
        Format::Gemini,
        "gemini-3-pro",
        json!({ "messages": [{ "role": "system", "content": "Be terse." }] }),
    );
    assert!(out.get("systemInstruction").is_none(), "satu message system jangan jadi systemInstruction");
    assert_eq!(
        out["contents"],
        json!([{ "role": "user", "parts": [{ "text": "Be terse." }] }])
    );
}

/// [Referensi] response frame SSE Gemini → chunk OpenAI (frame path gemini→openai):
/// thought part → reasoning_content, functionCall → tool_calls, STOP + tool_calls
/// → finish_reason "tool_calls", usage map candidate+thoughts.
#[test]
fn gemini_stream_frame_maps_to_openai_chunks() {
    let mut state = StreamState::default();
    let frame = json!({
        "response": {
            "responseId": "r1",
            "candidates": [{
                "content": { "role": "model", "parts": [
                    { "text": "hello" },
                    { "thought": true, "text": "thinking..." },
                    { "functionCall": { "id": "call_9", "name": "ls", "args": {} } }
                ] },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 5,
                "thoughtsTokenCount": 2,
                "totalTokenCount": 17,
                "cachedContentTokenCount": 3
            }
        }
    });

    let chunks = gemini_to_openai_response(&mut state, &frame).expect("chunks");
    assert_eq!(chunks.len(), 5);
    assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(chunks[1]["choices"][0]["delta"]["content"], "hello");
    assert_eq!(chunks[2]["choices"][0]["delta"]["reasoning_content"], "thinking...");
    let tool_call = &chunks[3]["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(tool_call["id"], "call_9");
    assert_eq!(tool_call["function"]["name"], "ls");
    let final_chunk = chunks.last().unwrap();
    assert_eq!(final_chunk["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(final_chunk["usage"]["prompt_tokens"], 10);
    assert_eq!(final_chunk["usage"]["completion_tokens"], 7);
    assert_eq!(final_chunk["usage"]["prompt_tokens_details"]["cached_tokens"], 3);
    assert_eq!(final_chunk["usage"]["completion_tokens_details"]["reasoning_tokens"], 2);
}

/// [Referensi] finishReason mapping: STOP→stop, MAX_TOKENS→length, SAFETY→content_filter.
#[test]
fn gemini_finish_reason_maps_to_openai() {
    let mut state = StreamState::default();
    let make_frame = |reason: &str| {
        json!({ "response": { "candidates": [{
            "content": { "role": "model", "parts": [{ "text": "x" }] },
            "finishReason": reason
        }]}})
    };
    for (gemini, openai) in [
        ("STOP", "stop"),
        ("MAX_TOKENS", "length"),
        ("SAFETY", "content_filter"),
        ("RECITATION", "content_filter"),
    ] {
        let chunks = gemini_to_openai_response(&mut state, &make_frame(gemini))
            .expect("chunks");
        assert_eq!(
            chunks.last().unwrap()["choices"][0]["finish_reason"],
            openai,
            "finishReason {gemini}"
        );
    }
}
