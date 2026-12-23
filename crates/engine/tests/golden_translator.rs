//! Test emas tambahan untuk pasangan openai↔claude (pair-1-openai-claude).
//!
//! Kasus di sini melengkapi `golden.rs` (body utuh dari fixture referensi):
//! bentuk legacy tanpa `type` pada tool, bentuk `stream: false`, roundtrip
//! claude→openai, dan unit `stripContinuityFields` / `ensureToolCallIds` /
//! `dedupeTools` lewat fungsi pub modul.

use ambis_engine::translator::openai_claude::{
    claude_to_openai_request, dedupe_tools, ensure_tool_call_ids, openai_to_claude_request,
    strip_continuity_fields, strip_thinking_suffix,
};
use ambis_engine::translator::{RequestContext, Translator};
use ambis_engine::wire::Format;
use serde_json::{json, Value};

fn translate(from: Format, to: Format, model: &str, body: Value) -> Value {
    translate_stream(from, to, model, body, true)
}

fn translate_stream(from: Format, to: Format, model: &str, body: Value, stream: bool) -> Value {
    let translator = Translator::builtin();
    let ctx = RequestContext {
        model,
        body: &body,
        stream,
        provider: "test",
    };
    translator
        .translate_request(from, to, &ctx)
        .expect("pasangan openai↔claude terdaftar")
        .body
}

/// [Referensi #2435] Tool tanpa `type` (bentuk legacy/loose `{function:{...}}`
/// atau bare `{name,...}`) tetap jadi tool Claude — MiniMax menolak payload
/// di mana cabang ini jatuh dengan `toolData.name === undefined`.
#[test]
fn openai_tools_without_type_still_convert() {
    let body = json!({
        "messages": [ { "role": "user", "content": "hi" } ],
        "tools": [
            { "function": { "name": "loose_fn", "description": "loose", "parameters": { "type": "object" } } },
            { "name": "bare_fn", "description": "bare" },
        ],
    });
    let out = translate(Format::Openai, Format::Claude, "claude-opus-4-6", body);
    let tools = out["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], json!("loose_fn"));
    assert_eq!(tools[0]["description"], json!("loose"));
    assert_eq!(tools[0]["input_schema"], json!({ "type": "object" }));
    assert_eq!(tools[1]["name"], json!("bare_fn"));
    // Bentuk bare tanpa parameters → default schema.
    assert_eq!(
        tools[1]["input_schema"],
        json!({ "type": "object", "properties": {}, "required": [] })
    );
    // Tool terakhir membawa cache_control 1h.
    assert_eq!(
        tools[1]["cache_control"],
        json!({ "type": "ephemeral", "ttl": "1h" })
    );
}

/// [Referensi] `stream: false` menular ke hasil; tool_choice `"required"` →
/// `{type:"any"}`; pasangan keduanya tidak mengubah message user.
#[test]
fn openai_to_claude_non_stream_and_tool_choice_required() {
    let body = json!({
        "stream": false,
        "messages": [ { "role": "user", "content": "hi" } ],
        "tools": [ { "type": "function", "function": { "name": "f" } } ],
        "tool_choice": "required",
    });
    let out = translate_stream(Format::Openai, Format::Claude, "claude-sonnet-4-6", body, false);
    assert_eq!(out["stream"], json!(false));
    assert_eq!(out["tool_choice"], json!({ "type": "any" }));
    assert_eq!(
        out["messages"],
        json!([{ "role": "user", "content": [{ "type": "text", "text": "hi" }] }])
    );
}

/// Roundtrip: hasil openai→claude di-translatkan balik claude→openai; bentuk
/// tool_calls/role dipulihkan (assistant tanpa content saat hanya tool_use).
#[test]
fn claude_to_openai_roundtrip_preserves_tool_shape() {
    let body = json!({
        "system": [ { "type": "text", "text": "You are helpful." } ],
        "messages": [
            { "role": "user", "content": "hi" },
            { "role": "assistant", "content": [
                { "type": "tool_use", "id": "call_rt1", "name": "get_weather", "input": { "city": "NYC" } }
            ] },
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "call_rt1", "content": "sunny" }
            ] },
        ],
        "tools": [ { "name": "get_weather", "input_schema": { "type": "object" } } ],
        "max_tokens": 2048,
    });
    let out = translate(Format::Claude, Format::Openai, "gpt-4o", body);
    let messages = out["messages"].as_array().expect("messages array");
    assert_eq!(messages[0], json!({ "role": "system", "content": "You are helpful." }));
    assert_eq!(messages[1], json!({ "role": "user", "content": "hi" }));
    assert_eq!(messages[2]["role"], json!("assistant"));
    assert_eq!(messages[2]["tool_calls"][0]["id"], json!("call_rt1"));
    assert_eq!(
        messages[2]["tool_calls"][0]["function"],
        json!({ "name": "get_weather", "arguments": "{\"city\":\"NYC\"}" })
    );
    // Tool result → role tool, teks murni.
    assert_eq!(
        messages[3],
        json!({ "role": "tool", "tool_call_id": "call_rt1", "content": "sunny" })
    );
    // Tool Claude → bentuk OpenAI.
    assert_eq!(out["tools"][0]["type"], json!("function"));
    assert_eq!(out["tools"][0]["function"]["name"], json!("get_weather"));
    assert_eq!(out["tools"][0]["function"]["description"], json!(""));
}

/// [Referensi] pipeline langsung: model suffix thinking di-strip di post-steps
/// chatCore (model akhir tanpa `(high)`), body tetap masuk akal.
#[test]
fn pipeline_strips_thinking_suffix_from_final_model() {
    let body = json!({ "messages": [ { "role": "user", "content": "hi" } ] });
    let out = translate(Format::Openai, Format::Claude, "claude-opus-4-6(high)", body);
    assert_eq!(out["model"], json!("claude-opus-4-6"));
    assert_eq!(out["max_tokens"], json!(64000));
}

/// [Referensi] `stripContinuityFields` (chatCore.js 53-62): field kontinuitas
/// Responses API dihapus dari SETIAP message, tanpa menyentuh lainnya.
#[test]
fn strip_continuity_fields_removes_only_continuity() {
    let mut body = json!({
        "messages": [
            { "role": "user", "content": "keep", "encrypted_content": "E1", "reasoning_encrypted_content": "R1" },
            { "role": "assistant", "content": [{ "type": "text", "text": "x" }], "reasoning_encrypted_content": "R2" },
        ]
    });
    strip_continuity_fields(&mut body);
    for msg in body["messages"].as_array().unwrap() {
        assert!(msg.get("encrypted_content").is_none());
        assert!(msg.get("reasoning_encrypted_content").is_none());
    }
    assert_eq!(body["messages"][0]["content"], json!("keep"));
    assert_eq!(body["messages"][1]["content"][0]["text"], json!("x"));
}

/// [Referensi] `ensureToolCallIds` (toolCall.js): id rusak/absent diregenerasi
/// deterministik; id valid dibiarkan; `arguments` non-string di-stringify.
#[test]
fn ensure_tool_call_ids_regenerates_and_sanitizes() {
    let mut body = json!({
        "messages": [
            { "role": "assistant", "tool_calls": [
                { "id": "weird/id!", "function": { "name": "echo" } },
                { "function": { "name": "second" }, "function_args": 1 },
            ] },
            { "role": "user", "content": [] },
            { "role": "assistant", "content": [ { "type": "tool_use", "id": "bad id!", "name": "n" } ] },
        ]
    });
    ensure_tool_call_ids(&mut body);
    let msgs = body["messages"].as_array().unwrap();
    // id tidak valid → disanitasi; kosong → regenerasi deterministik.
    assert_eq!(msgs[0]["tool_calls"][0]["id"], json!("weirdid"));
    assert_eq!(msgs[0]["tool_calls"][1]["id"], json!("call_msg0_tc1_second"));
    // type default "function".
    assert_eq!(msgs[0]["tool_calls"][1]["type"], json!("function"));
    // tool_use di content assistant: "bad id!" → "badid".
    assert_eq!(msgs[2]["content"][0]["id"], json!("badid"));
    // id valid di body lain tidak berubah.
    let mut ok = json!({ "messages": [
        { "role": "assistant", "tool_calls": [ { "id": "call_ok", "type": "function", "function": { "name": "f", "arguments": "{}" } } ] }
    ] });
    ensure_tool_call_ids(&mut ok);
    assert_eq!(ok["messages"][0]["tool_calls"][0]["id"], json!("call_ok"));
}

/// [Referensi] `dedupeTools` + `isDeepSeekModel`: duplikat nama tool pada model
/// deepseek dibuang (definisi pertama menang); non-deepseek tak tersentuh.
#[test]
fn dedupe_tools_only_for_deepseek_models() {
    let tools = vec![
        json!({ "type": "function", "function": { "name": "read", "parameters": {} } }),
        json!({ "type": "function", "function": { "name": "read", "parameters": {} } }),
        json!({ "type": "function", "function": { "name": "write" } }),
    ];
    let (deduped, stripped) = dedupe_tools(&tools, "deepseek-chat");
    assert_eq!(deduped.len(), 2);
    assert_eq!(stripped, vec!["read".to_string()]);

    let (untouched, none) = dedupe_tools(&tools, "claude-opus-4-6");
    assert_eq!(untouched.len(), 3);
    assert!(none.is_empty());
}

/// [Referensi] `stripThinkingSuffix` tanpa suffix / suffix tak dikenal.
#[test]
fn strip_thinking_suffix_edges() {
    assert_eq!(strip_thinking_suffix("gpt-5.6"), "gpt-5.6");
    assert_eq!(strip_thinking_suffix("gpt-5.6(xhigh)"), "gpt-5.6");
    assert_eq!(strip_thinking_suffix("gpt-5.6 (8192)"), "gpt-5.6");
    // Tidak ber-suffix: kurung bertingkat tidak cocok pola greedy terakhir.
    assert_eq!(strip_thinking_suffix("weird(model)v2"), "weird(model)v2");
}

/// [Referensi] full-body openai→claude via fungsi request langsung (bukan
/// pipeline): system prompt Claude Code + cache 1h + max_tokens default 64000.
#[test]
fn openai_to_claude_request_shapes_system_and_tools() {
    let body = json!({
        "messages": [
            { "role": "system", "content": "Be terse." },
            { "role": "user", "content": "hi" },
        ],
        "tools": [ { "type": "function", "function": { "name": "f", "description": "d", "parameters": { "type": "object" } } } ],
    });
    let out = openai_to_claude_request("claude-opus-4-6", &body, true);
    assert_eq!(out["max_tokens"], json!(64000));
    let system = out["system"].as_array().unwrap();
    assert_eq!(system.len(), 2);
    assert_eq!(
        system[0]["text"],
        json!("You are Claude Code, Anthropic's official CLI for Claude.")
    );
    assert_eq!(system[1]["text"], json!("Be terse."));
    assert_eq!(system[1]["cache_control"], json!({ "type": "ephemeral", "ttl": "1h" }));
    assert_eq!(out["tools"][0]["name"], json!("f"));
    assert_eq!(out["tools"][0]["input_schema"], json!({ "type": "object" }));
}

/// [Referensi] claude→openai langsung: system array → pesan system; image
/// base64 → image_url data URI.
#[test]
fn claude_to_openai_request_system_and_images() {
    let body = json!({
        "system": [ { "type": "text", "text": "S1" }, { "type": "text", "text": "S2" } ],
        "messages": [ { "role": "user", "content": [
            { "type": "image", "source": { "type": "base64", "media_type": "image/jpeg", "data": "QQ" } },
            { "type": "text", "text": "what" },
        ] } ],
        "max_tokens": 4096,
    });
    let out = claude_to_openai_request("gpt-4o", &body, true);
    assert_eq!(out["messages"][0], json!({ "role": "system", "content": "S1\nS2" }));
    let content = out["messages"][1]["content"].as_array().unwrap();
    assert_eq!(
        content[0],
        json!({ "type": "image_url", "image_url": { "url": "data:image/jpeg;base64,QQ" } })
    );
    assert_eq!(content[1], json!({ "type": "text", "text": "what" }));
    assert_eq!(out["max_tokens"], json!(4096));
}
