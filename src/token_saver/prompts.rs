//! Caveman, Ponytail dan Custom system prompt: teks yang ditempel di akhir system prompt.
//!
//! Teks ditempel di AKHIR system prompt yang sudah ada, tidak mengubah isinya, dan selalu
//! sama untuk setelan yang sama, sehingga prefix prompt cache tetap stabil antar giliran.

use super::{Level, TokenSaverConfig};
use ambis_engine::wire::Format;
use serde_json::{json, Value};

const CAVEMAN_LITE: &str = "Response style: be concise. Skip greetings, filler, hedging and \
restating the question. Use complete sentences, but no more of them than the answer needs.";

const CAVEMAN_FULL: &str = "Response style: terse. Drop articles, filler and pleasantries. \
Sentence fragments are fine. Lead with the answer, then only the details that matter.";

const CAVEMAN_ULTRA: &str = "Response style: ultra terse. Fragments only, common abbreviations \
allowed, arrows (->) for cause and steps. No intro, no summary, no politeness.";

const CAVEMAN_GUARD: &str = "Always keep code, commands, file paths, error messages, numbers and \
technical terms exact. Use clear full sentences for security warnings, irreversible actions and \
multi-step instructions. Reply in the user's language.";

const PONYTAIL_LITE: &str = "Coding approach: prefer the simplest solution that works. Reuse the \
standard library and existing dependencies before adding new ones, and avoid abstractions the \
task does not need.";

const PONYTAIL_FULL: &str = "Coding approach: act like a lazy senior developer. Choose in this \
order: standard library, built-in platform feature, a dependency the project already has, a \
one-liner, then the smallest new code. No speculative abstraction, no new dependency unless asked, \
change as few lines as possible.";

const PONYTAIL_ULTRA: &str = "Coding approach: minimal at all costs. Prefer deleting or reusing \
code over writing it. Smallest possible diff, no new files, dependencies or abstractions unless \
the task cannot be done without them.";

const PONYTAIL_GUARD: &str = "Never remove input validation, error handling that prevents data \
loss, security checks or accessibility to make code shorter.";

fn caveman(level: Level) -> &'static str {
    match level {
        Level::Lite => CAVEMAN_LITE,
        Level::Full => CAVEMAN_FULL,
        Level::Ultra => CAVEMAN_ULTRA,
    }
}

fn ponytail(level: Level) -> &'static str {
    match level {
        Level::Lite => PONYTAIL_LITE,
        Level::Full => PONYTAIL_FULL,
        Level::Ultra => PONYTAIL_ULTRA,
    }
}

/// Gabungan teks Caveman, Ponytail dan custom prompt sesuai setelan. `None` kalau kosong.
pub fn system_text(cfg: &TokenSaverConfig) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(level) = cfg.caveman {
        parts.push(format!("{} {}", caveman(level), CAVEMAN_GUARD));
    }
    if let Some(level) = cfg.ponytail {
        parts.push(format!("{} {}", ponytail(level), PONYTAIL_GUARD));
    }
    if let Some(custom) = cfg.custom_prompt.as_deref() {
        parts.push(custom.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn append_to_string(target: &mut Value, text: &str) -> bool {
    let Some(existing) = target.as_str() else { return false };
    *target = if existing.trim().is_empty() {
        Value::String(text.to_owned())
    } else {
        Value::String(format!("{existing}\n\n{text}"))
    };
    true
}

/// Tempel teks di akhir system prompt sesuai format sumber. `true` kalau body berubah.
pub fn inject(body: &mut Value, source: Format, text: &str) -> bool {
    if text.is_empty() || !body.is_object() {
        return false;
    }
    match source {
        Format::Openai | Format::Ollama => {
            let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
                return false;
            };
            let first_is_system = messages
                .first()
                .and_then(|m| m.get("role"))
                .and_then(Value::as_str)
                .is_some_and(|r| r == "system" || r == "developer");
            if first_is_system {
                let content = &mut messages[0]["content"];
                match content {
                    Value::String(_) => append_to_string(content, text),
                    Value::Array(parts) => {
                        parts.push(json!({ "type": "text", "text": text }));
                        true
                    }
                    Value::Null => {
                        *content = Value::String(text.to_owned());
                        true
                    }
                    _ => false,
                }
            } else {
                messages.insert(0, json!({ "role": "system", "content": text }));
                true
            }
        }
        Format::Claude => {
            let system = &mut body["system"];
            match system {
                Value::Null => {
                    *system = Value::String(text.to_owned());
                    true
                }
                Value::String(_) => append_to_string(system, text),
                Value::Array(blocks) => {
                    blocks.push(json!({ "type": "text", "text": text }));
                    true
                }
                _ => false,
            }
        }
        Format::OpenaiResponses => {
            let instructions = &mut body["instructions"];
            match instructions {
                Value::Null => {
                    *instructions = Value::String(text.to_owned());
                    true
                }
                Value::String(_) => append_to_string(instructions, text),
                _ => false,
            }
        }
        Format::Gemini | Format::GeminiCli | Format::Vertex | Format::Antigravity => {
            // Gemini CLI membungkus body di `request`.
            let target = if body.get("request").is_some_and(Value::is_object) {
                &mut body["request"]
            } else {
                body
            };
            let key = if target.get("system_instruction").is_some() {
                "system_instruction"
            } else {
                "systemInstruction"
            };
            let instruction = &mut target[key];
            if instruction.is_null() {
                *instruction = json!({ "parts": [] });
            }
            let Some(parts) = instruction
                .as_object_mut()
                .map(|o| o.entry("parts").or_insert_with(|| json!([])))
                .and_then(Value::as_array_mut)
            else {
                return false;
            };
            parts.push(json!({ "text": text }));
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> TokenSaverConfig {
        TokenSaverConfig::from_settings(&json!({
            "cavemanEnabled": true, "cavemanLevel": "ultra",
            "ponytailEnabled": true, "ponytailLevel": "lite",
            "customPromptEnabled": true, "customPrompt": "Jawab dalam bahasa Indonesia."
        }))
    }

    #[test]
    fn joins_enabled_parts_in_order() {
        let text = system_text(&cfg()).unwrap();
        let c = text.find("ultra terse").unwrap();
        let p = text.find("simplest solution").unwrap();
        let u = text.find("bahasa Indonesia").unwrap();
        assert!(c < p && p < u);
        assert!(text.contains("security warnings"));
        assert!(text.contains("Never remove input validation"));
    }

    #[test]
    fn nothing_enabled_means_no_text() {
        assert_eq!(system_text(&TokenSaverConfig::from_settings(&json!({}))), None);
    }

    #[test]
    fn openai_appends_to_existing_system() {
        let mut body = json!({ "messages": [
            { "role": "system", "content": "You are helpful." },
            { "role": "user", "content": "hi" }
        ]});
        assert!(inject(&mut body, Format::Openai, "EXTRA"));
        assert_eq!(body["messages"][0]["content"], json!("You are helpful.\n\nEXTRA"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn openai_inserts_system_when_missing() {
        let mut body = json!({ "messages": [{ "role": "user", "content": "hi" }] });
        assert!(inject(&mut body, Format::Openai, "EXTRA"));
        assert_eq!(body["messages"][0], json!({ "role": "system", "content": "EXTRA" }));
    }

    #[test]
    fn claude_system_string_and_blocks() {
        let mut body = json!({ "system": "S", "messages": [] });
        assert!(inject(&mut body, Format::Claude, "EXTRA"));
        assert_eq!(body["system"], json!("S\n\nEXTRA"));

        let mut body = json!({ "system": [{ "type": "text", "text": "S", "cache_control": { "type": "ephemeral" } }] });
        assert!(inject(&mut body, Format::Claude, "EXTRA"));
        assert_eq!(body["system"][0]["text"], json!("S"));
        assert_eq!(body["system"][1], json!({ "type": "text", "text": "EXTRA" }));

        let mut body = json!({ "messages": [] });
        assert!(inject(&mut body, Format::Claude, "EXTRA"));
        assert_eq!(body["system"], json!("EXTRA"));
    }

    #[test]
    fn responses_instructions() {
        let mut body = json!({ "input": "hi" });
        assert!(inject(&mut body, Format::OpenaiResponses, "EXTRA"));
        assert_eq!(body["instructions"], json!("EXTRA"));
    }

    #[test]
    fn gemini_system_instruction() {
        let mut body = json!({ "contents": [] });
        assert!(inject(&mut body, Format::Gemini, "EXTRA"));
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], json!("EXTRA"));

        let mut body = json!({ "system_instruction": { "parts": [{ "text": "S" }] } });
        assert!(inject(&mut body, Format::Gemini, "EXTRA"));
        assert_eq!(body["system_instruction"]["parts"][1]["text"], json!("EXTRA"));
    }
}
