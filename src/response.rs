//! Translasi frame SSE antar format.

use crate::{BridgeError, Format, ResponseTranslator};
use serde_json::{json, Map, Value};

/// Penerjemah frame SSE Claude <-> OpenAI. Frame yang tak dikenal dilewatkan.
pub struct SseTranslator;

impl SseTranslator {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SseTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponseTranslator for SseTranslator {
    fn translate_frame(
        &self,
        frame: &[u8],
        from: Format,
        to: Format,
    ) -> Result<Vec<u8>, BridgeError> {
        if from == to || !is_supported(from, to) {
            return Ok(frame.to_vec());
        }
        // Frame tanpa prefix `data: ` (comment ping, JSON polos, dll) dilewatkan.
        let Some(payload) = frame.strip_prefix(b"data: ") else {
            return Ok(frame.to_vec());
        };
        let Ok(text) = std::str::from_utf8(payload) else {
            return Ok(frame.to_vec());
        };
        let text = text.trim();

        if text == "[DONE]" {
            return Ok(if (from, to) == (Format::OpenAI, Format::Claude) {
                b"data: {\"type\":\"message_stop\"}\n\n".to_vec()
            } else {
                frame.to_vec()
            });
        }

        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return Ok(frame.to_vec());
        };
        let Some(obj) = value.as_object() else {
            return Ok(frame.to_vec());
        };

        if (from, to) == (Format::Claude, Format::OpenAI)
            && obj.get("type").and_then(Value::as_str) == Some("message_stop")
        {
            return Ok(b"data: [DONE]\n\n".to_vec());
        }

        let translated = match (from, to) {
            (Format::Claude, Format::OpenAI) => claude_to_openai(obj),
            (Format::OpenAI, Format::Claude) => openai_to_claude(obj),
            _ => None,
        };
        Ok(match translated {
            Some(value) => sse(&value),
            None => frame.to_vec(),
        })
    }
}

fn is_supported(from: Format, to: Format) -> bool {
    (from, to) == (Format::Claude, Format::OpenAI)
        || (from, to) == (Format::OpenAI, Format::Claude)
}

fn claude_to_openai(obj: &Map<String, Value>) -> Option<Value> {
    match obj.get("type")?.as_str()? {
        "message_start" => {
            let msg = obj.get("message")?;
            // ponytail: `created` ditet 0; klien OpenAI tak bergantung padanya,
            // tambahkan timestamp bila ada kebutuhan audit.
            let mut chunk = json!({
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {}, "finish_reason": null}],
                "created": 0
            });
            if let Some(id) = msg.get("id").and_then(Value::as_str) {
                chunk["id"] = json!(id);
            }
            if let Some(model) = msg.get("model").and_then(Value::as_str) {
                chunk["model"] = json!(model);
            }
            Some(chunk)
        }
        "content_block_delta" => {
            let delta = obj.get("delta")?;
            let content = match delta.get("type")?.as_str()? {
                "text_delta" => json!({ "content": delta.get("text")?.as_str()? }),
                "input_json_delta" => {
                    // ponytail: index tool call memakai index content block Claude;
                    // perbaiki bila Claude mengirim beberapa tool call berturut.
                    let index = obj.get("index").and_then(Value::as_u64).unwrap_or(0);
                    json!({
                        "tool_calls": [{
                            "index": index,
                            "function": { "arguments": delta.get("partial_json")?.as_str()? }
                        }]
                    })
                }
                _ => return None,
            };
            Some(json!({
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": content, "finish_reason": null}]
            }))
        }
        _ => None,
    }
}

fn openai_to_claude(obj: &Map<String, Value>) -> Option<Value> {
    let choice = obj.get("choices")?.as_array()?.first()?;
    let delta = choice.get("delta")?;
    let text = delta.get("content")?.as_str()?;
    let index = choice.get("index").and_then(Value::as_u64).unwrap_or(0);
    Some(json!({
        "type": "content_block_delta",
        "index": index,
        "delta": { "type": "text_delta", "text": text }
    }))
}

fn sse(value: &Value) -> Vec<u8> {
    format!("data: {value}\n\n").into_bytes()
}
