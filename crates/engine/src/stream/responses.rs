//! Helper OpenAI Responses API — port `open-sse/utils/responsesStreamHelpers.js`.
//!
//! Framing event Responses API: deteksi event terminal, format event failure
//! untuk stream yang ditutup tanpa terminal.

use serde_json::{json, Value};

use crate::wire::Format;

use super::helpers::format_sse;

/// Event terminal Responses API.
const OPENAI_RESPONSES_TERMINAL_EVENTS: &[&str] = &[
    "response.completed",
    "response.done",
    "response.incomplete",
    "response.failed",
    "error",
];

/// `getOpenAIResponsesEventName` — event name dari arg atau `chunk.type`.
pub fn get_openai_responses_event_name(event_name: Option<&str>, chunk: &Value) -> Option<String> {
    if let Some(name) = event_name {
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    chunk.get("type").and_then(Value::as_str).map(str::to_string)
}

/// `isOpenAIResponsesTerminalEvent` — event terminal atau status response terminal.
pub fn is_openai_responses_terminal_event(event_name: Option<&str>, chunk: &Value) -> bool {
    if let Some(name) = get_openai_responses_event_name(event_name, chunk) {
        if OPENAI_RESPONSES_TERMINAL_EVENTS.contains(&name.as_str()) {
            return true;
        }
    }
    let status = chunk
        .get("response")
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str);
    status == Some("completed") || status == Some("failed")
}

/// `formatIncompleteOpenAIResponsesStreamFailure` — frame `response.failed`
/// untuk stream yang ditutup tanpa event terminal.
pub fn format_incomplete_openai_responses_stream_failure() -> String {
    format_sse(
        &json!({
            "event": "response.failed",
            "data": {
                "type": "response.failed",
                "response": {
                    "id": format!("resp_{}", crate::stream::now_unix_ms()),
                    "status": "failed",
                    "error": {
                        "type": "stream_error",
                        "code": "stream_disconnected",
                        "message": "stream closed before response.completed"
                    }
                }
            }
        }),
        Format::OpenaiResponses,
    )
}

/// `buildAbortedResponsesTerminalBytes` — `response.failed` + `data: [DONE]`.
pub fn build_aborted_responses_terminal_bytes() -> String {
    format!(
        "{}data: [DONE]\n\n",
        format_incomplete_openai_responses_stream_failure()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_events_recognized() {
        for evt in ["response.completed", "response.done", "response.failed", "error"] {
            let chunk = json!({ "type": evt });
            assert!(
                is_openai_responses_terminal_event(None, &chunk),
                "{evt} harus terminal"
            );
        }
    }

    #[test]
    fn status_completed_is_terminal() {
        let chunk = json!({ "response": { "status": "completed" } });
        assert!(is_openai_responses_terminal_event(None, &chunk));
    }

    #[test]
    fn non_terminal_event_returns_false() {
        let chunk = json!({ "type": "response.output_text.delta" });
        assert!(!is_openai_responses_terminal_event(None, &chunk));
    }

    #[test]
    fn failure_frame_is_event_framed() {
        let out = build_aborted_responses_terminal_bytes();
        assert!(out.starts_with("event: response.failed\n"), "got {out}");
        assert!(out.ends_with("data: [DONE]\n\n"));
    }
}