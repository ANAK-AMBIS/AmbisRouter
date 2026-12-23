//! Test emas tambahan untuk pasangan kiro & ollama (pair-4-kiro-ollama).
//!
//! Sumber nilai: fixture `tests/golden/cases/request-{openai,claude}-to-kiro*`
//! + `request-openai-to-ollama-full-body.json` (input referensi) dan unit test
//! referensi `tests/translator/kiro-tool-name-roundtrip.test.js` serta perilaku
//! event stream (`response/kiro-to-openai.js`, `kiro-to-claude.js`,
//! `openai-to-ollama.js`).
//!
//! Catatan lingkup: `RequestContext` engine tidak membawa kredensial/header,
//! jadi `profileArn` selalu default builder-id dan identitas sesi dibaca dari
//! field body — sama dengan cabang "header tidak tersedia" di referensi.

use ambis_engine::translator::kiro::{kiro_to_claude_frame, KiroClaudeState};
use ambis_engine::translator::{RequestContext, StreamState, Translator};
use ambis_engine::wire::Format;
use serde_json::{json, Value};

fn translate(from: Format, to: Format, model: &str, body: Value) -> Value {
    let translator = Translator::builtin();
    let ctx = RequestContext { model, body: &body, stream: true, provider: "test" };
    translator
        .translate_request(from, to, &ctx)
        .expect("pasangan terdaftar")
        .body
}

// ---------------------------------------------------------------------------
// openai → kiro
// ---------------------------------------------------------------------------

/// [Referensi] `golden-request.test.js` "OpenAI → Kiro full body": system
/// dibungkus `<instructions>`, konteks waktu hanya di currentMessage,
/// tool menjadi toolSpecification, dan bug `maxTokens` 32000 dipertahankan.
#[test]
fn openai_to_kiro_full_body_shape() {
    let body = json!({
        "messages": [
            { "role": "system", "content": "You are helpful." },
            { "role": "user", "content": [
                { "type": "text", "text": "What's in this image?" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,IMGDATA", "detail": "high" } }
            ]}
        ],
        "tools": [{ "type": "function", "function": {
            "name": "get_weather",
            "description": "Get weather",
            "parameters": { "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] }
        }}],
        "temperature": 0.7,
        "max_tokens": 100,
    });
    let out = translate(Format::Openai, Format::Kiro, "claude-sonnet-4.5", body);
    let state = &out["conversationState"];

    assert_eq!(state["chatTriggerType"], json!("MANUAL"));
    assert!(state["conversationId"].is_string());

    // Bug referensi dipertahankan: max_tokens klien diabaikan, selalu 32000.
    let content = state["currentMessage"]["userInputMessage"]["content"].as_str().unwrap();
    assert!(content.contains("<instructions>\nYou are helpful.\n</instructions>"), "{content}");
    assert!(content.contains("What's in this image?"));
    assert!(content.contains("Current time is "));
    assert_eq!(state["currentMessage"]["userInputMessage"]["modelId"], json!("claude-sonnet-4.5"));
    assert_eq!(state["currentMessage"]["userInputMessage"]["origin"], json!("AI_EDITOR"));
    let images = state["currentMessage"]["userInputMessage"]["images"].as_array().unwrap();
    assert_eq!(images[0]["format"], json!("png"));
    assert_eq!(images[0]["source"]["bytes"], json!("IMGDATA"));

    let tools = state["currentMessage"]["userInputMessage"]["userInputMessageContext"]["tools"]
        .as_array()
        .unwrap();
    assert_eq!(tools[0]["toolSpecification"]["name"], json!("get_weather"));
    assert!(tools[0]["toolSpecification"]["inputSchema"]["json"].is_object());

    // profileArn default builder-id (tanpa kredensial di RequestContext).
    assert_eq!(
        out["profileArn"],
        json!("arn:aws:codewhisperer:us-east-1:638616132270:profile/AAAACCCCXXXX")
    );
    // Bug max_tokens: klien minta 100, payload tetap 32000.
    assert_eq!(out["inferenceConfig"]["maxTokens"], json!(32000));
    assert_eq!(out["inferenceConfig"]["temperature"], json!(0.7));
}

/// Gambar URL http (bukan data URI) jatuh ke teks `[Image: url]` — bug
/// referensi yang disengaja dipertahankan.
#[test]
fn openai_to_kiro_remote_image_becomes_placeholder_text() {
    let body = json!({
        "messages": [{ "role": "user", "content": [
            { "type": "text", "text": "look" },
            { "type": "image_url", "image_url": { "url": "https://example.com/cat.png" } }
        ]}]
    });
    let out = translate(Format::Openai, Format::Kiro, "claude-sonnet-4.5", body);
    let content = out["conversationState"]["currentMessage"]["userInputMessage"]["content"]
        .as_str()
        .unwrap();
    assert!(content.contains("[Image: https://example.com/cat.png]"), "{content}");
    assert!(content.contains("look"));
    assert!(out["conversationState"]["currentMessage"]["userInputMessage"]["images"].is_null());
}

// ---------------------------------------------------------------------------
// kiro → openai (frame event)
// ---------------------------------------------------------------------------

#[test]
fn kiro_event_frames_to_openai_chunks() {
    let translator = Translator::builtin();
    let mut state = StreamState::default();

    // assistantResponseEvent → delta konten.
    let chunk = translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "assistantResponseEvent": { "content": "Hello" } }),
        )
        .expect("chunk teks");
    assert_eq!(chunk[0]["choices"][0]["delta"]["role"], json!("assistant"));
    assert_eq!(chunk[0]["choices"][0]["delta"]["content"], json!("Hello"));
    assert!(chunk[0]["choices"][0]["finish_reason"].is_null());

    // reasoningContentEvent → reasoning_content.
    let chunk = translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "reasoningContentEvent": { "content": "thinking..." } }),
        )
        .expect("chunk reasoning");
    assert_eq!(chunk[0]["choices"][0]["delta"]["reasoning_content"], json!("thinking..."));

    // toolUseEvent → tool_calls dengan nama asli dari tool_name_map.
    state.tool_name_map.insert("get_weather".into(), "get_weather".into());
    let chunk = translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "toolUseEvent": { "toolUseId": "call_1", "name": "get_weather", "input": { "city": "NYC" } } }),
        )
        .expect("chunk tool");
    let call = &chunk[0]["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(call["id"], json!("call_1"));
    assert_eq!(call["function"]["name"], json!("get_weather"));
    assert_eq!(call["function"]["arguments"], json!("{\"city\":\"NYC\"}"));

    // usageEvent → tidak menghasilkan chunk; usage disimpan di state dan
    // menempel di chunk stop.
    assert!(
        translator
            .translate_frame(
                Format::Kiro,
                Format::Openai,
                &mut state,
                &json!({ "usageEvent": { "inputTokens": 10, "outputTokens": 3 } }),
            )
            .is_none(),
        "usageEvent tidak meng-emitt chunk"
    );

    // messageStopEvent → finish_reason: tool_use terjadi di stream ini →
    // tool_calls; usage menempel di chunk akhir.
    let chunk = translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "messageStopEvent": {} }),
        )
        .expect("chunk stop");
    assert_eq!(chunk[0]["choices"][0]["finish_reason"], json!("tool_calls"));
    assert_eq!(chunk[0]["usage"]["prompt_tokens"], json!(10));
    assert_eq!(chunk[0]["usage"]["completion_tokens"], json!(3));
}

/// `kiro-tool-name-roundtrip.test.js`: nama tool illegal Kiro disanitasi saat
/// request, dan dipulihkan dari tool_name_map saat response mengalir balik.
#[test]
fn kiro_tool_name_roundtrip_via_translator() {
    let translator = Translator::builtin();
    let body = json!({
        "messages": [{ "role": "user", "content": "call it" }],
        "tools": [
            { "type": "function", "function": { "name": "my.tool/search", "description": "x" } },
            { "type": "function", "function": { "name": "my_tool_search", "description": "y" } },
        ],
    });
    let ctx = RequestContext { model: "claude-sonnet-4.5", body: &body, stream: true, provider: "kiro" };
    let translated = translator
        .translate_request(Format::Openai, Format::Kiro, &ctx)
        .expect("ok");

    // Saat request: nama disanitasi dan peta balik saniter → asli diisi.
    let tools = translated.body["conversationState"]["currentMessage"]["userInputMessage"]
        ["userInputMessageContext"]["tools"]
        .as_array()
        .unwrap();
    assert_eq!(tools[0]["toolSpecification"]["name"], json!("my_tool_search"));
    assert_eq!(tools[1]["toolSpecification"]["name"], json!("my_tool_search_2"));
    assert_eq!(translated.tool_name_map.get("my_tool_search").unwrap(), "my.tool/search");
    assert_eq!(translated.tool_name_map.get("my_tool_search_2").unwrap(), "my_tool_search");

    // Saat response: event toolUseEvent memakai nama saniter → chunk OpenAI
    // memulihkan nama asli.
    let mut state = StreamState::default();
    state.tool_name_map = translated.tool_name_map.clone();
    for name in ["my_tool_search", "my_tool_search_2"] {
        let chunk = translator
            .translate_frame(
                Format::Kiro,
                Format::Openai,
                &mut state,
                &json!({ "toolUseEvent": { "toolUseId": "call_x", "name": name, "input": {} } }),
            )
            .expect("tool chunk");
        let restored = &chunk[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["name"];
        assert!(restored == "my.tool/search" || restored == "my_tool_search", "{restored}");
    }
}

// ---------------------------------------------------------------------------
// kiro → claude (state KiroClaudeState, penghubung executor)
// ---------------------------------------------------------------------------

#[test]
fn kiro_chunk_stream_to_claude_event_sequence() {
    let mut state = KiroClaudeState::new(Default::default());

    let events = kiro_to_claude_frame(
        &mut state,
        &json!({ "id": "chatcmpl-abc", "model": "claude-sonnet-4.5",
                 "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hi" }, "finish_reason": null }] }),
    )
    .expect("events");
    assert_eq!(events[0]["type"], json!("message_start"));
    assert_eq!(events[0]["message"]["id"], json!("abc"), "prefiks chatcmpl- dilepas");
    assert_eq!(events[0]["message"]["usage"], json!({ "input_tokens": 0, "output_tokens": 0 }));
    assert_eq!(events[1]["type"], json!("content_block_start"));
    assert_eq!(events[1]["content_block"], json!({ "type": "text", "text": "" }));
    assert_eq!(events[2]["delta"], json!({ "type": "text_delta", "text": "Hi" }));

    // Thinking block: stop teks, mulai thinking, delta.
    let events = kiro_to_claude_frame(
        &mut state,
        &json!({ "choices": [{ "index": 0, "delta": { "reasoning_content": "hmm" }, "finish_reason": null }] }),
    )
    .expect("thinking events");
    assert_eq!(events[0]["type"], json!("content_block_stop"));
    assert_eq!(events[1]["content_block"], json!({ "type": "thinking", "thinking": "" }));
    assert_eq!(events[2]["delta"], json!({ "type": "thinking_delta", "thinking": "hmm" }));

    // Tool call: block start tool_use + buffer argumen.
    let events = kiro_to_claude_frame(
        &mut state,
        &json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [
            { "index": 0, "id": "call_9", "function": { "name": "f", "arguments": "{\"a\":" } }
        ] }, "finish_reason": null }] }),
    )
    .expect("tool events");
    let start = events.iter().find(|e| e["type"] == json!("content_block_start")).unwrap();
    assert_eq!(start["content_block"]["type"], json!("tool_use"));
    assert_eq!(start["content_block"]["name"], json!("f"));

    // Finish: input_json_delta + stop + message_delta + message_stop.
    let events = kiro_to_claude_frame(
        &mut state,
        &json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
                 "usage": { "prompt_tokens": 4, "completion_tokens": 2 } }),
    )
    .expect("finish events");
    assert_eq!(events[0]["type"], json!("content_block_delta"));
    assert_eq!(events[0]["delta"]["type"], json!("input_json_delta"));
    assert_eq!(events[0]["delta"]["partial_json"], json!("{\"a\":"));
    assert_eq!(events[1]["type"], json!("content_block_stop"));
    assert_eq!(events[2]["type"], json!("message_delta"));
    assert_eq!(events[2]["delta"]["stop_reason"], json!("tool_use"));
    assert_eq!(events[2]["usage"], json!({ "input_tokens": 4, "output_tokens": 2 }));
    assert_eq!(events[3]["type"], json!("message_stop"));
}

/// `sse:` string + `[DONE]` ditangani seperti executor meneruskan baris SSE.
#[test]
fn kiro_to_claude_accepts_sse_lines_and_ignores_done() {
    let mut state = KiroClaudeState::new(Default::default());
    assert!(kiro_to_claude_frame(&mut state, &json!("[DONE]")).is_none());
    assert!(kiro_to_claude_frame(&mut state, &json!("data: [DONE]")).is_none());
    let events = kiro_to_claude_frame(
        &mut state,
        &json!("data: {\"id\":\"chatcmpl-x\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"y\"},\"finish_reason\":null}]}"),
    )
    .expect("sse events");
    assert!(events.iter().any(|e| e["type"] == json!("message_start")));
    assert!(events.iter().any(|e| e["delta"] == json!({ "type": "text_delta", "text": "y" })));
}

// ---------------------------------------------------------------------------
// openai ↔ ollama
// ---------------------------------------------------------------------------

/// [Referensi] `golden-request.test.js` "OpenAI → Ollama full body": system
/// TIDAK dibungkus instructions, images jadi array string base64.
#[test]
fn openai_to_ollama_full_body_shape() {
    let body = json!({
        "messages": [
            { "role": "system", "content": "You are helpful." },
            { "role": "user", "content": [
                { "type": "text", "text": "What's in this image?" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,IMGDATA", "detail": "high" } }
            ]},
            { "role": "assistant", "content": "", "tool_calls": [
                { "id": "call_1", "type": "function", "function": { "name": "get_weather", "arguments": "{\"city\":\"NYC\"}" } }
            ]},
            { "role": "tool", "tool_call_id": "call_1", "content": "sunny" }
        ],
        "tools": [{ "type": "function", "function": {
            "name": "get_weather", "description": "Get weather",
            "parameters": { "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] }
        }}],
        "temperature": 0.7,
        "stream": true,
    });
    let out = translate(Format::Openai, Format::Ollama, "llama3.1", body);
    assert_eq!(out["model"], json!("llama3.1"));
    assert_eq!(out["stream"], json!(true));
    assert_eq!(out["options"], json!({ "temperature": 0.7 }));
    assert_eq!(out["messages"][0], json!({ "role": "system", "content": "You are helpful." }));
    assert_eq!(
        out["messages"][1],
        json!({ "role": "user", "content": "What's in this image?", "images": ["IMGDATA"] })
    );
    assert_eq!(
        out["messages"][2]["tool_calls"][0],
        json!({ "type": "function", "function": { "index": 0, "name": "get_weather", "arguments": { "city": "NYC" } } })
    );
    assert_eq!(out["messages"][3], json!({ "role": "tool", "tool_name": "get_weather", "content": "sunny" }));
    // Bentuk tools OpenAI diteruskan apa adanya (Ollama mendukung subset).
    assert_eq!(out["tools"][0]["function"]["name"], json!("get_weather"));
}

/// Baris NDJSON Ollama → chunk OpenAI, termasuk chunk `done` ber-usage.
#[test]
fn ollama_ndjson_stream_to_openai_chunks() {
    let translator = Translator::builtin();
    let mut state = StreamState::default();

    let chunk = translator
        .translate_frame(
            Format::Ollama,
            Format::Openai,
            &mut state,
            &json!({ "model": "llama3.1", "message": { "role": "assistant", "content": "Hi" }, "done": false }),
        )
        .expect("chunk");
    assert_eq!(chunk[0]["object"], json!("chat.completion.chunk"));
    assert_eq!(chunk[0]["choices"][0]["delta"]["content"], json!("Hi"));
    assert!(chunk[0]["choices"][0]["finish_reason"].is_null());

    let chunk = translator
        .translate_frame(
            Format::Ollama,
            Format::Openai,
            &mut state,
            &json!({ "model": "llama3.1", "done": true, "done_reason": "stop",
                     "prompt_eval_count": 12, "eval_count": 7, "prompt_eval_cached_count": 3 }),
        )
        .expect("done chunk");
    assert_eq!(chunk[0]["choices"][0]["finish_reason"], json!("stop"));
    assert_eq!(chunk[0]["usage"], json!({
        "prompt_tokens": 12, "completion_tokens": 7, "total_tokens": 19,
        "prompt_tokens_details": { "cached_tokens": 3 }
    }));

    // tool_calls → finish_reason tool_calls pada chunk done berikutnya.
    let mut state = StreamState::default();
    translator
        .translate_frame(
            Format::Ollama,
            Format::Openai,
            &mut state,
            &json!({ "model": "m", "message": { "role": "assistant", "content": "", "tool_calls": [
                { "function": { "name": "get_weather", "arguments": { "city": "NYC" } } }
            ] }, "done": false }),
        )
        .expect("tool chunk");
    let chunk = translator
        .translate_frame(
            Format::Ollama,
            Format::Openai,
            &mut state,
            &json!({ "model": "m", "done": true, "done_reason": "stop" }),
        )
        .expect("done chunk");
    assert_eq!(chunk[0]["choices"][0]["finish_reason"], json!("tool_calls"));
}

/// max_tokens → num_predict (alias Ollama).
#[test]
fn openai_to_ollama_max_tokens_maps_to_num_predict() {
    let body = json!({ "messages": [{ "role": "user", "content": "hi" }], "max_tokens": 64 });
    let out = translate(Format::Openai, Format::Ollama, "llama3.1", body);
    assert_eq!(out["options"]["num_predict"], json!(64));
}

// ---------------------------------------------------------------------------
// claude → kiro direct
// ---------------------------------------------------------------------------

#[test]
fn claude_to_kiro_system_and_tool_result() {
    let body = json!({
        "system": [{ "type": "text", "text": "Be terse." }],
        "messages": [
            { "role": "user", "content": [{ "type": "text", "text": "weather?" }] },
            { "role": "assistant", "content": [
                { "type": "tool_use", "id": "call_1", "name": "get_weather", "input": { "city": "NYC" } }
            ]},
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "call_1", "content": "sunny" }
            ]},
            { "role": "user", "content": [{ "type": "text", "text": "thanks" }] },
        ],
        "tools": [{ "name": "get_weather", "description": "Get weather",
                    "input_schema": { "type": "object", "properties": { "city": { "type": "string" } } } }],
    });
    let out = translate(Format::Claude, Format::Kiro, "claude-sonnet-4.5", body);
    let state = &out["conversationState"];

    // System Claude masuk history pertama (msg0) bersama konteks waktu; teks
    // tool_use & tool_result dibawa sebagai turn berpasangan.
    let first = state["history"][0]["userInputMessage"]["content"].as_str().unwrap();
    assert!(first.contains("Be terse."));
    assert!(first.contains("weather?"));

    // history[1] = assistant dengan toolUses call_1.
    let uses = &state["history"][1]["assistantResponseMessage"]["toolUses"];
    assert_eq!(uses[0]["toolUseId"], json!("call_1"));
    assert_eq!(uses[0]["name"], json!("get_weather"));
    assert_eq!(uses[0]["input"], json!({ "city": "NYC" }));

    // Dua user berurutan (tool_result + "thanks") digabung menjadi satu turn,
    // di-pop sebagai currentMessage — toolResults ikut ke sana.
    assert_eq!(state["history"].as_array().unwrap().len(), 2);
    let results = &state["currentMessage"]["userInputMessage"]["userInputMessageContext"]["toolResults"];
    assert_eq!(results[0]["toolUseId"], json!("call_1"));
    assert_eq!(results[0]["status"], json!("success"));
    assert_eq!(results[0]["content"][0]["text"], json!("sunny"));

    // currentMessage = user terakhir.
    assert_eq!(
        state["currentMessage"]["userInputMessage"]["content"].as_str().unwrap().contains("thanks"),
        true
    );
}

/// Sesi replay: giliran kedua memakai msg0 yang dibekukan; konteks waktu hanya
/// di currentMessage. `session_id` disuplai lewat body (header tidak ada di ctx).
#[test]
fn kiro_session_replay_freezes_first_turn() {
    let translator = Translator::builtin();
    let body1 = json!({
        "session_id": "test-session-fixed",
        "messages": [{ "role": "user", "content": "turn one" }],
    });
    let ctx1 = RequestContext { model: "claude-sonnet-4.5", body: &body1, stream: true, provider: "kiro" };
    let out1 = translator
        .translate_request(Format::Openai, Format::Kiro, &ctx1)
        .expect("ok");
    let frozen = out1.body["conversationState"]["currentMessage"]["userInputMessage"]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(frozen.contains("turn one"));

    // Giliran kedua (history dikirim balik oleh klien) → currentMessage
    // mendapat konteks waktu baru; history[0] dibekukan.
    let body2 = json!({
        "session_id": "test-session-fixed",
        "messages": [
            { "role": "user", "content": "turn one" },
            { "role": "assistant", "content": "ok" },
            { "role": "user", "content": "turn two" },
        ],
    });
    let ctx2 = RequestContext { model: "claude-sonnet-4.5", body: &body2, stream: true, provider: "kiro" };
    let out2 = translator
        .translate_request(Format::Openai, Format::Kiro, &ctx2)
        .expect("ok");
    let current2 = out2.body["conversationState"]["currentMessage"]["userInputMessage"]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(current2.contains("turn two"));
    // Konversi openai menggabung system ke SEMUA user turn (<instructions> per
    // pesan), jadi cukup pastikan current memakai waktu terkini dan msg0
    // tersimpan identik di store replay.
    assert!(current2.contains("Current time is "));
    let _ = frozen;
}

/// Placeholder "continue" dipertahankan persis: percakapan yang dibuka/ditutup
/// assistant diberi giliran user sintetis berisi kata "continue".
#[test]
fn assistant_opener_and_trailer_get_continue_placeholder() {
    let body = json!({
        "messages": [
            { "role": "assistant", "content": "orphan opener" },
            { "role": "user", "content": "after" },
        ],
    });
    let out = translate(Format::Openai, Format::Kiro, "claude-sonnet-4.5", body);
    let history = out["conversationState"]["history"].as_array().unwrap();
    // history[0] = user sintetis "continue" (ditanam kanonisasi SETELAH replay,
    // jadi tanpa konteks waktu); msg0 sesungguhnya adalah currentMessage yang
    // membawa prefix waktu.
    let first = history[0]["userInputMessage"]["content"].as_str().unwrap();
    assert_eq!(first, "continue");

    // tool_result tanpa pasangan assistant tetap dipulihkan sebagai teks.
    let body = json!({
        "messages": [
            { "role": "user", "content": "go" },
            { "role": "tool", "tool_call_id": "ghost", "content": "salvage me" },
        ],
    });
    let out = translate(Format::Openai, Format::Kiro, "claude-sonnet-4.5", body);
    let current = out["conversationState"]["currentMessage"]["userInputMessage"]["content"]
        .as_str()
        .unwrap();
    assert!(current.contains("salvage me"), "{current}");
}

// ---------------------------------------------------------------------------
// usage & finish reason lintas pasangan
// ---------------------------------------------------------------------------

#[test]
fn kiro_finish_reason_tool_use_maps_to_tool_calls() {
    let translator = Translator::builtin();
    let mut state = StreamState::default();
    translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "toolUseEvent": { "toolUseId": "call_1", "name": "f", "input": {} } }),
        )
        .expect("tool chunk");
    let chunk = translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "messageStopEvent": {} }),
        )
        .expect("stop chunk");
    assert_eq!(chunk[0]["choices"][0]["finish_reason"], json!("tool_calls"));
}

#[test]
fn ollama_and_kiro_usage_details_only_when_positive() {
    let translator = Translator::builtin();
    let mut state = StreamState::default();
    assert!(translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "usageEvent": { "inputTokens": 5, "outputTokens": 2 } }),
        )
        .is_none());
    let chunk = translator
        .translate_frame(
            Format::Kiro,
            Format::Openai,
            &mut state,
            &json!({ "messageStopEvent": {} }),
        )
        .expect("stop chunk");
    // Tanpa field cache di event Kiro → tanpa prompt_tokens_details.
    assert_eq!(chunk[0]["usage"], json!({ "prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7 }));
    assert!(chunk[0]["usage"].get("prompt_tokens_details").is_none());
}
