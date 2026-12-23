//! Frame stream openai ↔ openai-responses (`open-sse/translator/response/openai-responses.js`).
//!
//! Beda yang disengaja dari referensi: `output_index` selalu naik dan unik per item. Referensi
//! memakai index choice/tool apa adanya, sehingga pesan 0 dan tool 0 saling menimpa di
//! `response.completed.output`.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value};

use super::shared_stream::{build_chunk, reasoning_delta};
use super::to_claude_stream::extract_reasoning_text;
use super::StreamState;

#[derive(Debug, Default)]
struct Tool {
    id: Option<String>,
    name: String,
    args: String,
    output_index: Option<u64>,
    done: bool,
}

#[derive(Debug, Default)]
struct TextItem {
    id: String,
    output_index: u64,
    text: String,
}

/// State stream openai → responses.
#[derive(Debug, Default)]
pub struct ToResponsesState {
    started: bool,
    completed: bool,
    finish_seen: bool,
    seq: u64,
    response_id: String,
    next_output: u64,
    reasoning: Option<TextItem>,
    message: Option<TextItem>,
    in_think_tag: bool,
    tools: BTreeMap<u64, Tool>,
    output: Vec<(u64, Value)>,
    usage: Option<Value>,
}

/// State stream responses → openai.
#[derive(Debug, Default)]
pub struct FromResponsesState {
    started: bool,
    finished: bool,
    chat_id: String,
    tool_index: HashMap<String, u64>,
    next_tool: u64,
    args_sent: HashSet<u64>,
    usage: Option<Value>,
}

/// Usage chat → usage Responses. Placeholder nol diabaikan supaya tidak membekukan angka asli.
pub fn openai_usage_to_responses(usage: &Value) -> Option<Value> {
    let pick = |keys: &[&str]| keys.iter().find_map(|k| usage.pointer(k).and_then(Value::as_u64));
    let input = pick(&["/input_tokens", "/prompt_tokens"])?;
    let output = pick(&["/output_tokens", "/completion_tokens"])?;
    if input + output == 0 {
        return None;
    }
    let cached = pick(&["/input_tokens_details/cached_tokens", "/prompt_tokens_details/cached_tokens"]);
    let reasoning = pick(&["/output_tokens_details/reasoning_tokens", "/completion_tokens_details/reasoning_tokens"]);
    // Klien Responses resmi mewajibkan kedua objek detail, jadi selalu diisi.
    Some(json!({
        "input_tokens": input,
        "input_tokens_details": { "cached_tokens": cached.unwrap_or(0) },
        "output_tokens": output,
        "output_tokens_details": { "reasoning_tokens": reasoning.unwrap_or(0) },
        "total_tokens": input + output,
    }))
}

/// `{"input": "..."}` hasil pembungkusan custom tool → teks bebas aslinya.
pub fn unwrap_custom_tool_input(arguments: &str) -> String {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|v| v.get("input").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| arguments.to_string())
}

struct Emitter<'a> {
    st: &'a mut ToResponsesState,
    custom: &'a HashSet<String>,
    names: &'a HashMap<String, String>,
    now_ms: u64,
    out: Vec<Value>,
}

impl Emitter<'_> {
    fn emit(&mut self, event: &str, mut data: Value) {
        self.st.seq += 1;
        data["type"] = json!(event);
        data["sequence_number"] = json!(self.st.seq);
        self.out.push(json!({ "event": event, "data": data }));
    }

    fn next_output(&mut self) -> u64 {
        let index = self.st.next_output;
        self.st.next_output += 1;
        index
    }

    fn response(&self, status: &str) -> Value {
        let mut output = self.st.output.clone();
        output.sort_by_key(|(index, _)| *index);
        let mut response = json!({
            "id": self.st.response_id,
            "object": "response",
            "created_at": self.now_ms / 1000,
            "status": status,
            "background": false,
            "error": null,
            "output": output.into_iter().map(|(_, item)| item).collect::<Vec<_>>(),
        });
        if let Some(usage) = &self.st.usage {
            response["usage"] = usage.clone();
        }
        response
    }

    fn item_done(&mut self, index: u64, item: Value) {
        self.emit("response.output_item.done", json!({ "output_index": index, "item": item }));
        self.st.output.push((index, item));
    }

    fn reasoning(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.st.reasoning.is_none() {
            self.close_message();
            let index = self.next_output();
            let id = format!("rs_{}_{index}", self.st.response_id);
            self.emit("response.output_item.added", json!({
                "output_index": index, "item": { "id": id, "type": "reasoning", "summary": [] },
            }));
            self.emit("response.reasoning_summary_part.added", json!({
                "item_id": id, "output_index": index, "summary_index": 0,
                "part": { "type": "summary_text", "text": "" },
            }));
            self.st.reasoning = Some(TextItem { id, output_index: index, text: String::new() });
        }
        let Some(item) = self.st.reasoning.as_mut() else { return };
        item.text.push_str(text);
        let data = json!({ "item_id": item.id, "output_index": item.output_index, "summary_index": 0, "delta": text });
        self.emit("response.reasoning_summary_text.delta", data);
    }

    fn close_reasoning(&mut self) {
        let Some(TextItem { id, output_index, text }) = self.st.reasoning.take() else { return };
        self.emit("response.reasoning_summary_text.done", json!({
            "item_id": id, "output_index": output_index, "summary_index": 0, "text": text,
        }));
        self.emit("response.reasoning_summary_part.done", json!({
            "item_id": id, "output_index": output_index, "summary_index": 0,
            "part": { "type": "summary_text", "text": text },
        }));
        self.item_done(output_index, json!({
            "id": id, "type": "reasoning", "summary": [{ "type": "summary_text", "text": text }],
        }));
    }

    fn text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.close_reasoning();
        if self.st.message.is_none() {
            let index = self.next_output();
            let id = format!("msg_{}_{index}", self.st.response_id);
            self.emit("response.output_item.added", json!({
                "output_index": index,
                "item": { "id": id, "type": "message", "status": "in_progress", "role": "assistant", "content": [] },
            }));
            self.emit("response.content_part.added", json!({
                "item_id": id, "output_index": index, "content_index": 0,
                "part": { "type": "output_text", "annotations": [], "logprobs": [], "text": "" },
            }));
            self.st.message = Some(TextItem { id, output_index: index, text: String::new() });
        }
        let Some(item) = self.st.message.as_mut() else { return };
        item.text.push_str(text);
        let data = json!({
            "item_id": item.id, "output_index": item.output_index, "content_index": 0,
            "delta": text, "logprobs": [],
        });
        self.emit("response.output_text.delta", data);
    }

    fn close_message(&mut self) {
        let Some(TextItem { id, output_index, text }) = self.st.message.take() else { return };
        let part = json!({ "type": "output_text", "annotations": [], "logprobs": [], "text": text });
        self.emit("response.output_text.done", json!({
            "item_id": id, "output_index": output_index, "content_index": 0, "text": text, "logprobs": [],
        }));
        self.emit("response.content_part.done", json!({
            "item_id": id, "output_index": output_index, "content_index": 0, "part": part,
        }));
        self.item_done(output_index, json!({
            "id": id, "type": "message", "status": "completed", "role": "assistant", "content": [part],
        }));
    }

    /// Teks konten, termasuk pemisahan tag `<think>` dari provider yang menaruh reasoning di sana.
    fn content(&mut self, content: &str) {
        let mut rest = content.to_string();
        if !self.st.in_think_tag {
            if let Some((before, after)) = rest.clone().split_once("<think>") {
                self.text(before);
                self.st.in_think_tag = true;
                rest = after.to_string();
            }
        }
        if self.st.in_think_tag {
            match rest.clone().split_once("</think>") {
                Some((thought, answer)) => {
                    self.reasoning(thought);
                    self.close_reasoning();
                    self.st.in_think_tag = false;
                    rest = answer.to_string();
                }
                None => {
                    self.reasoning(&rest);
                    return;
                }
            }
        }
        self.text(&rest);
    }

    /// Umumkan item tool bila id dan namanya sudah diketahui.
    fn announce_tool(&mut self, key: u64) {
        let Some(tool) = self.st.tools.get(&key) else { return };
        let (Some(call_id), None, false) = (tool.id.clone(), tool.output_index, tool.name.is_empty()) else {
            return;
        };
        let name = tool.name.clone();
        let index = self.next_output();
        let item = tool_item(&call_id, &name, "", self.custom.contains(&name), "in_progress");
        self.emit("response.output_item.added", json!({ "output_index": index, "item": item }));
        if let Some(tool) = self.st.tools.get_mut(&key) {
            tool.output_index = Some(index);
        }
    }

    fn tool_call(&mut self, call: &Value) {
        let key = call.get("index").and_then(Value::as_u64).unwrap_or(0);
        let function = call.get("function").unwrap_or(&Value::Null);
        let tool = self.st.tools.entry(key).or_default();
        if tool.id.is_none() {
            tool.id = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        }
        if tool.name.is_empty() {
            if let Some(name) = function.get("name").and_then(Value::as_str) {
                tool.name = self.names.get(name).cloned().unwrap_or_else(|| name.to_string());
            }
        }
        let args = match function.get("arguments") {
            Some(Value::String(args)) => args.clone(),
            Some(args @ Value::Object(_)) => args.to_string(),
            _ => String::new(),
        };
        let already_open = tool.output_index.is_some();
        tool.args.push_str(&args);
        // Argumen yang datang sebelum item diumumkan ikut dikirim di delta pertama.
        let pending = if already_open { args } else { tool.args.clone() };
        self.announce_tool(key);

        let Some(tool) = self.st.tools.get(&key) else { return };
        let (Some(call_id), Some(index)) = (&tool.id, tool.output_index) else { return };
        // Input custom tool baru bisa dibuka dari bungkus JSON-nya setelah lengkap.
        if pending.is_empty() || self.custom.contains(&tool.name) {
            return;
        }
        let data = json!({ "item_id": format!("fc_{call_id}"), "output_index": index, "delta": pending });
        self.emit("response.function_call_arguments.delta", data);
    }

    fn close_tools(&mut self) {
        let keys: Vec<u64> = self.st.tools.iter().filter(|(_, t)| !t.done).map(|(k, _)| *k).collect();
        for key in keys {
            let late = self.st.tools.get_mut(&key).is_some_and(|tool| {
                if tool.id.is_none() {
                    tool.id = Some(format!("call_{key}_{}", self.now_ms));
                }
                tool.output_index.is_none()
            });
            if late {
                self.announce_tool(key);
            }
            let Some(tool) = self.st.tools.get_mut(&key) else { continue };
            tool.done = true;
            let (Some(call_id), Some(index)) = (tool.id.clone(), tool.output_index) else { continue };
            let args = if tool.args.is_empty() { "{}".to_string() } else { tool.args.clone() };
            let name = tool.name.clone();
            let custom = self.custom.contains(&name);
            if custom {
                let input = unwrap_custom_tool_input(&args);
                let id = format!("ctc_{call_id}");
                self.emit("response.custom_tool_call_input.delta", json!({
                    "item_id": id, "output_index": index, "delta": input,
                }));
                self.emit("response.custom_tool_call_input.done", json!({
                    "item_id": id, "output_index": index, "input": input,
                }));
            } else {
                self.emit("response.function_call_arguments.done", json!({
                    "item_id": format!("fc_{call_id}"), "output_index": index, "name": name, "arguments": args,
                }));
            }
            self.item_done(index, tool_item(&call_id, &name, &args, custom, "completed"));
        }
    }

    fn close_all(&mut self) {
        self.close_reasoning();
        self.close_message();
        self.close_tools();
    }

    fn complete(&mut self) {
        if self.st.completed {
            return;
        }
        self.st.completed = true;
        let response = self.response("completed");
        self.emit("response.completed", json!({ "response": response }));
    }
}

/// Item output `function_call` / `custom_tool_call`.
pub fn tool_item(call_id: &str, name: &str, args: &str, custom: bool, status: &str) -> Value {
    if custom {
        json!({
            "id": format!("ctc_{call_id}"), "type": "custom_tool_call", "status": status,
            "call_id": call_id, "name": name,
            "input": if args.is_empty() { String::new() } else { unwrap_custom_tool_input(args) },
        })
    } else {
        json!({
            "id": format!("fc_{call_id}"), "type": "function_call", "status": status,
            "call_id": call_id, "name": name, "arguments": args,
        })
    }
}

/// Satu chunk OpenAI → event Responses `{event, data}`. `Value::Null` = akhir stream.
pub fn openai_to_responses_frame(state: &mut StreamState, chunk: &Value) -> Option<Vec<Value>> {
    let now_ms = state.now_ms;
    let mut em = Emitter {
        st: &mut state.to_responses,
        custom: &state.custom_tool_names,
        names: &state.tool_name_map,
        now_ms,
        out: Vec::new(),
    };

    if chunk.is_null() {
        if em.st.started && !em.st.completed {
            em.close_all();
            em.complete();
        }
        return (!em.out.is_empty()).then_some(em.out);
    }

    if let Some(usage) = chunk.get("usage").and_then(openai_usage_to_responses) {
        em.st.usage = Some(usage);
    }
    let Some(choice) = chunk.pointer("/choices/0") else {
        if em.st.finish_seen && em.st.usage.is_some() {
            em.complete();
        }
        return (!em.out.is_empty()).then_some(em.out);
    };
    if em.st.completed {
        return None;
    }

    if !em.st.started {
        em.st.started = true;
        em.st.response_id = match chunk.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(id) => format!("resp_{id}"),
            None => format!("resp_{now_ms}"),
        };
        let response = em.response("in_progress");
        em.emit("response.created", json!({ "response": response }));
        em.emit("response.in_progress", json!({ "response": response }));
    }

    let delta = choice.get("delta").unwrap_or(&Value::Null);
    em.reasoning(&extract_reasoning_text(delta));
    if let Some(content) = delta.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        em.content(content);
    }
    let calls = delta.get("tool_calls").and_then(Value::as_array).filter(|c| !c.is_empty());
    if let Some(calls) = calls {
        em.close_reasoning();
        em.close_message();
        for call in calls {
            em.tool_call(call);
        }
    }

    if choice.get("finish_reason").and_then(Value::as_str).is_some_and(|r| !r.is_empty()) {
        em.close_all();
        em.st.finish_seen = true;
        // Usage bisa datang di chunk penutup; tunggu sampai itu atau akhir stream.
        if em.st.usage.is_some() {
            em.complete();
        }
    }
    (!em.out.is_empty()).then_some(em.out)
}

/// Usage Responses → usage chat.
pub fn responses_usage_to_openai(usage: &Value) -> Value {
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| usage.pointer(k).and_then(Value::as_u64).filter(|n| *n > 0))
            .unwrap_or(0)
    };
    let input = pick(&["/input_tokens", "/prompt_tokens"]);
    let output = pick(&["/output_tokens", "/completion_tokens"]);
    let cached = pick(&["/input_tokens_details/cached_tokens", "/cache_read_input_tokens"]);
    let reasoning = pick(&["/output_tokens_details/reasoning_tokens"]);
    let mut out = json!({
        "prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output,
    });
    if cached > 0 {
        out["prompt_tokens_details"] = json!({ "cached_tokens": cached });
    }
    if reasoning > 0 {
        out["completion_tokens_details"] = json!({ "reasoning_tokens": reasoning });
    }
    out
}

/// Satu event Responses → chunk OpenAI. `Value::Null` = akhir stream.
pub fn responses_to_openai_frame(state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
    let now_ms = state.now_ms;
    let model = state.model.clone().unwrap_or_else(|| "unknown".into());
    let st = &mut state.from_responses;
    if st.finished {
        return None;
    }
    if frame.is_null() && !st.started {
        return None;
    }

    let mut out = Vec::new();
    if !st.started {
        st.started = true;
        st.chat_id = frame
            .pointer("/response/id")
            .and_then(Value::as_str)
            .map(|id| format!("chatcmpl-{}", id.strip_prefix("resp_").unwrap_or(id)))
            .unwrap_or_else(|| format!("chatcmpl-{now_ms}"));
        let meta = json!({ "id": st.chat_id, "created": now_ms / 1000, "model": model });
        out.push(build_chunk(&meta, json!({ "role": "assistant" }), None));
    }
    let meta = json!({ "id": st.chat_id, "created": now_ms / 1000, "model": model });
    let str_at = |value: &Value, path: &str| -> String {
        value.pointer(path).and_then(Value::as_str).unwrap_or("").to_string()
    };
    let finish = |st: &mut FromResponsesState, reason: &str| {
        st.finished = true;
        let mut chunk = build_chunk(&meta, json!({}), Some(reason));
        if let Some(usage) = &st.usage {
            chunk["usage"] = usage.clone();
        }
        chunk
    };
    let default_reason = |st: &FromResponsesState| if st.next_tool > 0 { "tool_calls" } else { "stop" };

    if frame.is_null() {
        let reason = default_reason(st);
        out.push(finish(st, reason));
        return Some(out);
    }

    let event = frame.get("type").and_then(Value::as_str).unwrap_or("");
    let item_type = str_at(frame, "/item/type");
    let is_tool = matches!(item_type.as_str(), "function_call" | "custom_tool_call");
    let known = |st: &FromResponsesState, key: &str| {
        st.tool_index.get(key).copied().unwrap_or(st.next_tool.saturating_sub(1))
    };

    match event {
        "response.output_text.delta" | "response.refusal.delta" => {
            let text = str_at(frame, "/delta");
            if !text.is_empty() {
                out.push(build_chunk(&meta, json!({ "content": text }), None));
            }
        }
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            let text = str_at(frame, "/delta");
            if !text.is_empty() {
                out.push(build_chunk(&meta, reasoning_delta(&text, false), None));
            }
        }
        "response.output_item.added" if is_tool => {
            let mut call_id = str_at(frame, "/item/call_id");
            if call_id.is_empty() {
                call_id = format!("call_{}_{now_ms}", st.next_tool);
            }
            let item_id = str_at(frame, "/item/id");
            let key = if item_id.is_empty() { call_id.clone() } else { item_id };
            let index = match st.tool_index.get(&key) {
                Some(index) => *index,
                None => {
                    let index = st.next_tool;
                    st.next_tool += 1;
                    st.tool_index.insert(key, index);
                    index
                }
            };
            let name = str_at(frame, "/item/name");
            out.push(build_chunk(&meta, json!({ "tool_calls": [{
                "index": index, "id": call_id, "type": "function",
                "function": { "name": name, "arguments": "" },
            }] }), None));
        }
        "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
            let args = str_at(frame, "/delta");
            if !args.is_empty() {
                let index = known(st, &str_at(frame, "/item_id"));
                st.args_sent.insert(index);
                out.push(build_chunk(&meta, json!({ "tool_calls": [{ "index": index, "function": { "arguments": args } }] }), None));
            }
        }
        "response.output_item.done" if is_tool => {
            // Sebagian upstream hanya mengirim argumen lengkap di sini, tanpa delta.
            let args = Some(str_at(frame, "/item/arguments"))
                .filter(|a| !a.is_empty())
                .unwrap_or_else(|| str_at(frame, "/item/input"));
            let index = known(st, &str_at(frame, "/item/id"));
            if !args.is_empty() && st.args_sent.insert(index) {
                out.push(build_chunk(&meta, json!({ "tool_calls": [{ "index": index, "function": { "arguments": args } }] }), None));
            }
        }
        "response.completed" | "response.done" | "response.incomplete" => {
            if let Some(usage) = frame.pointer("/response/usage").filter(|u| u.is_object()) {
                st.usage = Some(responses_usage_to_openai(usage));
            }
            let reason = match frame.pointer("/response/incomplete_details/reason").and_then(Value::as_str) {
                Some("max_output_tokens") => "length",
                Some("content_filter") => "content_filter",
                _ => default_reason(st),
            };
            out.push(finish(st, reason));
        }
        _ => {}
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(delta: Value, finish: Option<&str>) -> Value {
        json!({ "id": "chatcmpl-1", "model": "m", "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
    }

    fn to_responses(custom: &[&str], chunks: &[Value]) -> Vec<Value> {
        let mut state = StreamState {
            now_ms: 5000,
            custom_tool_names: custom.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let mut out = Vec::new();
        for c in chunks.iter().chain([&Value::Null]) {
            out.extend(openai_to_responses_frame(&mut state, c).unwrap_or_default());
        }
        for (i, event) in out.iter().enumerate() {
            assert_eq!(event["data"]["sequence_number"], json!(i + 1));
            assert_eq!(event["data"]["type"], event["event"]);
        }
        out
    }

    fn events(out: &[Value]) -> Vec<&str> {
        out.iter().map(|e| e["event"].as_str().unwrap()).collect()
    }

    #[test]
    fn text_then_tool_gets_unique_output_indexes_and_trailer_usage() {
        let out = to_responses(&[], &[
            chunk(json!({ "role": "assistant", "content": "Hi" }), None),
            chunk(json!({ "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "shell", "arguments": "" } }] }), None),
            chunk(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "{\"a\":1}" } }] }), None),
            chunk(json!({}), Some("tool_calls")),
            json!({ "choices": [], "usage": { "prompt_tokens": 7, "completion_tokens": 3 } }),
        ]);
        assert_eq!(events(&out), [
            "response.created", "response.in_progress",
            "response.output_item.added", "response.content_part.added", "response.output_text.delta",
            "response.output_text.done", "response.content_part.done", "response.output_item.done",
            "response.output_item.added", "response.function_call_arguments.delta",
            "response.function_call_arguments.done", "response.output_item.done",
            "response.completed",
        ]);
        let response = &out.last().unwrap()["data"]["response"];
        assert_eq!(response["output"].as_array().unwrap().len(), 2);
        assert_eq!(response["output"][0]["content"][0]["text"], "Hi");
        assert_eq!(response["output"][1]["call_id"], "c1");
        assert_eq!(response["output"][1]["arguments"], "{\"a\":1}");
        assert_eq!(response["usage"]["total_tokens"], 10);
    }

    #[test]
    fn custom_tool_input_is_unwrapped() {
        let out = to_responses(&["apply_patch"], &[
            chunk(json!({ "tool_calls": [{ "index": 0, "id": "c1" }] }), None),
            chunk(json!({ "tool_calls": [{ "index": 0, "function": { "name": "apply_patch", "arguments": "{\"input\":" } }] }), None),
            chunk(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "\"*** Begin\"}" } }] }), Some("tool_calls")),
        ]);
        let item = &out.last().unwrap()["data"]["response"]["output"][0];
        assert_eq!(item["type"], "custom_tool_call");
        assert_eq!(item["input"], "*** Begin");
        assert!(!events(&out).contains(&"response.function_call_arguments.delta"));
    }

    #[test]
    fn think_tags_become_reasoning_items() {
        let out = to_responses(&[], &[
            chunk(json!({ "content": "<think>plan" }), None),
            chunk(json!({ "content": " more</think>Answer" }), None),
            chunk(json!({}), Some("stop")),
        ]);
        let output = &out.last().unwrap()["data"]["response"]["output"];
        assert_eq!(output[0]["summary"][0]["text"], "plan more");
        assert_eq!(output[1]["content"][0]["text"], "Answer");
    }

    fn from_responses(frames: &[Value]) -> Vec<Value> {
        let mut state = StreamState { now_ms: 5000, model: Some("m".into()), ..Default::default() };
        let mut out = Vec::new();
        for f in frames.iter().chain([&Value::Null]) {
            out.extend(responses_to_openai_frame(&mut state, f).unwrap_or_default());
        }
        out
    }

    #[test]
    fn parallel_calls_are_routed_by_item_id() {
        let added = |id: &str, call: &str| json!({ "type": "response.output_item.added", "item": { "type": "function_call", "id": id, "call_id": call, "name": call } });
        let args = |id: &str, delta: &str| json!({ "type": "response.function_call_arguments.delta", "item_id": id, "delta": delta });
        let out = from_responses(&[
            json!({ "type": "response.created", "response": { "id": "resp_9" } }),
            added("fc_a", "a"), added("fc_b", "b"),
            args("fc_a", "1"), args("fc_b", "2"),
            json!({ "type": "response.output_item.done", "item": { "type": "function_call", "id": "fc_a", "arguments": "1" } }),
            json!({ "type": "response.completed", "response": { "usage": { "input_tokens": 4, "output_tokens": 2, "input_tokens_details": { "cached_tokens": 3 } } } }),
        ]);
        let calls: Vec<_> = out.iter().filter_map(|c| c.pointer("/choices/0/delta/tool_calls/0")).collect();
        assert_eq!(calls.len(), 4);
        assert_eq!((calls[2]["index"].as_u64(), calls[2]["function"]["arguments"].as_str()), (Some(0), Some("1")));
        assert_eq!((calls[3]["index"].as_u64(), calls[3]["function"]["arguments"].as_str()), (Some(1), Some("2")));
        let last = out.last().unwrap();
        assert_eq!(last["id"], "chatcmpl-9");
        assert_eq!(last["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(last["usage"]["prompt_tokens_details"]["cached_tokens"], 3);
    }

    #[test]
    fn arguments_only_in_done_event_are_still_sent() {
        let out = from_responses(&[
            json!({ "type": "response.output_item.added", "item": { "type": "custom_tool_call", "id": "ctc", "call_id": "c", "name": "p" } }),
            json!({ "type": "response.output_item.done", "item": { "type": "custom_tool_call", "id": "ctc", "input": "raw" } }),
        ]);
        assert!(out.iter().any(|c| c.pointer("/choices/0/delta/tool_calls/0/function/arguments") == Some(&json!("raw"))));
        assert_eq!(out.last().unwrap()["choices"][0]["finish_reason"], "tool_calls");
    }

    #[test]
    fn incomplete_response_maps_to_length() {
        let out = from_responses(&[json!({ "type": "response.incomplete", "response": { "incomplete_details": { "reason": "max_output_tokens" } } })]);
        assert_eq!(out.last().unwrap()["choices"][0]["finish_reason"], "length");
    }
}
