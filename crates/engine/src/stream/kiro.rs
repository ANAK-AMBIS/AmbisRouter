//! Jawaban Kiro: bingkai biner AWS EventStream → potongan SSE berbentuk OpenAI
//! (`executors/kiro.js` dan `utils/awsEventStream.js`).
//!
//! Berbeda dari 9router, teks langsung diteruskan, tidak ditahan sampai jawaban selesai. Akibatnya
//! jawaban yang rusak di tengah dilaporkan sebagai error, bukan diam-diam diminta ulang.

use serde_json::{json, Map, Value};

use crate::capabilities::get_capabilities_for_model;

const MAX_FRAME: usize = 16 * 1024 * 1024;
const MAX_HEADERS: usize = 128 * 1024;
const MAX_TOOL_BYTES: usize = 16 * 1024 * 1024;

struct Tool {
    id: String,
    name: String,
    /// Potongan teks JSON, atau objek utuh yang menggantikan sebelumnya.
    input: String,
}

pub struct KiroStream {
    buffer: Vec<u8>,
    model: String,
    id: String,
    created: u64,
    context_window: f64,
    started: bool,
    has_output: bool,
    has_reasoning: bool,
    in_thinking: bool,
    tools: Vec<Tool>,
    tool_bytes: usize,
    stop: Option<String>,
    output_len: usize,
    context_used: Option<f64>,
    usage: Map<String, Value>,
    finished: bool,
}

/// Bingkai satu pesan: header bernilai teks dan isi JSON-nya.
struct Event {
    headers: Vec<(String, String)>,
    payload: Value,
}

impl Event {
    fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(key, _)| key == name).map_or("", |(_, value)| value)
    }
}

impl KiroStream {
    pub fn new(model: &str) -> Self {
        let now = super::now_unix_ms();
        Self {
            buffer: Vec::new(),
            model: model.to_string(),
            id: format!("chatcmpl-{now}"),
            created: (now / 1000) as u64,
            context_window: get_capabilities_for_model("kiro", model).context_window as f64,
            started: false,
            has_output: false,
            has_reasoning: false,
            in_thinking: false,
            tools: Vec::new(),
            tool_bytes: 0,
            stop: None,
            output_len: 0,
            context_used: None,
            usage: Map::new(),
            finished: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Option<String> {
        if self.finished {
            return None;
        }
        self.buffer.extend_from_slice(bytes);
        let mut out = String::new();
        let mut at = 0;
        while !self.finished {
            match frame_length(&self.buffer[at..]) {
                Ok(Some(length)) if self.buffer.len() - at >= length => {
                    let event = parse_frame(&self.buffer[at..at + length]);
                    at += length;
                    match event {
                        Ok(event) => self.event(event, &mut out),
                        Err(message) => self.fail(502, message, &mut out),
                    }
                }
                Ok(_) => break,
                Err(message) => self.fail(502, message, &mut out),
            }
        }
        self.buffer.drain(..at);
        (!out.is_empty()).then_some(out)
    }

    pub fn finish(&mut self) -> Option<String> {
        if self.finished {
            return None;
        }
        let mut out = String::new();
        self.close(&mut out);
        Some(out)
    }

    fn chunk(&mut self, mut delta: Value, finish: Option<&str>, out: &mut String) {
        if !self.started && finish.is_none() {
            delta["role"] = json!("assistant");
            self.started = true;
        }
        let mut chunk = json!({
            "id": self.id, "object": "chat.completion.chunk", "created": self.created, "model": self.model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        });
        if finish.is_some() && !self.usage.is_empty() {
            chunk["usage"] = Value::Object(self.usage.clone());
        }
        out.push_str(&format!("data: {chunk}\n\n"));
    }

    fn text(&mut self, content: &str, out: &mut String) {
        if !content.is_empty() {
            self.has_output = true;
            self.output_len += content.len();
            self.chunk(json!({ "content": content }), None, out);
        }
    }

    fn fail(&mut self, status: u16, message: impl std::fmt::Display, out: &mut String) {
        self.finished = true;
        let error = json!({ "error": { "message": message.to_string(), "type": "upstream_error", "code": status } });
        out.push_str(&format!("data: {error}\n\n"));
    }

    fn event(&mut self, event: Event, out: &mut String) {
        if matches!(event.header(":message-type"), "error" | "exception") {
            let kind = [":exception-type", ":error-code"].map(|name| event.header(name)).concat();
            let kind = kind.to_ascii_lowercase();
            // Kiro sudah menjawab 200; jenis error-nya hanya ada di sini.
            let status = if kind.contains("throttl") || kind.contains("quota") {
                429
            } else if kind.contains("accessdenied") || kind.contains("expiredtoken") {
                403
            } else if kind.contains("validation") {
                400
            } else {
                502
            };
            let message = event.payload["message"].as_str().or_else(|| event.payload["Message"].as_str());
            return self.fail(status, message.unwrap_or("Kiro melaporkan error di tengah jawaban"), out);
        }
        // Sebagian isi dibungkus lagi dengan nama event-nya.
        let kind = event.header(":event-type").to_string();
        let body = event.payload.get(&kind).unwrap_or(&event.payload);
        match kind.as_str() {
            "assistantResponseEvent" => {
                let content = self.without_thinking(body["content"].as_str().unwrap_or(""));
                self.text(&content, out);
            }
            "codeEvent" => self.text(body["content"].as_str().unwrap_or(""), out),
            "reasoningContentEvent" => {
                let text = body.as_str().or(body["text"].as_str()).or(body["content"].as_str()).unwrap_or("");
                if !text.is_empty() {
                    (self.has_output, self.has_reasoning) = (true, true);
                    self.output_len += text.len();
                    self.chunk(json!({ "reasoning_content": text }), None, out);
                }
            }
            "toolUseEvent" => {
                for part in body.as_array().unwrap_or(&vec![body.clone()]) {
                    self.tool_part(part);
                }
                if self.tool_bytes > MAX_TOOL_BYTES {
                    self.fail(502, "Panggilan alat dari Kiro terlalu besar", out);
                }
            }
            "messageStopEvent" => {
                let default = if self.tools.is_empty() { "end_turn" } else { "tool_use" };
                self.stopped(stop_reason(body).unwrap_or_else(|| default.into()));
            }
            "metadataEvent" | "MetadataEvent" => {
                let meta = event.payload.get("metadataEvent").or(event.payload.get("metadata")).unwrap_or(body);
                if let Some(reason) = stop_reason(meta) {
                    self.stopped(reason);
                }
            }
            "contextUsageEvent" => self.context_used = body["contextUsagePercentage"].as_f64(),
            "metricsEvent" => {
                let count = |keys: [&str; 2]| keys.iter().find_map(|k| body[*k].as_u64()).unwrap_or(0);
                let (input, output) = (count(["inputTokens", ""]), count(["outputTokens", ""]));
                if input + output > 0 {
                    self.usage.insert("prompt_tokens".into(), json!(input));
                    self.usage.insert("completion_tokens".into(), json!(output));
                    self.usage.insert("total_tokens".into(), json!(input + output));
                    for (name, keys) in [
                        ("cache_read_input_tokens", ["cacheReadInputTokens", "cache_read_input_tokens"]),
                        ("cache_creation_input_tokens", ["cacheCreationInputTokens", "cache_creation_input_tokens"]),
                    ] {
                        if count(keys) > 0 {
                            self.usage.insert(name.into(), json!(count(keys)));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Alasan berhenti yang lebih serius menang atas "selesai" biasa.
    fn stopped(&mut self, reason: String) {
        let normal = |r: &str| matches!(r, "end_turn" | "tool_use");
        if self.stop.as_deref().is_none_or(normal) {
            self.stop = Some(reason);
        }
    }

    /// Buang `<thinking>…</thinking>` dari teks; pemikirannya datang di event tersendiri.
    fn without_thinking(&mut self, content: &str) -> String {
        let mut rest = content;
        let mut out = String::new();
        loop {
            if self.in_thinking {
                let Some(end) = rest.find("</thinking>") else { return out };
                self.in_thinking = false;
                rest = &rest[end + "</thinking>".len()..];
                rest = rest.strip_prefix('\n').unwrap_or(rest);
            }
            let Some(start) = rest.find("<thinking>") else {
                out.push_str(rest);
                return out;
            };
            out.push_str(&rest[..start]);
            rest = &rest[start + "<thinking>".len()..];
            self.in_thinking = true;
        }
    }

    fn tool_part(&mut self, part: &Value) {
        let name = part["name"].as_str().unwrap_or("").trim();
        if name.is_empty() {
            return;
        }
        let id = match part["toolUseId"].as_str().map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => id.to_string(),
            None => format!("call_{}_{}", self.created, self.tools.len() + 1),
        };
        let at = self.tools.iter().position(|tool| tool.id == id).unwrap_or_else(|| {
            self.tools.push(Tool { id, name: name.to_string(), input: String::new() });
            self.tools.len() - 1
        });
        let input = &mut self.tools[at].input;
        match &part["input"] {
            Value::String(text) => input.push_str(text),
            Value::Null => {}
            object => *input = object.to_string(),
        }
        self.tool_bytes = self.tools.iter().map(|tool| tool.input.len()).sum();
    }

    fn close(&mut self, out: &mut String) {
        if !self.buffer.is_empty() {
            return self.fail(502, "Jawaban Kiro terpotong", out);
        }
        let mut calls = 0;
        for tool in std::mem::take(&mut self.tools) {
            // Alat tanpa argumen dikirim tanpa isi.
            let input = if tool.input.trim().is_empty() { "{}" } else { &tool.input };
            let Ok(Value::Object(input)) = serde_json::from_str::<Value>(input) else { continue };
            let arguments = Value::Object(input).to_string();
            self.output_len += tool.name.len() + arguments.len();
            let call = json!({
                "index": calls, "id": tool.id, "type": "function",
                "function": { "name": tool.name, "arguments": arguments },
            });
            self.chunk(json!({ "tool_calls": [call] }), None, out);
            (self.has_output, calls) = (true, calls + 1);
        }
        let stop = self.stop.clone().unwrap_or_default();
        let truncated = matches!(stop.as_str(), "max_tokens" | "model_context_window_exceeded");
        let finish = match stop.as_str() {
            _ if calls > 0 => "tool_calls",
            _ if truncated && self.has_output => "length",
            "" if !self.has_output => return self.fail(502, "Kiro tidak mengirim jawaban", out),
            "" | "end_turn" => "stop",
            "tool_use" if self.has_output => "stop",
            "tool_use" => return self.fail(502, "Panggilan alat dari Kiro tidak lengkap", out),
            other => return self.fail(502, format!("Kiro berhenti sebelum selesai: {other}"), out),
        };
        if !self.usage.contains_key("prompt_tokens") {
            if let Some(percent) = self.context_used {
                // Kiro hanya melaporkan persentase konteks; angkanya taksiran.
                let input = (percent * self.context_window / 100.0) as u64;
                let output = (self.output_len / 4) as u64;
                self.usage.insert("prompt_tokens".into(), json!(input));
                self.usage.insert("completion_tokens".into(), json!(output));
                self.usage.insert("total_tokens".into(), json!(input + output));
            }
        }
        self.chunk(json!({}), Some(finish), out);
        out.push_str("data: [DONE]\n\n");
        self.finished = true;
    }
}

fn stop_reason(body: &Value) -> Option<String> {
    let raw = body["stopReason"].as_str().or(body["stop_reason"].as_str())?.trim();
    // `endTurn`, `END_TURN`, dan `end-turn` sama artinya.
    let mut reason = String::new();
    let mut previous_lower = false;
    for c in raw.chars() {
        if c.is_ascii_uppercase() && previous_lower {
            reason.push('_');
        }
        previous_lower = c.is_ascii_lowercase();
        reason.push(if c == '-' || c.is_whitespace() { '_' } else { c.to_ascii_lowercase() });
    }
    Some(match reason.as_str() {
        "" => return None,
        "endturn" | "stop" | "stop_sequence" => "end_turn".into(),
        "tooluse" | "tool_calls" => "tool_use".into(),
        "maxtokens" | "max_output_tokens" | "length" => "max_tokens".into(),
        _ => reason,
    })
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut value = i as u32;
        let mut bit = 0;
        while bit < 8 {
            value = (value >> 1) ^ if value & 1 == 1 { 0xedb8_8320 } else { 0 };
            bit += 1;
        }
        table[i] = value;
        i += 1;
    }
    table
};

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, byte| CRC_TABLE[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Panjang bingkai berikutnya, atau `None` kalau pembukanya belum lengkap.
fn frame_length(bytes: &[u8]) -> Result<Option<usize>, &'static str> {
    if bytes.len() < 12 {
        return Ok(None);
    }
    if u32_at(bytes, 8) != crc32(&bytes[..8]) {
        return Err("Bingkai jawaban Kiro rusak");
    }
    let (total, headers) = (u32_at(bytes, 0) as usize, u32_at(bytes, 4) as usize);
    if !(16..=MAX_FRAME).contains(&total) || headers > MAX_HEADERS || headers > total - 16 {
        return Err("Ukuran bingkai jawaban Kiro tidak masuk akal");
    }
    Ok(Some(total))
}

fn parse_frame(frame: &[u8]) -> Result<Event, &'static str> {
    const BROKEN: &str = "Bingkai jawaban Kiro rusak";
    let body = frame.len() - 4;
    if u32_at(frame, body) != crc32(&frame[..body]) {
        return Err(BROKEN);
    }
    let split = 12 + u32_at(frame, 4) as usize;
    let mut rest = &frame[12..split];
    let mut take = |count: usize| -> Result<&[u8], &'static str> {
        let (head, tail) = rest.split_at_checked(count).ok_or(BROKEN)?;
        rest = tail;
        Ok(head)
    };
    let mut headers = Vec::new();
    while let Ok(length) = take(1) {
        let name = String::from_utf8_lossy(take(length[0] as usize)?).into_owned();
        let size = match take(1)?[0] {
            0 | 1 => 0,
            2 => 1,
            3 => 2,
            4 => 4,
            5 | 8 => 8,
            6 => {
                let size = take(2)?;
                u16::from_be_bytes([size[0], size[1]]) as usize
            }
            7 => {
                let size = take(2)?;
                let value = take(u16::from_be_bytes([size[0], size[1]]) as usize)?;
                headers.push((name, String::from_utf8_lossy(value).into_owned()));
                continue;
            }
            9 => 16,
            _ => return Err(BROKEN),
        };
        take(size)?;
    }
    let payload = &frame[split..body];
    let payload = if payload.iter().all(u8::is_ascii_whitespace) {
        Value::Null
    } else {
        serde_json::from_slice(payload).map_err(|_| "Isi jawaban Kiro bukan JSON")?
    };
    Ok(Event { headers, payload })
}

/// Satu bingkai dengan header teks; dipakai provider tiruan di test.
pub fn encode_frame(headers: &[(&str, &str)], payload: &Value) -> Vec<u8> {
    let mut head = Vec::new();
    for (name, value) in headers {
        head.push(name.len() as u8);
        head.extend_from_slice(name.as_bytes());
        head.push(7);
        head.extend_from_slice(&(value.len() as u16).to_be_bytes());
        head.extend_from_slice(value.as_bytes());
    }
    let payload = payload.to_string();
    let mut frame = ((16 + head.len() + payload.len()) as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&(head.len() as u32).to_be_bytes());
    frame.extend_from_slice(&crc32(&frame).to_be_bytes());
    frame.extend_from_slice(&head);
    frame.extend_from_slice(payload.as_bytes());
    frame.extend_from_slice(&crc32(&frame).to_be_bytes());
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, payload: Value) -> Vec<u8> {
        encode_frame(&[(":message-type", "event"), (":event-type", kind)], &payload)
    }

    /// Semua potongan JSON dari jawaban yang datang `size` byte sekali kirim.
    fn read(bytes: &[u8], size: usize) -> Vec<Value> {
        let mut stream = KiroStream::new("claude-sonnet-4.5");
        let mut text = String::new();
        for part in bytes.chunks(size) {
            text.extend(stream.feed(part));
        }
        text.extend(stream.finish());
        text.lines().filter_map(|l| serde_json::from_str(l.strip_prefix("data: ")?).ok()).collect()
    }

    fn joined(chunks: &[Value], field: &str) -> String {
        chunks.iter().filter_map(|c| c["choices"][0]["delta"][field].as_str()).collect()
    }

    #[test]
    fn crc_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn text_reasoning_tools_and_usage_survive_any_split() {
        let bytes = [
            event("reasoningContentEvent", json!({ "text": "hmm" })),
            event("assistantResponseEvent", json!({ "content": "<thinking>rahasia" })),
            event("assistantResponseEvent", json!({ "content": "x</thinking>\nHalo é" })),
            event("toolUseEvent", json!({ "name": "ls", "toolUseId": "t1", "input": "{\"a\":" })),
            event("toolUseEvent", json!({ "name": "ls", "toolUseId": "t1", "input": "1}", "stop": true })),
            event("toolUseEvent", json!({ "name": "pwd", "toolUseId": "t2" })),
            event("metricsEvent", json!({ "metricsEvent": { "inputTokens": 10, "outputTokens": 4, "cacheReadInputTokens": 6 } })),
            event("messageStopEvent", json!({ "stopReason": "toolUse" })),
        ]
        .concat();
        for size in [1, 7, bytes.len()] {
            let chunks = read(&bytes, size);
            assert_eq!(joined(&chunks, "content"), "Halo é");
            assert_eq!(joined(&chunks, "reasoning_content"), "hmm");
            assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
            let calls: Vec<_> =
                chunks.iter().filter_map(|c| c["choices"][0]["delta"]["tool_calls"].as_array()).flatten().collect();
            assert_eq!(calls[0]["function"], json!({ "name": "ls", "arguments": "{\"a\":1}" }));
            assert_eq!((&calls[1]["index"], &calls[1]["function"]["arguments"]), (&json!(1), &json!("{}")));
            let last = chunks.last().unwrap();
            assert_eq!(last["choices"][0]["finish_reason"], "tool_calls");
            assert_eq!(last["usage"]["cache_read_input_tokens"], 6);
        }
    }

    #[test]
    fn a_limit_reported_inside_the_stream_keeps_its_status() {
        let bytes = encode_frame(
            &[(":message-type", "exception"), (":exception-type", "ThrottlingException")],
            &json!({ "message": "pelan-pelan" }),
        );
        let chunks = read(&bytes, 5);
        assert_eq!(chunks.len(), 1);
        assert_eq!((&chunks[0]["error"]["code"], &chunks[0]["error"]["message"]), (&json!(429), &json!("pelan-pelan")));
    }

    #[test]
    fn broken_cut_or_empty_answers_are_errors() {
        let good = event("assistantResponseEvent", json!({ "content": "Halo" }));
        let error = |bytes: &[u8]| read(bytes, 9).last().unwrap()["error"]["code"].clone();
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        assert_eq!(error(&flipped), 502);
        assert_eq!(error(&good[..good.len() - 3]), 502);
        assert_eq!(error(b"<html>Bad gateway</html>"), 502);
        assert_eq!(error(&event("meteringEvent", json!({}))), 502);
        assert_eq!(error(&event("metadataEvent", json!({ "stopReason": "CONTENT_FILTERED" }))), 502);
    }

    #[test]
    fn a_full_context_ends_as_length() {
        let bytes = [
            event("assistantResponseEvent", json!({ "content": "Halo" })),
            event("contextUsageEvent", json!({ "contextUsagePercentage": 50.0 })),
            event("metadataEvent", json!({ "metadata": { "stopReason": "MODEL_CONTEXT_WINDOW_EXCEEDED" } })),
        ]
        .concat();
        let chunks = read(&bytes, 64);
        let last = chunks.last().unwrap();
        assert_eq!(last["choices"][0]["finish_reason"], "length");
        assert!(last["usage"]["prompt_tokens"].as_u64().unwrap() >= 100_000);
    }
}
