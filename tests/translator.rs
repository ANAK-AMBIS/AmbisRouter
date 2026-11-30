use ambis_router::contracts::{Format, RequestTranslator};
use ambis_router::translator::FormatTranslator;
use serde_json::json;

fn tr() -> FormatTranslator {
    FormatTranslator::new()
}

#[test]
fn detects_each_format() {
    let t = tr();

    let responses = json!({
        "model": "gpt-4o",
        "input": [{ "role": "user", "content": "halo" }]
    });
    assert_eq!(t.detect(&responses), Format::OpenAiResponses);

    let antigravity = json!({
        "userAgent": "antigravity",
        "request": { "contents": [{ "role": "user", "parts": [{ "text": "halo" }] }] }
    });
    assert_eq!(t.detect(&antigravity), Format::Antigravity);

    let gemini = json!({
        "contents": [{ "role": "user", "parts": [{ "text": "halo" }] }]
    });
    assert_eq!(t.detect(&gemini), Format::Gemini);

    for marker in [
        "stream_options",
        "response_format",
        "logprobs",
        "n",
        "presence_penalty",
        "frequency_penalty",
        "logit_bias",
        "user",
    ] {
        let mut body = json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "halo" }]
        });
        body[marker] = json!(1);
        assert_eq!(t.detect(&body), Format::OpenAI, "marker {marker}");
    }

    let claude = json!({
        "model": "claude-3-5-sonnet",
        "system": "jawab singkat",
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "halo" }] }]
    });
    assert_eq!(t.detect(&claude), Format::Claude);

    let claude_tool = json!({
        "model": "claude-3-5-sonnet",
        "messages": [{
            "role": "assistant",
            "content": [
                { "type": "text", "text": "oke" },
                { "type": "tool_use", "id": "tu_1", "name": "cuaca", "input": {} }
            ]
        }]
    });
    assert_eq!(t.detect(&claude_tool), Format::Claude);

    let plain = json!({
        "model": "gpt-4o-mini",
        "messages": [{ "role": "user", "content": "halo" }]
    });
    assert_eq!(t.detect(&plain), Format::OpenAI);
}

#[test]
fn round_trip_openai_responses_text_and_fields() {
    let t = tr();
    let body = json!({
        "model": "gpt-4o",
        "stream": true,
        "messages": [
            { "role": "system", "content": "jawab singkat" },
            { "role": "user", "content": "halo" },
            { "role": "assistant", "content": "hai" }
        ]
    });
    let responses = t.translate(&body, Format::OpenAI, Format::OpenAiResponses).unwrap();
    assert!(responses.get("messages").is_none());
    assert_eq!(responses["input"][0]["role"], "system");
    assert_eq!(responses["input"][1]["content"], "halo");
    assert_eq!(responses["input"][2]["role"], "assistant");
    assert_eq!(responses["stream"], json!(true));
    assert_eq!(responses["model"], "gpt-4o");

    let back = t.translate(&responses, Format::OpenAiResponses, Format::OpenAI).unwrap();
    assert_eq!(back["messages"][0]["content"], "jawab singkat");
    assert_eq!(back["messages"][1]["content"], "halo");
    assert_eq!(back["messages"][2]["content"], "hai");
    assert_eq!(back["model"], "gpt-4o");
}

#[test]
fn round_trip_openai_claude_text_and_system() {
    let t = tr();
    let body = json!({
        "model": "gpt-4o-mini",
        "max_tokens": 64,
        "messages": [
            { "role": "system", "content": "jawab singkat" },
            { "role": "user", "content": "halo" },
            { "role": "assistant", "content": "hai" }
        ]
    });
    let claude = t.translate(&body, Format::OpenAI, Format::Claude).unwrap();
    assert_eq!(claude["system"], "jawab singkat");
    assert_eq!(claude["messages"][0]["role"], "user");
    assert_eq!(claude["messages"][0]["content"][0]["type"], "text");
    assert_eq!(claude["messages"][0]["content"][0]["text"], "halo");
    assert_eq!(claude["max_tokens"], 64);

    let back = t.translate(&claude, Format::Claude, Format::OpenAI).unwrap();
    assert_eq!(back["messages"], body["messages"]);
    assert!(back.get("system").is_none());
    assert_eq!(back["max_tokens"], 64);
}

#[test]
fn round_trip_openai_claude_tool() {
    let t = tr();
    let body = json!({
        "model": "gpt-4o-mini",
        "messages": [
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "cuaca", "arguments": "{\"kota\":\"Jakarta\"}" }
                }]
            },
            { "role": "tool", "tool_call_id": "call_1", "content": "28C" }
        ]
    });
    let claude = t.translate(&body, Format::OpenAI, Format::Claude).unwrap();
    assert_eq!(claude["messages"][0]["role"], "assistant");
    assert_eq!(claude["messages"][0]["content"][0]["type"], "tool_use");
    assert_eq!(claude["messages"][0]["content"][0]["id"], "call_1");
    assert_eq!(claude["messages"][1]["content"][0]["type"], "tool_result");
    assert_eq!(claude["messages"][1]["content"][0]["tool_use_id"], "call_1");

    let back = t.translate(&claude, Format::Claude, Format::OpenAI).unwrap();
    assert_eq!(back["messages"], body["messages"]);
}

#[test]
fn round_trip_openai_claude_image() {
    let t = tr();
    let body = json!({
        "model": "gpt-4o-mini",
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "apa ini" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
            ]
        }]
    });
    let claude = t.translate(&body, Format::OpenAI, Format::Claude).unwrap();
    let source = &claude["messages"][0]["content"][1]["source"];
    assert_eq!(source["type"], "base64");
    assert_eq!(source["media_type"], "image/png");
    assert_eq!(source["data"], "AAAA");

    let back = t.translate(&claude, Format::Claude, Format::OpenAI).unwrap();
    assert_eq!(back["messages"], body["messages"]);
}

#[test]
fn same_format_clone_and_unsupported_pair() {
    let t = tr();
    let body = json!({ "model": "m", "messages": [], "custom": [1, 2] });
    assert_eq!(
        t.translate(&body, Format::OpenAI, Format::OpenAI).unwrap(),
        body
    );
    assert!(t.translate(&body, Format::Gemini, Format::Claude).is_err());
}
