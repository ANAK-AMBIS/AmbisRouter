//! Combo yang memakai lebih dari satu panggilan: fusion menggabungkan jawaban beberapa model,
//! smart bertanya dulu ke model kecil siapa yang paling cocok. Perilakunya mengikuti 9router.

use std::time::Duration;

use ambis_engine::chat_core::{ChatError, ChatReply};
use ambis_engine::translator::kiro_session::extract_client_session_id;
use ambis_engine::wire::Format;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{json, Value};
use tokio::time::{timeout_at, Instant};

use crate::chat::Call;
use crate::{combo, Route};

const CHOOSER_TIMEOUT: Duration = Duration::from_secs(8);
const CHOOSER_INPUT: usize = 2000;

/// Semua model menjawab bersamaan, lalu satu model menulis jawaban akhir dari semuanya.
pub(crate) async fn fusion(
    call: &Call,
    name: &str,
    body: &Value,
    panel: &[Route],
) -> Result<ChatReply, ChatError> {
    let config = combo::config(&call.snap.settings, name);
    let tuning = |key: &str, default: u64| config["fusionTuning"][key].as_u64().unwrap_or(default);
    let quorum = (tuning("minPanel", 2) as usize).clamp(1, panel.len());
    let grace = Duration::from_millis(tuning("stragglerGraceMs", 8_000));
    let mut deadline = Instant::now() + Duration::from_millis(tuning("panelHardTimeoutMs", 90_000));

    let question = without_tools(body);
    let mut running: FuturesUnordered<_> = panel
        .iter()
        .enumerate()
        .map(|(at, route)| {
            let question = &question;
            async move { (at, call.answer(question, std::slice::from_ref(route)).await) }
        })
        .collect();
    let mut answers: Vec<(usize, String)> = Vec::new();
    while let Ok(Some((at, result))) = timeout_at(deadline, running.next()).await {
        if let Ok((ChatReply::Json { body, .. }, _)) = result {
            let text = reply_text(&body);
            if !text.trim().is_empty() {
                answers.push((at, text));
            }
        }
        if answers.len() == quorum {
            // Yang lambat hanya ditunggu sebentar lagi.
            deadline = deadline.min(Instant::now() + grace);
        }
    }
    drop(running);
    answers.sort_by_key(|(at, _)| *at);

    let answered: Vec<Route> = answers.iter().map(|(at, _)| panel[*at].clone()).collect();
    let reply = match answers.len() {
        0 => return Err(ChatError::new(503, "All fusion panel models failed")),
        // Tidak ada yang bisa digabung: tanyakan langsung, lengkap dengan alatnya.
        1 => call.answer(body, &answered).await,
        _ => {
            let mut writers = match config["judgeModel"].as_str().map(str::trim).filter(|m| !m.is_empty()) {
                Some(judge) => routes(call, judge, body),
                None => vec![panel[0].clone()],
            };
            for route in answered {
                if !writers.iter().any(|w| combo::same(w, &route)) {
                    writers.push(route);
                }
            }
            let texts: Vec<&str> = answers.iter().map(|(_, text)| text.as_str()).collect();
            call.answer(&with_user_turn(body, &judge_prompt(&texts)), &writers).await
        }
    };
    reply.map(|(reply, _)| reply)
}

/// Model pemilih menentukan siapa yang menjawab; sisanya tetap jadi cadangan.
pub(crate) async fn smart(
    call: &Call,
    name: &str,
    body: &Value,
    mut order: Vec<Route>,
) -> Result<ChatReply, ChatError> {
    let config = combo::config(&call.snap.settings, name);
    let combos = &call.state.combo;
    let policy = config["smartPolicy"].as_str().unwrap_or("smart");
    let sticky = policy != "per-turn" && config["sessionSticky"].as_bool() != Some(false);
    let session = sticky.then(|| extract_client_session_id(Some(&json!(call.headers)), body, "combo")).flatten();
    let current = session.as_deref().and_then(|id| combos.session_choice(name, id, &order));
    let threshold = match policy {
        "smart-switch-70" => 0.7,
        "smart-switch-90" => 0.9,
        "custom" => config["confidenceThreshold"].as_f64().unwrap_or(0.8),
        _ => 0.8,
    };

    let chooser = config["routerModel"].as_str().map(str::trim).filter(|m| !m.is_empty());
    let chosen = match (chooser, &current) {
        (None, _) => current.clone(),
        (Some(_), Some(_)) if policy == "strict" => current.clone(),
        (Some(chooser), _) => match choose(call, chooser, body, &order).await {
            // Pilihan yang ragu tidak cukup untuk memindahkan sesi atau mengubah urutan.
            Some((route, sure)) if policy == "per-turn" || sure.is_none_or(|sure| sure >= threshold) => Some(route),
            _ => current.clone(),
        },
    };
    if let Some(at) = chosen.and_then(|route| order.iter().position(|r| combo::same(r, &route))) {
        order[..=at].rotate_right(1);
    }
    let result = call.answer(body, &order).await;
    if let Some(id) = &session {
        match &result {
            Ok((_, route)) => combos.remember(name, id, route),
            Err(_) => combos.forget(name, id),
        }
    }
    result.map(|(reply, _)| reply)
}

fn routes(call: &Call, model: &str, body: &Value) -> Vec<Route> {
    let found = call.state.resolver.resolve(&call.snap, model).unwrap_or_default();
    call.state.combo.order(found, &call.snap.settings, body)
}

async fn choose(call: &Call, chooser: &str, body: &Value, options: &[Route]) -> Option<(Route, Option<f64>)> {
    let task = last_user_text(body);
    if task.is_empty() {
        return None;
    }
    let names: Vec<String> = options.iter().map(|r| format!("{}/{}", r.provider, r.model)).collect();
    let prompt = format!(
        "Pick the best model for the user's task. Do not solve the task.\nModels:\n{}\n\nReply with JSON only: \
         {{\"choice\":\"<one model from the list>\",\"confidence\":<0 to 1>}}",
        names.join("\n")
    );
    let question = json!({
        "model": chooser,
        "stream": false,
        "messages": [
            { "role": "system", "content": prompt },
            { "role": "user", "content": task.chars().take(CHOOSER_INPUT).collect::<String>() },
        ],
    });
    let ask = Call { client: Format::Openai, ..call.clone() };
    let chooser = routes(call, chooser, &question);
    let reply = tokio::time::timeout(CHOOSER_TIMEOUT, ask.answer(&question, &chooser)).await.ok()?.ok()?;
    let ChatReply::Json { body, .. } = reply.0 else { return None };
    parse_choice(&reply_text(&body), &names).map(|(at, sure)| (options[at].clone(), sure))
}

fn parse_choice(text: &str, names: &[String]) -> Option<(usize, Option<f64>)> {
    let json = text.get(text.find('{')?..=text.rfind('}')?)?;
    let answer: Value = serde_json::from_str(json).ok()?;
    let choice = answer["choice"].as_str()?.trim();
    let at = names.iter().position(|name| name.eq_ignore_ascii_case(choice))?;
    Some((at, answer["confidence"].as_f64()))
}

fn block_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let texts: Vec<&str> = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
            texts.join("\n")
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn last_user_text(body: &Value) -> String {
    if let Some(text) = body["input"].as_str() {
        return text.to_string();
    }
    let turns = body["messages"].as_array().or(body["input"].as_array());
    turns
        .into_iter()
        .flatten()
        .rev()
        .filter(|turn| turn["role"] == "user")
        .map(|turn| block_text(&turn["content"]))
        .find(|text| !text.trim().is_empty())
        .unwrap_or_default()
}

/// Teks jawaban dalam format klien mana pun, tanpa pemikiran model.
fn reply_text(body: &Value) -> String {
    if let Some(message) = body["choices"][0].get("message") {
        return block_text(&message["content"]);
    }
    if let Some(output) = body["output"].as_array() {
        let texts: Vec<String> =
            output.iter().filter(|item| item["type"] == "message").map(|item| block_text(&item["content"])).collect();
        return texts.join("\n");
    }
    block_text(&body["content"])
}

/// Panel hanya diminta berpendapat: tanpa alat, dan riwayat alat diceritakan sebagai teks karena
/// provider menolak pemanggilan alat yang alatnya tidak ikut dikirim.
fn without_tools(body: &Value) -> Value {
    let mut out = body.clone();
    if let Some(fields) = out.as_object_mut() {
        for key in ["tools", "tool_choice", "parallel_tool_calls", "stream_options", "functions", "function_call"] {
            fields.remove(key);
        }
        fields.insert("stream".into(), json!(false));
    }
    let called = |name: &Value| format!("[Called tool: {}]", name.as_str().unwrap_or("tool"));
    let result = |content: &Value| format!("[Tool result: {}]", block_text(content));
    for message in out.get_mut("messages").and_then(Value::as_array_mut).into_iter().flatten() {
        if matches!(message["role"].as_str(), Some("tool" | "function")) {
            *message = json!({ "role": "user", "content": result(&message["content"]) });
            continue;
        }
        if let Some(calls) = message.as_object_mut().and_then(|m| m.remove("tool_calls")) {
            let mut lines = vec![block_text(&message["content"])];
            lines.extend(calls.as_array().into_iter().flatten().map(|call| called(&call["function"]["name"])));
            lines.retain(|line| !line.is_empty());
            message["content"] = json!(lines.join("\n"));
        }
        for block in message.get_mut("content").and_then(Value::as_array_mut).into_iter().flatten() {
            let text = match block["type"].as_str() {
                Some("tool_use") => called(&block["name"]),
                Some("tool_result") => result(&block["content"]),
                _ => continue,
            };
            *block = json!({ "type": "text", "text": text });
        }
    }
    if let Some(items) = out.get_mut("input").and_then(Value::as_array_mut) {
        items.retain(|item| item["type"] != "reasoning");
        for item in items {
            let (role, kind, text) = match item["type"].as_str() {
                Some("function_call" | "custom_tool_call") => ("assistant", "output_text", called(&item["name"])),
                Some("function_call_output" | "custom_tool_call_output") => {
                    ("user", "input_text", result(&item["output"]))
                }
                _ => continue,
            };
            *item = json!({ "type": "message", "role": role, "content": [{ "type": kind, "text": text }] });
        }
    }
    out
}

fn with_user_turn(body: &Value, text: &str) -> Value {
    let mut out = body.clone();
    if let Some(messages) = out.get_mut("messages").and_then(Value::as_array_mut) {
        messages.push(json!({ "role": "user", "content": text }));
        return out;
    }
    let turn = |text: &str| json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] });
    let mut input = match &out["input"] {
        Value::Array(items) => items.clone(),
        Value::String(first) => vec![turn(first)],
        _ => Vec::new(),
    };
    input.push(turn(text));
    out["input"] = Value::Array(input);
    out
}

/// Teks dari 9router; nama model disembunyikan supaya yang dinilai isinya.
fn judge_prompt(answers: &[&str]) -> String {
    let panel: Vec<String> =
        answers.iter().enumerate().map(|(i, text)| format!("[Source {}]\n{text}", i + 1)).collect();
    format!(
        "You are the JUDGE in a model-fusion panel. {} expert models independently answered the user's most recent \
request. Their responses are below, anonymized by source.\n\n\
Do NOT mention that multiple models were used, and do NOT refer to the sources. Produce ONE authoritative final \
answer addressed directly to the user.\n\n\
First, internally analyze the panel along these dimensions: consensus (points most sources agree on — treat as \
higher-confidence), contradictions (where they disagree — resolve with your own judgment), partial coverage, unique \
insights only one source surfaced, and blind spots every source missed. Then write the best possible final answer \
grounded in that analysis — more complete and correct than any single response, with no filler.\n\n\
=== PANEL RESPONSES ===\n{}\n=== END PANEL RESPONSES ===\n\n\
Now write the final answer to the user's original request.",
        answers.len(),
        panel.join("\n\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_history_becomes_prose_in_every_format() {
        let chat = without_tools(&json!({
            "tools": [{}], "stream": true, "messages": [
                {"role": "user", "content": "cari"},
                {"role": "assistant", "content": null, "tool_calls": [{"function": {"name": "grep"}}]},
                {"role": "tool", "tool_call_id": "1", "content": "ketemu"},
            ]
        }));
        assert_eq!(chat, json!({"stream": false, "messages": [
            {"role": "user", "content": "cari"},
            {"role": "assistant", "content": "[Called tool: grep]"},
            {"role": "user", "content": "[Tool result: ketemu]"},
        ]}));

        let claude = without_tools(&json!({"messages": [
            {"role": "assistant", "content": [{"type": "tool_use", "id": "1", "name": "ls", "input": {}}]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "1", "content": [{"type": "text", "text": "a.rs"}]},
                {"type": "image", "source": {}},
            ]},
        ]}));
        assert_eq!(claude["messages"][0]["content"][0]["text"], "[Called tool: ls]");
        assert_eq!(claude["messages"][1]["content"][0]["text"], "[Tool result: a.rs]");
        assert_eq!(claude["messages"][1]["content"][1]["type"], "image");

        let responses = without_tools(&json!({"input": [
            {"type": "reasoning", "encrypted_content": "x"},
            {"type": "function_call", "name": "ls", "call_id": "1"},
            {"type": "function_call_output", "call_id": "1", "output": "a.rs"},
        ]}));
        assert_eq!(responses["input"].as_array().unwrap().len(), 2);
        assert_eq!(responses["input"][1]["role"], "user");
        assert_eq!(responses["input"][1]["content"][0]["text"], "[Tool result: a.rs]");
    }

    #[test]
    fn a_text_only_responses_input_can_take_another_turn() {
        let out = with_user_turn(&json!({"input": "halo"}), "lagi");
        assert_eq!(out["input"][0]["content"][0]["text"], "halo");
        assert_eq!(out["input"][1]["content"][0]["text"], "lagi");
    }

    #[test]
    fn only_listed_models_can_be_chosen() {
        let names = ["a/x".to_string(), "b/y".to_string()];
        let text = "```json\n{\"choice\": \"B/y\", \"confidence\": 0.9}\n```";
        assert_eq!(parse_choice(text, &names), Some((1, Some(0.9))));
        assert_eq!(parse_choice("{\"choice\": \"c/z\"}", &names), None);
        assert_eq!(parse_choice("} {", &names), None);
        assert_eq!(parse_choice("tidak tahu", &names), None);
    }

    #[test]
    fn answers_are_read_in_every_client_format() {
        assert_eq!(reply_text(&json!({"choices": [{"message": {"content": "a"}}]})), "a");
        assert_eq!(reply_text(&json!({"content": [{"type": "thinking", "thinking": "z"}, {"type": "text", "text": "b"}]})), "b");
        assert_eq!(
            reply_text(&json!({"output": [{"type": "reasoning"}, {"type": "message", "content": [{"type": "output_text", "text": "c"}]}]})),
            "c"
        );
    }
}
