//! Test `chat_core` sse_to_json: Responses stream → JSON object, chat SSE → JSON.

use ambis_engine::chat_core::sse_to_json::{
    handle_forced_sse_to_json, parse_sse_to_openai_response,
};
use ambis_engine::chat_core::response_translate::convert_responses_stream_to_json;
use ambis_engine::wire::Format;
use serde_json::json;

#[test]
fn responses_stream_to_json_object() {
    let sse = concat!(
        "event: response.created\n",
        "data: {\"response\":{\"id\":\"resp_1\",\"created_at\":123}}\n\n",
        "event: response.output_item.done\n",
        "data: {\"output_index\":0,\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"hi\"}]}}\n\n",
        "event: response.completed\n",
        "data: {\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":2,\"total_tokens\":5}}}\n\n",
        "data: [DONE]\n\n"
    );
    let body = convert_responses_stream_to_json(sse);
    assert_eq!(body["object"], json!("response"));
    assert_eq!(body["id"], json!("resp_1"));
    assert_eq!(body["status"], json!("completed"));
    assert_eq!(body["output"][0]["content"][0]["text"], json!("hi"));
    assert_eq!(body["usage"]["input_tokens"], json!(3));
    assert_eq!(body["usage"]["output_tokens"], json!(2));
}

#[test]
fn responses_stream_ordered_by_output_index() {
    let sse = concat!(
        "event: response.output_item.done\ndata: {\"output_index\":1,\"item\":{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"second\"}]}}\n\n",
        "event: response.output_item.done\ndata: {\"output_index\":0,\"item\":{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"first\"}]}}\n\n",
        "event: response.done\ndata: {\"response\":{\"status\":\"completed\"}}\n\n"
    );
    let body = convert_responses_stream_to_json(sse);
    let output = body["output"].as_array().expect("output");
    assert_eq!(output[0]["content"][0]["text"], json!("first"));
    assert_eq!(output[1]["content"][0]["text"], json!("second"));
    assert_eq!(body["status"], json!("completed"));
}

#[test]
fn handle_forced_sse_to_json_responses_provider() {
    let sse = concat!(
        "event: response.output_item.done\ndata: {\"output_index\":0,\"item\":{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"x\"}]}}\n\n",
        "event: response.completed\ndata: {\"response\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
    );
    let body = handle_forced_sse_to_json(sse, Format::OpenaiResponses, Format::OpenaiResponses, None);
    assert_eq!(body["object"], json!("response"));
    assert_eq!(body["output"][0]["content"][0]["text"], json!("x"));
}

#[test]
fn chat_sse_accumulates_to_chat_completion() {
    let sse = concat!(
        "data: {\"id\":\"chatcmpl-x\",\"model\":\"m\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let body = parse_sse_to_openai_response(sse);
    assert_eq!(body["object"], json!("chat.completion"));
    assert_eq!(body["id"], json!("chatcmpl-x"));
    assert_eq!(body["model"], json!("m"));
    assert_eq!(body["choices"][0]["message"]["content"], json!("Hello"));
    assert_eq!(body["choices"][0]["finish_reason"], json!("stop"));
}

#[test]
fn chat_sse_tool_calls_accumulate_by_index() {
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"f\",\"arguments\":\"{\\\"a\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"1}\"}}]}}]}\n\n"
    );
    let body = parse_sse_to_openai_response(sse);
    let tc = &body["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(tc["id"], json!("call_1"));
    assert_eq!(tc["function"]["name"], json!("f"));
    assert_eq!(tc["function"]["arguments"], json!("{\"a\":1}"));
}

#[test]
fn forced_sse_to_json_openai_to_claude() {
    let sse = concat!(
        "data: {\"id\":\"chatcmpl-z\",\"model\":\"m\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let body = handle_forced_sse_to_json(
        sse,
        Format::Openai,
        Format::Claude,
        None,
    );
    assert_eq!(body["type"], json!("message"));
    assert_eq!(body["content"][0]["type"], json!("text"));
    assert_eq!(body["content"][0]["text"], json!("hi"));
}