use ambis_router::{response::SseTranslator, Format, ResponseTranslator};
use serde_json::{json, Value};

fn translate_bytes(frame: &[u8], from: Format, to: Format) -> Vec<u8> {
    SseTranslator::new()
        .translate_frame(frame, from, to)
        .unwrap()
}

fn translate(frame: &str, from: Format, to: Format) -> String {
    String::from_utf8(translate_bytes(frame.as_bytes(), from, to)).unwrap()
}

fn body(out: &str) -> Value {
    let json = out
        .strip_prefix("data: ")
        .and_then(|s| s.strip_suffix("\n\n"))
        .expect("format SSE");
    serde_json::from_str(json).expect("JSON valid")
}

#[test]
fn claude_text_delta_to_openai_chunk() {
    let out = translate(
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Halo\"}}\n\n",
        Format::Claude,
        Format::OpenAI,
    );
    assert_eq!(body(&out)["choices"][0]["delta"]["content"], "Halo");
    assert!(out.starts_with("data: "));
    assert!(out.ends_with("\n\n"));
}

#[test]
fn claude_message_start_keeps_id_and_model() {
    let out = translate(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_7\",\"model\":\"claude-3\"}}\n\n",
        Format::Claude,
        Format::OpenAI,
    );
    let v = body(&out);
    assert_eq!(v["id"], "msg_7");
    assert_eq!(v["model"], "claude-3");
}

#[test]
fn claude_input_json_delta_to_tool_arguments() {
    let out = translate(
        "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"x\\\":\"}}\n\n",
        Format::Claude,
        Format::OpenAI,
    );
    assert_eq!(
        body(&out)["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
        "{\"x\":"
    );
}

#[test]
fn stop_maps_both_directions() {
    let done = translate(
        "data: {\"type\":\"message_stop\"}\n\n",
        Format::Claude,
        Format::OpenAI,
    );
    assert_eq!(done, "data: [DONE]\n\n");

    let stop = translate("data: [DONE]\n\n", Format::OpenAI, Format::Claude);
    assert_eq!(stop, "data: {\"type\":\"message_stop\"}\n\n");
}

#[test]
fn openai_content_to_claude_text_delta() {
    let out = translate(
        "data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":1,\"delta\":{\"content\":\"Dun\"}}]}\n\n",
        Format::OpenAI,
        Format::Claude,
    );
    let v = body(&out);
    assert_eq!(v["type"], "content_block_delta");
    assert_eq!(v["index"], 1);
    assert_eq!(v["delta"], json!({"type": "text_delta", "text": "Dun"}));
}

#[test]
fn ping_frame_passes_through() {
    for frame in [": ping\n\n", "[DONE]\n\n", "{\"type\":\"message_stop\"}\n\n"] {
        assert_eq!(translate(frame, Format::Claude, Format::OpenAI), frame);
    }
}

#[test]
fn broken_json_passes_through() {
    let frame = b"data: {ini rusak\n\n";
    assert_eq!(
        translate_bytes(frame, Format::Claude, Format::OpenAI),
        frame
    );
    let invalid_utf8 = b"data: \xff\n\n";
    assert_eq!(
        translate_bytes(invalid_utf8, Format::OpenAI, Format::Claude),
        invalid_utf8
    );
}

#[test]
fn same_format_and_unknown_pair_pass_through() {
    let frame = "data: {\"type\":\"message_stop\"}\n\n";
    assert_eq!(translate(frame, Format::Claude, Format::Claude), frame);
    assert_eq!(translate(frame, Format::Claude, Format::Gemini), frame);
}
