//! RTK: memadatkan hasil tool (output git, ls, find, log, build, test) sebelum dikirim.
//!
//! Aturannya deterministik dan tidak bergantung pada posisi pesan, supaya hasil tool
//! yang sama selalu menghasilkan teks yang sama di setiap giliran (prompt cache aman).
//! Kalau hasilnya tidak lebih pendek, teks asli dipakai.

use ambis_engine::wire::Format;
use serde_json::Value;

/// Log di atas batas ini dipotong bagian tengahnya.
const MAX_LINES: usize = 300;
const HEAD_LINES: usize = 120;
const TAIL_LINES: usize = 80;
/// Baris penting (error, warning, ...) dari bagian tengah yang tetap disimpan.
const MAX_IMPORTANT_MIDDLE: usize = 60;
/// Baris progres beruntun minimal sebanyak ini baru diringkas.
const MIN_PROGRESS_RUN: usize = 4;
/// Baris identik beruntun minimal sebanyak ini baru diringkas.
const MIN_REPEAT_RUN: usize = 3;

const PROGRESS_WORDS: &[&str] = &[
    "Compiling", "Checking", "Downloading", "Downloaded", "Fetching", "Updating", "Installing",
    "Resolving", "Unpacking", "Building", "Fresh", "Locking", "Adding", "Removing", "Collecting",
];

const IMPORTANT_MARKERS: &[&str] = &[
    "error", "warn", "fail", "panic", "exception", "traceback", "fatal", "assert", "denied",
    "not found", "cannot", "can't", "unable", "refused", "timeout", "timed out", "-->",
];

/// Padatkan satu teks. `None` kalau terlalu pendek atau tidak bisa dipersingkat.
pub fn compress_text(text: &str, min_chars: usize) -> Option<String> {
    if text.len() < min_chars {
        return None;
    }
    let out = compress_lines(text);
    (out.len() < text.len()).then_some(out)
}

fn compress_lines(text: &str) -> String {
    let clean = strip_ansi(text);
    let lines: Vec<&str> = clean
        .split('\n')
        .map(|l| l.trim_end_matches('\r').trim_end())
        .filter(|l| !is_git_hint(l))
        .collect();
    let lines = collapse_progress(&lines);
    let lines = collapse_repeats(&lines);
    let lines = collapse_blank(&lines);
    let lines = truncate_middle(lines);
    lines.join("\n").trim_matches('\n').to_owned()
}

/// Buang escape sequence ANSI (warna, kursor): `ESC [ ... huruf` dan `ESC ] ... BEL`.
fn strip_ansi(text: &str) -> String {
    if !text.contains('\u{1b}') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '\u{7}' {
                        break;
                    }
                    if n == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Petunjuk `git status` seperti `(use "git add <file>..." to update ...)`.
fn is_git_hint(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("(use \"git ") && t.ends_with(')')
}

fn progress_word(line: &str) -> Option<&'static str> {
    let first = line.split_whitespace().next()?;
    PROGRESS_WORDS.iter().copied().find(|w| *w == first)
}

fn collapse_progress(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let Some(word) = progress_word(lines[i]) else {
            out.push(lines[i].to_owned());
            i += 1;
            continue;
        };
        let mut j = i + 1;
        while j < lines.len() && progress_word(lines[j]) == Some(word) {
            j += 1;
        }
        let run = j - i;
        if run >= MIN_PROGRESS_RUN {
            out.push(lines[i].to_owned());
            out.push(format!("[... {} more \"{word}\" lines ...]", run - 2));
            out.push(lines[j - 1].to_owned());
        } else {
            out.extend(lines[i..j].iter().map(|l| (*l).to_owned()));
        }
        i = j;
    }
    out
}

fn collapse_repeats(lines: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let mut j = i + 1;
        while j < lines.len() && lines[j] == lines[i] {
            j += 1;
        }
        let run = j - i;
        if run >= MIN_REPEAT_RUN && !lines[i].is_empty() {
            out.push(lines[i].clone());
            out.push(format!("[previous line repeated {} more times]", run - 1));
        } else {
            out.extend(lines[i..j].iter().cloned());
        }
        i = j;
    }
    out
}

fn collapse_blank(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for line in lines {
        if line.is_empty() && out.last().is_some_and(|l| l.is_empty()) {
            continue;
        }
        out.push(line.clone());
    }
    out
}

fn is_important(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    IMPORTANT_MARKERS.iter().any(|m| lower.contains(m))
}

/// Simpan awal, akhir dan baris penting di tengah; sisanya diganti penanda jumlah baris.
fn truncate_middle(lines: Vec<String>) -> Vec<String> {
    if lines.len() <= MAX_LINES {
        return lines;
    }
    let tail_start = lines.len() - TAIL_LINES;
    let mut out: Vec<String> = lines[..HEAD_LINES].to_vec();
    let mut kept_important = 0;
    let mut omitted = 0usize;
    for line in &lines[HEAD_LINES..tail_start] {
        if kept_important < MAX_IMPORTANT_MIDDLE && is_important(line) {
            if omitted > 0 {
                out.push(format!("[... {omitted} lines omitted ...]"));
                omitted = 0;
            }
            out.push(line.clone());
            kept_important += 1;
        } else {
            omitted += 1;
        }
    }
    if omitted > 0 {
        out.push(format!("[... {omitted} lines omitted ...]"));
    }
    out.extend(lines[tail_start..].iter().cloned());
    out
}

fn compress_in_place(text: &mut Value, min_chars: usize) -> bool {
    let Some(s) = text.as_str() else { return false };
    match compress_text(s, min_chars) {
        Some(out) => {
            *text = Value::String(out);
            true
        }
        None => false,
    }
}

/// Konten tool: string, atau array part `{type: text|input_text|output_text, text}`.
fn compress_content(content: &mut Value, min_chars: usize) -> bool {
    match content {
        Value::String(_) => compress_in_place(content, min_chars),
        Value::Array(parts) => {
            let mut changed = false;
            for part in parts.iter_mut() {
                let is_text = matches!(
                    part.get("type").and_then(Value::as_str),
                    Some("text" | "input_text" | "output_text")
                );
                if is_text {
                    if let Some(text) = part.get_mut("text") {
                        changed |= compress_in_place(text, min_chars);
                    }
                }
            }
            changed
        }
        _ => false,
    }
}

/// Padatkan semua hasil tool di body sesuai format sumber. `true` kalau ada yang berubah.
pub fn compress_body(body: &mut Value, source: Format, min_chars: usize) -> bool {
    let mut changed = false;
    match source {
        Format::Openai | Format::Ollama => {
            let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
                return false;
            };
            for msg in messages.iter_mut() {
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
                if role == "tool" || role == "function" {
                    if let Some(content) = msg.get_mut("content") {
                        changed |= compress_content(content, min_chars);
                    }
                }
            }
        }
        Format::Claude => {
            let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
                return false;
            };
            for msg in messages.iter_mut() {
                let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
                    continue;
                };
                for block in blocks.iter_mut() {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        if let Some(content) = block.get_mut("content") {
                            changed |= compress_content(content, min_chars);
                        }
                    }
                }
            }
        }
        Format::OpenaiResponses => {
            let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
                return false;
            };
            for item in items.iter_mut() {
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "function_call_output" || kind == "custom_tool_call_output" {
                    if let Some(output) = item.get_mut("output") {
                        changed |= compress_content(output, min_chars);
                    }
                }
            }
        }
        // Gemini dkk. menyimpan hasil tool sebagai objek JSON terstruktur: dibiarkan.
        _ => {}
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn short_text_is_left_alone() {
        assert_eq!(compress_text("ok", 10), None);
    }

    #[test]
    fn strips_ansi_and_git_hints() {
        let text = "On branch main\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes in working directory)\n\t\u{1b}[31mmodified:   src/lib.rs\u{1b}[0m\n";
        let out = compress_text(text, 0).unwrap();
        assert!(!out.contains("git add"));
        assert!(!out.contains('\u{1b}'));
        assert!(out.contains("modified:   src/lib.rs"));
    }

    #[test]
    fn collapses_progress_and_repeats() {
        let mut text = String::new();
        for i in 0..30 {
            text.push_str(&format!("   Compiling crate{i} v0.1.0\n"));
        }
        for _ in 0..10 {
            text.push_str("retrying connection\n");
        }
        text.push_str("\n\n\n\nerror[E0425]: cannot find value `x`\n");
        let out = compress_text(&text, 0).unwrap();
        assert!(out.contains("Compiling crate0"));
        assert!(out.contains("[... 28 more \"Compiling\" lines ...]"));
        assert!(out.contains("Compiling crate29"));
        assert!(out.contains("[previous line repeated 9 more times]"));
        assert!(out.contains("error[E0425]"));
        assert!(!out.contains("\n\n\n"));
    }

    #[test]
    fn long_logs_keep_head_tail_and_errors() {
        let mut text = String::new();
        for i in 0..1000 {
            if i == 500 {
                text.push_str("test foo::bar ... FAILED\n");
            } else {
                text.push_str(&format!("test case_{i} ... ok\n"));
            }
        }
        let out = compress_text(&text, 0).unwrap();
        assert!(out.contains("test case_0 ... ok"));
        assert!(out.contains("test case_999 ... ok"));
        assert!(out.contains("test foo::bar ... FAILED"));
        assert!(out.contains("lines omitted"));
        assert!(!out.contains("test case_400 ... ok"));
    }

    #[test]
    fn same_input_same_output() {
        let text: String = (0..800).map(|i| format!("row {i}\n")).collect();
        assert_eq!(compress_text(&text, 0), compress_text(&text, 0));
    }

    fn big_log() -> String {
        (0..500).map(|i| format!("line {i}\n")).collect()
    }

    #[test]
    fn openai_tool_messages_only() {
        let mut body = json!({ "messages": [
            { "role": "user", "content": big_log() },
            { "role": "tool", "tool_call_id": "1", "content": big_log() },
            { "role": "tool", "tool_call_id": "2", "content": [{ "type": "text", "text": big_log() }] }
        ]});
        assert!(compress_body(&mut body, Format::Openai, 100));
        assert_eq!(body["messages"][0]["content"], json!(big_log()));
        assert!(body["messages"][1]["content"].as_str().unwrap().contains("lines omitted"));
        assert!(body["messages"][2]["content"][0]["text"].as_str().unwrap().contains("lines omitted"));
    }

    #[test]
    fn claude_tool_result_blocks() {
        let mut body = json!({ "messages": [{ "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "t", "content": big_log() },
            { "type": "text", "text": big_log() }
        ]}]});
        assert!(compress_body(&mut body, Format::Claude, 100));
        assert!(body["messages"][0]["content"][0]["content"].as_str().unwrap().contains("lines omitted"));
        assert_eq!(body["messages"][0]["content"][1]["text"], json!(big_log()));
    }

    #[test]
    fn responses_function_call_output() {
        let mut body = json!({ "input": [
            { "type": "message", "role": "user", "content": "hi" },
            { "type": "function_call_output", "call_id": "c", "output": big_log() }
        ]});
        assert!(compress_body(&mut body, Format::OpenaiResponses, 100));
        assert!(body["input"][1]["output"].as_str().unwrap().contains("lines omitted"));
    }

    #[test]
    fn gemini_is_untouched() {
        let mut body = json!({ "contents": [{ "parts": [{ "text": big_log() }] }] });
        let before = body.clone();
        assert!(!compress_body(&mut body, Format::Gemini, 100));
        assert_eq!(body, before);
    }
}
