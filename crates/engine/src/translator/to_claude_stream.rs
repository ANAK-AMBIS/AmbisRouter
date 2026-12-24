//! Frame stream openai → claude (`open-sse/translator/response/openai-to-claude.js`).
//!
//! Beda yang disengaja dari referensi:
//! - Blok tool dikirim berurutan (start → delta → stop) alih-alih saling tumpang tindih.
//! - Argumen tool di-stream langsung; hanya `Read` yang ditahan sampai selesai karena
//!   parameternya perlu dirapikan.
//! - `message_delta` menunggu usage yang datang di chunk penutup (`choices: []`), jadi klien
//!   menerima angka asli, bukan taksiran.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::shared_stream::from_openai_finish;
use super::StreamState;

/// Prefiks nama tool lama; dibuang dari respons bila muncul.
const TOOL_PREFIX: &str = "proxy_";

#[derive(Debug, Default)]
struct Tool {
    id: Option<String>,
    name: String,
    /// Argumen yang belum dikirim ke klien.
    pending: String,
    block: Option<u64>,
    closed: bool,
}

/// State stream openai → claude.
#[derive(Debug, Default)]
pub struct ToClaudeState {
    started: bool,
    finished: bool,
    next_block: u64,
    text_block: Option<u64>,
    thinking_block: Option<u64>,
    tools: BTreeMap<u64, Tool>,
    open_tool: Option<u64>,
    stop_reason: Option<String>,
    usage: Option<Value>,
}

/// Teks biasa dari `content`: string, atau array bagian yang hanya diambil teksnya.
pub(crate) fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect()
        }
        _ => String::new(),
    }
}

/// Teks reasoning dari delta: `reasoning_content`, `reasoning`, atau `reasoning_details[]`.
pub(crate) fn extract_reasoning_text(delta: &Value) -> String {
    for key in ["reasoning_content", "reasoning"] {
        if let Some(text) = delta.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return text.to_string();
        }
    }
    let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) else {
        // Mistral menaruh potongan thinking di dalam `content`, terpisah dari teks biasa.
        return delta["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "thinking")
            .map(|part| content_text(&part["thinking"]))
            .collect();
    };
    details
        .iter()
        .filter_map(|d| {
            d.as_str()
                .or_else(|| d.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()))
                .or_else(|| d.get("content").and_then(Value::as_str))
        })
        .collect()
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn valid_pdf_pages(path: Option<&Value>, pages: &Value) -> bool {
    let is_pdf = path
        .and_then(Value::as_str)
        .is_some_and(|p| p.to_lowercase().ends_with(".pdf"));
    is_pdf
        && pages.as_str().is_some_and(|p| match p.split_once('-') {
            Some((a, b)) => is_digits(a) && is_digits(b),
            None => is_digits(p),
        })
}

/// `sanitizeReadArgs`: model non-Anthropic sering mengirim parameter `Read` yang ditolak
/// Claude Code (angka sebagai string, limit terlalu besar, `pages` untuk file non-PDF).
fn sanitize_read_args(raw: &str) -> String {
    let Ok(Value::Object(mut args)) = serde_json::from_str::<Value>(raw) else {
        return raw.to_string();
    };
    for key in ["limit", "offset"] {
        let parsed = args
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| is_digits(s.strip_prefix('-').filter(|_| key == "offset").unwrap_or(s)))
            .and_then(|s| s.parse::<i64>().ok());
        if let Some(n) = parsed {
            args.insert(key.into(), json!(n));
        }
    }
    if let Some(limit) = args.get("limit").and_then(Value::as_f64) {
        if limit > 2000.0 {
            args.insert("limit".into(), json!(2000));
        } else if limit < 1.0 {
            args.remove("limit");
        }
    }
    if args.get("offset").and_then(Value::as_f64).is_some_and(|o| o < 0.0) {
        args.insert("offset".into(), json!(0));
    }
    let bad_pages = args
        .get("pages")
        .is_some_and(|pages| !valid_pdf_pages(args.get("file_path"), pages));
    if bad_pages {
        args.remove("pages");
    }
    Value::Object(args).to_string()
}

/// Usage OpenAI → usage Claude: `prompt_tokens` OpenAI sudah termasuk cache, Claude tidak.
pub fn openai_usage_to_claude(usage: &Value) -> Value {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let details = &usage["prompt_tokens_details"];
    let read = n(&details["cached_tokens"]).max(n(&usage["prompt_cache_hit_tokens"]));
    let created = n(&details["cache_creation_tokens"]);
    let mut out = json!({
        "input_tokens": n(&usage["prompt_tokens"]).saturating_sub(read + created),
        "output_tokens": n(&usage["completion_tokens"]),
    });
    if read > 0 {
        out["cache_read_input_tokens"] = json!(read);
    }
    if created > 0 {
        out["cache_creation_input_tokens"] = json!(created);
    }
    out
}

fn has_tokens(usage: &Value) -> bool {
    ["prompt_tokens", "completion_tokens", "total_tokens"]
        .iter()
        .any(|k| usage[*k].as_u64().unwrap_or(0) > 0)
}

impl ToClaudeState {
    fn start_block(&mut self, block: Value, out: &mut Vec<Value>) -> u64 {
        let index = self.next_block;
        self.next_block += 1;
        out.push(json!({ "type": "content_block_start", "index": index, "content_block": block }));
        index
    }

    fn close_text(&mut self, out: &mut Vec<Value>) {
        for block in [self.thinking_block.take(), self.text_block.take()].into_iter().flatten() {
            out.push(json!({ "type": "content_block_stop", "index": block }));
        }
    }

    fn close_tool(&mut self, out: &mut Vec<Value>) {
        let Some(tool) = self.open_tool.take().and_then(|i| self.tools.get_mut(&i)) else {
            return;
        };
        let args = std::mem::take(&mut tool.pending);
        let args = if tool.name == "Read" { sanitize_read_args(&args) } else { args };
        if !args.is_empty() {
            out.push(json!({
                "type": "content_block_delta", "index": tool.block,
                "delta": { "type": "input_json_delta", "partial_json": args },
            }));
        }
        out.push(json!({ "type": "content_block_stop", "index": tool.block }));
        tool.closed = true;
    }

    fn open_tool(&mut self, index: u64, now_ms: u64, out: &mut Vec<Value>) {
        self.close_text(out);
        self.close_tool(out);
        let Some(tool) = self.tools.get(&index) else { return };
        let id = tool.id.clone().unwrap_or_else(|| format!("call_{index}_{now_ms}"));
        let block = json!({ "type": "tool_use", "id": id, "name": tool.name, "input": {} });
        let block_index = self.start_block(block, out);
        if let Some(tool) = self.tools.get_mut(&index) {
            tool.block = Some(block_index);
        }
        self.open_tool = Some(index);
    }

    /// Kirim argumen yang sudah terkumpul untuk tool yang sedang terbuka (selain `Read`).
    fn stream_open_tool(&mut self, out: &mut Vec<Value>) {
        let Some(tool) = self.open_tool.and_then(|i| self.tools.get_mut(&i)) else { return };
        if tool.name == "Read" || tool.pending.is_empty() {
            return;
        }
        let args = std::mem::take(&mut tool.pending);
        out.push(json!({
            "type": "content_block_delta", "index": tool.block,
            "delta": { "type": "input_json_delta", "partial_json": args },
        }));
    }

    fn close_all(&mut self, now_ms: u64, out: &mut Vec<Value>) {
        self.close_text(out);
        self.close_tool(out);
        let waiting: Vec<u64> = self
            .tools
            .iter()
            .filter(|(_, t)| !t.closed && !t.name.is_empty())
            .map(|(i, _)| *i)
            .collect();
        for index in waiting {
            self.open_tool(index, now_ms, out);
            self.close_tool(out);
        }
    }

    fn complete(&mut self, out: &mut Vec<Value>) {
        if self.finished {
            return;
        }
        self.finished = true;
        out.push(json!({
            "type": "message_delta",
            "delta": { "stop_reason": self.stop_reason.clone().unwrap_or_else(|| "end_turn".into()), "stop_sequence": null },
            "usage": self.usage.clone().unwrap_or_else(|| json!({ "input_tokens": 0, "output_tokens": 0 })),
        }));
        out.push(json!({ "type": "message_stop" }));
    }
}

/// Satu chunk OpenAI → event Claude. `Value::Null` = akhir stream.
pub fn openai_to_claude_frame(state: &mut StreamState, chunk: &Value) -> Option<Vec<Value>> {
    let now_ms = state.now_ms;
    let st = &mut state.to_claude;
    let mut out = Vec::new();

    if chunk.is_null() {
        if st.started && !st.finished {
            st.close_all(now_ms, &mut out);
            if st.stop_reason.is_none() && !st.tools.is_empty() {
                st.stop_reason = Some("tool_use".into());
            }
            st.complete(&mut out);
        }
        return (!out.is_empty()).then_some(out);
    }

    if let Some(usage) = chunk.get("usage").filter(|u| u.is_object() && has_tokens(u)) {
        st.usage = Some(openai_usage_to_claude(usage));
    }

    let Some(choice) = chunk.pointer("/choices/0") else {
        // Chunk penutup berisi usage saja.
        if st.stop_reason.is_some() && st.usage.is_some() {
            st.complete(&mut out);
        }
        return (!out.is_empty()).then_some(out);
    };
    if st.finished {
        return None;
    }
    let delta = choice.get("delta").unwrap_or(&Value::Null);

    if !st.started {
        st.started = true;
        let id = chunk
            .get("id")
            .and_then(Value::as_str)
            .map(|id| id.replacen("chatcmpl-", "", 1))
            .filter(|id| id.len() >= 8)
            .unwrap_or_else(|| format!("msg_{now_ms}"));
        let model = chunk
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .or(state.model.as_deref())
            .unwrap_or("unknown");
        out.push(json!({
            "type": "message_start",
            "message": {
                "id": id, "type": "message", "role": "assistant", "model": model,
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": { "input_tokens": 0, "output_tokens": 0 },
            }
        }));
    }

    let reasoning = extract_reasoning_text(delta);
    if !reasoning.is_empty() {
        st.close_tool(&mut out);
        if st.thinking_block.is_none() {
            st.close_text(&mut out);
            let index = st.start_block(json!({ "type": "thinking", "thinking": "" }), &mut out);
            st.thinking_block = Some(index);
        }
        out.push(json!({
            "type": "content_block_delta", "index": st.thinking_block,
            "delta": { "type": "thinking_delta", "thinking": reasoning },
        }));
    }

    let text = content_text(&delta["content"]);
    if !text.is_empty() {
        st.close_tool(&mut out);
        if st.text_block.is_none() {
            st.close_text(&mut out);
            let index = st.start_block(json!({ "type": "text", "text": "" }), &mut out);
            st.text_block = Some(index);
        }
        out.push(json!({
            "type": "content_block_delta", "index": st.text_block,
            "delta": { "type": "text_delta", "text": text },
        }));
    }

    for call in delta.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
        let tool = st.tools.entry(index).or_default();
        if tool.id.is_none() {
            tool.id = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        }
        let function = call.get("function").unwrap_or(&Value::Null);
        if tool.name.is_empty() {
            if let Some(name) = function.get("name").and_then(Value::as_str) {
                let name = name.strip_prefix(TOOL_PREFIX).unwrap_or(name);
                tool.name = state.tool_name_map.get(name).cloned().unwrap_or_else(|| name.to_string());
            }
        }
        match function.get("arguments") {
            Some(Value::String(args)) => tool.pending.push_str(args),
            // Beberapa provider mengirim argumen sebagai objek utuh.
            Some(args @ Value::Object(_)) => tool.pending.push_str(&args.to_string()),
            _ => {}
        }
        let ready = tool.block.is_none() && tool.id.is_some() && !tool.name.is_empty();
        if ready && st.open_tool.is_none() {
            st.open_tool(index, now_ms, &mut out);
        }
    }
    st.stream_open_tool(&mut out);

    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        st.close_all(now_ms, &mut out);
        let mut stop = from_openai_finish(reason, "claude");
        // Sebagian provider menulis "stop" walau baru saja memanggil tool.
        if stop == "end_turn" && !st.tools.is_empty() {
            stop = "tool_use".into();
        }
        st.stop_reason = Some(stop);
        if st.usage.is_some() {
            st.complete(&mut out);
        }
    }

    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[Value]) -> Vec<Value> {
        let mut state = StreamState { now_ms: 1, ..Default::default() };
        let mut out = Vec::new();
        for chunk in chunks.iter().chain([&Value::Null]) {
            out.extend(openai_to_claude_frame(&mut state, chunk).unwrap_or_default());
        }
        out
    }

    fn delta(delta: Value) -> Value {
        json!({ "id": "chatcmpl-abcdefgh", "model": "m", "choices": [{ "index": 0, "delta": delta, "finish_reason": null }] })
    }

    fn finish(reason: &str) -> Value {
        json!({ "id": "chatcmpl-abcdefgh", "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] })
    }

    fn types(events: &[Value]) -> Vec<&str> {
        events.iter().map(|e| e["type"].as_str().unwrap()).collect()
    }

    /// Setiap blok harus dibuka, diisi, lalu ditutup sebelum blok berikutnya, dengan index naik.
    fn assert_well_formed(events: &[Value]) {
        let mut open: Option<u64> = None;
        let mut next = 0;
        for event in events {
            let index = event["index"].as_u64();
            match event["type"].as_str().unwrap() {
                "content_block_start" => {
                    assert!(open.is_none(), "blok tumpang tindih: {events:#?}");
                    assert_eq!(index, Some(next));
                    open = index;
                    next += 1;
                }
                "content_block_delta" => assert_eq!(index, open),
                "content_block_stop" => {
                    assert_eq!(index, open);
                    open = None;
                }
                "message_delta" | "message_stop" => assert!(open.is_none()),
                _ => {}
            }
        }
        assert!(open.is_none());
    }

    #[test]
    fn thinking_text_and_usage_trailer() {
        let out = run(&[
            delta(json!({ "role": "assistant", "content": "" })),
            delta(json!({ "reasoning_content": "hmm" })),
            delta(json!({ "content": "Hi" })),
            finish("stop"),
            json!({ "choices": [], "usage": { "prompt_tokens": 100, "completion_tokens": 5, "prompt_tokens_details": { "cached_tokens": 40 } } }),
        ]);
        assert_well_formed(&out);
        assert_eq!(out[0]["message"]["id"], "abcdefgh");
        assert_eq!(
            types(&out),
            [
                "message_start", "content_block_start", "content_block_delta", "content_block_stop",
                "content_block_start", "content_block_delta", "content_block_stop",
                "message_delta", "message_stop"
            ]
        );
        let done = &out[7];
        assert_eq!(done["delta"]["stop_reason"], "end_turn");
        assert_eq!(done["usage"], json!({ "input_tokens": 60, "output_tokens": 5, "cache_read_input_tokens": 40 }));
    }

    #[test]
    fn finish_without_usage_completes_at_end_of_stream() {
        let out = run(&[delta(json!({ "content": "x" })), finish("length")]);
        assert_eq!(out[out.len() - 2]["delta"]["stop_reason"], "max_tokens");
        assert_eq!(out.last().unwrap()["type"], "message_stop");
    }

    #[test]
    fn interleaved_parallel_tools_become_sequential_blocks() {
        let call = |i: u64, id: Option<&str>, name: Option<&str>, args: &str| {
            delta(json!({ "tool_calls": [{ "index": i, "id": id, "function": { "name": name, "arguments": args } }] }))
        };
        let out = run(&[
            delta(json!({ "content": "ok" })),
            call(0, Some("c0"), Some("Bash"), ""),
            call(1, Some("c1"), Some("proxy_Grep"), "{\"p\":"),
            call(0, None, None, "{\"a\":1}"),
            call(1, None, None, "2}"),
            finish("stop"),
        ]);
        assert_well_formed(&out);
        let mut args: BTreeMap<u64, String> = BTreeMap::new();
        for event in &out {
            if let Some(json) = event["delta"]["partial_json"].as_str() {
                args.entry(event["index"].as_u64().unwrap()).or_default().push_str(json);
            }
        }
        assert_eq!(args[&1], "{\"a\":1}");
        assert_eq!(args[&2], "{\"p\":2}");
        let names: Vec<_> = out.iter().filter_map(|e| e["content_block"]["name"].as_str()).collect();
        assert_eq!(names, ["Bash", "Grep"]);
        assert_eq!(out[out.len() - 2]["delta"]["stop_reason"], "tool_use");
    }

    #[test]
    fn tool_without_id_still_reaches_client() {
        let out = run(&[
            delta(json!({ "tool_calls": [{ "index": 0, "function": { "name": "Bash", "arguments": "{}" } }] })),
            finish("tool_calls"),
        ]);
        assert_well_formed(&out);
        assert_eq!(out[1]["content_block"]["id"], "call_0_1");
    }

    #[test]
    fn read_arguments_are_sanitized() {
        let fixed = |raw: Value| serde_json::from_str::<Value>(&sanitize_read_args(&raw.to_string())).unwrap();
        assert_eq!(
            fixed(json!({ "file_path": "a.rs", "limit": "9000", "offset": "-5", "pages": "1-2" })),
            json!({ "file_path": "a.rs", "limit": 2000, "offset": 0 })
        );
        assert_eq!(
            fixed(json!({ "file_path": "a.PDF", "limit": 0, "pages": "1-2" })),
            json!({ "file_path": "a.PDF", "pages": "1-2" })
        );
        assert_eq!(sanitize_read_args("{broken"), "{broken");
    }
}
