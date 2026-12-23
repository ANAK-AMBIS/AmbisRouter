//! `kiroConversation.js` — kanonisasi percakapan Kiro.
//!
//! Lapisan yang menegakkan bentuk wire Kiro: pergantian user/assistant, pasangan
//! tool_use/tool_result yang bersebelahan satu-satu, dan tool specs hanya di
//! `currentMessage`. Perilaku dipindahkan apa adanya dari referensi.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::shared::{text_of, trim_code_points};

/// Pola id tool yang diterima Anthropic/Kiro: `^[a-zA-Z0-9_-]+$`.
const TOOL_ID_PATTERN: fn(&str) -> bool = |v| {
    !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
};

/// Batas panjang dari `kiroConstants.js`.
pub const KIRO_TOOL_NAME_MAX_LENGTH: usize = 64;
pub const KIRO_TOOL_DESCRIPTION_MAX_LENGTH: usize = 10_237;
pub const KIRO_TOOL_ID_MAX_LENGTH: usize = 64;

/// Placeholder untuk user turn tanpa teks. "continue" sengaja dipilih bukan
/// kalimat netral: model menjawab kata itu sendiri kalau hasil tool kosong.
pub const KIRO_TOOL_RESULTS_PLACEHOLDER: &str = "Tool results provided.";
pub const KIRO_EMPTY_USER_PLACEHOLDER: &str = "continue";

/// Placeholder konten untuk user turn tanpa teks sendiri.
pub fn kiro_empty_user_content(has_tool_results: bool) -> &'static str {
    if has_tool_results {
        KIRO_TOOL_RESULTS_PLACEHOLDER
    } else {
        KIRO_EMPTY_USER_PLACEHOLDER
    }
}

fn as_obj(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    as_obj(value).and_then(|map| map.get(key))
}

fn take_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// Membersihkan nama tool mentah jadi nama legal Kiro (`[^a-zA-Z0-9_-]` → `_`).
fn clean_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    cleaned.trim_matches('_').to_string()
}

/// Nama unik dengan suffix `_2`, `_3`, … saat bentrok.
fn unique_name(raw_name: Option<&Value>, index: usize, used: &mut HashSet<String>) -> String {
    let raw = match raw_name {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let cleaned = clean_name(&raw);
    let base_src = if cleaned.is_empty() { format!("tool_{}", index + 1) } else { cleaned };
    let base = trim_code_points(&base_src, KIRO_TOOL_NAME_MAX_LENGTH);
    let mut candidate = base.clone();
    let mut suffix = 2;
    let mut jumped = false;
    while used.contains(&candidate) {
        if suffix == 3 && !jumped {
            // Lompat ke suffix di atas jumlah nama terpakai supaya duplikat massal
            // tidak memicu probing kuadratik dari _2 setiap kali.
            suffix = used.len() + 1;
            jumped = true;
        }
        let tail = format!("_{suffix}");
        suffix += 1;
        let keep = KIRO_TOOL_NAME_MAX_LENGTH.saturating_sub(tail.len());
        candidate = format!("{}{}", trim_code_points(&base, keep), tail);
    }
    used.insert(candidate.clone());
    candidate
}

/// Buang keyword schema yang Kiro tidak terima (`additionalProperties`,
/// `required` kosong).
fn clean_schema_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(clean_schema_value).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, child) in map {
                if key == "additionalProperties" {
                    continue;
                }
                if key == "required" && child.as_array().is_some_and(|a| a.is_empty()) {
                    continue;
                }
                out.insert(key.clone(), clean_schema_value(child));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Paksa root schema jadi object dengan `properties` valid.
fn normalize_root_schema(schema: &Value) -> Value {
    let mut cleaned = clean_schema_value(schema);
    if !cleaned.is_object() {
        cleaned = json!({});
    }
    let obj = cleaned.as_object_mut().expect("object di atas");
    obj.insert("type".into(), json!("object"));
    let props_ok = obj
        .get("properties")
        .is_some_and(|p| p.is_object());
    if !props_ok {
        obj.insert("properties".into(), json!({}));
    }
    if let Some(required) = obj.get("required").and_then(|r| r.as_array()) {
        let deduped: Vec<Value> = {
            let mut seen = HashSet::new();
            required
                .iter()
                .filter(|v| v.as_str().is_some_and(|name| {
                    let keep = seen.insert(name.to_string());
                    keep && obj.get("properties").and_then(|p| p.as_object()).is_some_and(|p| p.contains_key(name))
                }))
                .cloned()
                .collect()
        };
        if deduped.is_empty() {
            obj.remove("required");
        } else {
            obj.insert("required".into(), Value::Array(deduped));
        }
    }
    cleaned
}

/// Ubah definisi tool bentuk OpenAI atau Claude menjadi spec Kiro.
/// Mengembalikan `(specs, name_map)`; `name_map` memetakan nama asli → nama
/// tersanitasi supaya panggilan balik bisa dipulihkan namanya.
pub fn normalize_kiro_tool_specs(tools: &Value) -> (Vec<Value>, HashMap<String, String>) {
    let mut specs = Vec::new();
    let mut name_map: HashMap<String, String> = HashMap::new();
    let mut used_names: HashSet<String> = HashSet::new();

    let Some(items) = tools.as_array() else {
        return (specs, name_map);
    };
    for (index, tool) in items.iter().enumerate() {
        let Some(tool) = as_obj(tool) else { continue };
        let raw_name = tool
            .get("function")
            .and_then(|f| f.get("name"))
            .or_else(|| tool.get("name"));
        let raw_name = match raw_name {
            Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
            _ => continue,
        };

        // Definisi berulang dengan nama sama = tool yang sama; lewati.
        if name_map.contains_key(&raw_name) {
            continue;
        }
        let name = unique_name(Some(&Value::String(raw_name.clone())), index, &mut used_names);
        name_map.insert(raw_name.clone(), name.clone());

        let raw_description = tool
            .get("function")
            .and_then(|f| f.get("description"))
            .or_else(|| tool.get("description"))
            .cloned()
            .unwrap_or_else(|| Value::String(format!("Tool: {raw_name}")));
        let description_src = match &raw_description {
            Value::String(s) => s.clone(),
            Value::Null => format!("Tool: {raw_name}"),
            other => other.to_string(),
        };
        let description = if description_src.is_empty() {
            format!("Tool: {raw_name}")
        } else {
            trim_code_points(&description_src, KIRO_TOOL_DESCRIPTION_MAX_LENGTH)
        };
        let schema = tool
            .get("function")
            .and_then(|f| f.get("parameters"))
            .or_else(|| tool.get("parameters"))
            .or_else(|| tool.get("input_schema"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        specs.push(json!({
            "toolSpecification": {
                "name": name,
                "description": description,
                "inputSchema": { "json": normalize_root_schema(&schema) },
            }
        }));
    }
    (specs, name_map)
}

fn tool_call_text(tool_use: &Value) -> String {
    let name = take_string(get(tool_use, "name"));
    let name = if name.is_empty() { "unknown".to_string() } else { name };
    let input = get(tool_use, "input")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let input = if input.is_null() { json!({}) } else { input };
    format!("[Tool call: {name}({})]", text_of(&input))
}

fn tool_result_text(tool_result: &Value) -> String {
    let content = match get(tool_result, "content") {
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| {
                let t = get(part, "text").cloned().unwrap_or_else(|| part.clone());
                let t = if t.is_null() { part.clone() } else { t };
                text_of(&t)
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => text_of(other),
        None => String::new(),
    };
    let suffix = if take_string(get(tool_result, "status")) == "error" {
        " (error)"
    } else {
        ""
    };
    format!("[Tool result{suffix}: {content}]")
}

fn append_text(target: &mut Value, extra: &str) {
    if extra.is_empty() {
        return;
    }
    let Some(map) = target.as_object_mut() else { return };
    let current = take_string(map.get("content"));
    let merged = if current.is_empty() {
        extra.to_string()
    } else {
        format!("{current}\n\n{extra}")
    };
    map.insert("content".into(), Value::String(merged));
}

fn merge_user(target: &mut Value, source: &Value) {
    if let Some(src) = as_obj(source) {
        if let Some(content) = src.get("content") {
            let extra = text_of(content);
            append_text(target, &extra);
        }
        if let Some(Value::Array(images)) = src.get("images") {
            if !images.is_empty() {
                let mut all: Vec<Value> = target
                    .get("images")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                all.extend(images.iter().cloned());
                if let Some(map) = target.as_object_mut() {
                    map.insert("images".into(), Value::Array(all));
                }
            }
        }
    }
    let results = get(source, "userInputMessageContext")
        .and_then(|ctx| get(ctx, "toolResults"))
        .cloned();
    if let Some(Value::Array(results)) = results {
        if !results.is_empty() {
            if let Some(map) = target.as_object_mut() {
                let ctx = map
                    .entry("userInputMessageContext".to_string())
                    .or_insert_with(|| json!({}));
                let existing = ctx
                    .as_object_mut()
                    .expect("context object")
                    .entry("toolResults".to_string())
                    .or_insert_with(|| json!([]));
                let list = existing.as_array_mut().expect("array");
                list.extend(results);
            }
        }
    }
}

fn merge_assistant(target: &mut Value, source: &Value) {
    if let Some(src) = as_obj(source) {
        if let Some(content) = src.get("content") {
            let extra = text_of(content);
            append_text(target, &extra);
        }
        if let Some(Value::Array(uses)) = src.get("toolUses") {
            if !uses.is_empty() {
                let mut all: Vec<Value> = target
                    .get("toolUses")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                all.extend(uses.iter().cloned());
                if let Some(map) = target.as_object_mut() {
                    map.insert("toolUses".into(), Value::Array(all));
                }
            }
        }
    }
}

/// Gabungkan history + currentMessage jadi deretan turn bersih.
/// `history`/`currentMessage` di sini sudah berbentuk Kiro turn
/// (`userInputMessage`/`assistantResponseMessage`).
fn normalize_turns(history: &[Value], current_message: &Value, model_id: &str) -> Vec<Value> {
    let mut raw_turns: Vec<Value> = history.to_vec();
    if !current_message.is_null() {
        raw_turns.push(current_message.clone());
    }
    let mut turns: Vec<Value> = Vec::new();

    for raw in raw_turns {
        let is_user = get(&raw, "userInputMessage").is_some();
        let is_assistant = get(&raw, "assistantResponseMessage").is_some();
        if is_user == is_assistant {
            continue;
        }
        let turn = if is_user {
            json!({ "userInputMessage": get(&raw, "userInputMessage").cloned().unwrap_or(json!({})) })
        } else {
            json!({ "assistantResponseMessage": get(&raw, "assistantResponseMessage").cloned().unwrap_or(json!({})) })
        };
        let same_kind = match (turns.last(), turns.last()) {
            _ if get(&turn, "userInputMessage").is_some() => turns
                .last()
                .is_some_and(|prev| get(prev, "userInputMessage").is_some()),
            _ => turns
                .last()
                .is_some_and(|prev| get(prev, "assistantResponseMessage").is_some()),
        };
        if same_kind {
            let prev = turns.last_mut().expect("ada prev");
            if get(&turn, "userInputMessage").is_some() {
                if let Some(src_user) = get(&turn, "userInputMessage") {
                    let mut prev_user = get(prev, "userInputMessage").cloned().unwrap_or(json!({}));
                    merge_user(&mut prev_user, src_user);
                    *prev = json!({ "userInputMessage": prev_user });
                }
            } else if let Some(src_asst) = get(&turn, "assistantResponseMessage") {
                let mut prev_asst =
                    get(prev, "assistantResponseMessage").cloned().unwrap_or(json!({}));
                merge_assistant(&mut prev_asst, src_asst);
                *prev = json!({ "assistantResponseMessage": prev_asst });
            }
        } else {
            turns.push(turn);
        }
    }

    // Kiro wajib mulai dan berakhir dengan user turn.
    if turns.first().is_some_and(|t| get(t, "assistantResponseMessage").is_some()) {
        turns.insert(0, json!({ "userInputMessage": { "content": "continue", "modelId": model_id } }));
    }
    if turns.is_empty()
        || turns.last().is_some_and(|t| get(t, "assistantResponseMessage").is_some())
    {
        turns.push(json!({ "userInputMessage": { "content": "continue", "modelId": model_id } }));
    }

    for turn in &mut turns {
        let turn = turn.as_object_mut().expect("turn object");
        if let Some(user) = turn.get_mut("userInputMessage").and_then(|u| u.as_object_mut()) {
            let content = take_string(user.get("content"));
            let content = content.trim().to_string();
            let has_results = user
                .get("userInputMessageContext")
                .and_then(|ctx| get(ctx, "toolResults"))
                .and_then(|r| r.as_array())
                .is_some_and(|r| !r.is_empty());
            let final_content = if content.is_empty() {
                kiro_empty_user_content(has_results).to_string()
            } else {
                content
            };
            user.insert("content".into(), Value::String(final_content));
            if !user.contains_key("modelId") || take_string(user.get("modelId")).is_empty() {
                user.insert("modelId".into(), Value::String(model_id.to_string()));
            }
            if let Some(ctx) = user.get_mut("userInputMessageContext").and_then(|c| c.as_object_mut()) {
                if ctx.contains_key("tools") {
                    ctx.remove("tools");
                }
            }
        } else if let Some(assistant) =
            turn.get_mut("assistantResponseMessage").and_then(|a| a.as_object_mut())
        {
            let content = take_string(assistant.get("content"));
            let content = content.trim().to_string();
            let final_content = if content.is_empty() { "...".to_string() } else { content };
            assistant.insert("content".into(), Value::String(final_content));
        }
    }
    turns
}

fn raw_id(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// Cadangkan id tool unik: sanitasi id klien, atau generator deterministik
/// `call_msg{turn}_tc{call}_{name}` bila id tidak legal.
fn reserve_tool_id(
    value: Option<&Value>,
    turn_index: usize,
    call_index: usize,
    name: &str,
    used: &mut HashSet<String>,
) -> String {
    let sanitized: String = raw_id(value)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let name_or_tool = if name.is_empty() { "tool" } else { name };
    let generated = format!("call_msg{turn_index}_tc{call_index}_{name_or_tool}");
    let base_src = if TOOL_ID_PATTERN(&sanitized) { sanitized } else { generated };
    let base = trim_code_points(&base_src, KIRO_TOOL_ID_MAX_LENGTH);
    let mut candidate = base.clone();
    let mut suffix = 2;
    let mut jumped = false;
    while used.contains(&candidate) {
        if suffix == 3 && !jumped {
            // Lompat ke suffix di atas jumlah nama terpakai supaya duplikat massal
            // tidak memicu probing kuadratik dari _2 setiap kali.
            suffix = used.len() + 1;
            jumped = true;
        }
        let tail = format!("_{suffix}");
        suffix += 1;
        let keep = KIRO_TOOL_ID_MAX_LENGTH.saturating_sub(tail.len());
        candidate = format!("{}{}", trim_code_points(&base, keep), tail);
    }
    used.insert(candidate.clone());
    candidate
}

/// Input tool harus object; string JSON diparse, selain itu `null` (tidak valid).
fn normalize_tool_input(input: Option<&Value>) -> Option<Value> {
    match input {
        Some(v) if v.is_object() => Some(v.clone()),
        Some(Value::String(s)) => {
            match serde_json::from_str::<Value>(s) {
                Ok(parsed) if parsed.is_object() => Some(parsed),
                _ => None,
            }
        }
        Some(Value::Null) | None => Some(json!({})),
        Some(_) => None,
    }
}

fn normalize_tool_result(result: &Value) -> Value {
    let content = match get(result, "content") {
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| {
                let t = get(part, "text").cloned().unwrap_or_else(|| part.clone());
                json!({ "text": text_of(&t) })
            })
            .collect::<Vec<_>>(),
        Some(other) => vec![json!({ "text": text_of(other) })],
        None => vec![json!({ "text": "" })],
    };
    let content = if content.is_empty() { vec![json!({ "text": "" })] } else { content };
    json!({
        "toolUseId": raw_id(get(result, "toolUseId")),
        "status": if take_string(get(result, "status")) == "error" { "error" } else { "success" },
        "content": content,
    })
}

fn flatten_results(user_message: &mut Value, results: &[Value]) {
    for result in results {
        append_text(user_message, &tool_result_text(result));
    }
}

/// Buang konteks user yang sudah tidak berisi apa pun.
fn clean_user_context(user_message: &mut Value) {
    let Some(map) = user_message.as_object_mut() else { return };
    let empty_ctx = match map.get("userInputMessageContext") {
        Some(ctx) => {
            let mut empty = true;
            if let Some(inner) = ctx.as_object() {
                if let Some(Value::Array(results)) = inner.get("toolResults") {
                    if !results.is_empty() {
                        empty = false;
                    }
                }
                if let Some(Value::Array(tools)) = inner.get("tools") {
                    if !tools.is_empty() {
                        empty = false;
                    }
                }
            }
            empty
        }
        None => return,
    };
    if empty_ctx {
        map.remove("userInputMessageContext");
    }
}

/// Rekonsiliasi satu pasangan (assistant toolUses, user toolResults).
/// Panggilan tanpa hasil / tanpa spec / input tidak valid dilepas ke teks;
/// hasil tanpa panggilan juga.
#[allow(clippy::too_many_arguments)]
fn reconcile_tool_pair(
    assistant: &mut Value,
    user: &mut Value,
    turn_index: usize,
    name_map: &HashMap<String, String>,
    spec_names: &HashSet<String>,
    used_ids: &mut HashSet<String>,
    repairs: &mut Repairs,
) {
    let calls = assistant
        .get("toolUses")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let results = user
        .get("userInputMessageContext")
        .and_then(|ctx| get(ctx, "toolResults"))
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().map(normalize_tool_result).collect::<Vec<_>>())
        .unwrap_or_default();

    if calls.is_empty() {
        if !results.is_empty() {
            flatten_results(user, &results);
            repairs.orphan_results += results.len();
        }
        if let Some(ctx) = user.get_mut("userInputMessageContext").and_then(|c| c.as_object_mut()) {
            ctx.remove("toolResults");
        }
        clean_user_context(user);
        return;
    }

    // Antrean per toolUseId supaya panggilan paralel dengan id sama tetap
    // mendapat pasangan hasil dalam urutan.
    let mut queues: HashMap<String, Vec<usize>> = HashMap::new();
    let mut records = Vec::new();
    for (call_index, call) in calls.iter().enumerate() {
        let key = raw_id(get(call, "toolUseId"));
        let mapped = take_string(get(call, "name"));
        let mapped = name_map.get(&mapped).cloned().unwrap_or(mapped);
        let input = normalize_tool_input(get(call, "input"));
        let record = CallRecord { call_index, key: key.clone(), mapped_name: mapped, input, result: None };
        queues.entry(key).or_default().push(records.len());
        records.push(record);
    }

    let mut orphan_results: Vec<Value> = Vec::new();
    for result in &results {
        let id = raw_id(get(result, "toolUseId"));
        let slot = queues
            .get(&id)
            .and_then(|queue| queue.iter().find(|&&i| records[i].result.is_none()).copied());
        if let Some(index) = slot {
            records[index].result = Some(result.clone());
        } else {
            orphan_results.push(result.clone());
        }
    }

    let mut kept_calls: Vec<Value> = Vec::new();
    let mut kept_results: Vec<Value> = Vec::new();
    for record in &records {
        let has_spec = spec_names.contains(&record.mapped_name);
        let valid = record.result.is_some() && has_spec && record.input.is_some();
        if !valid {
            let raw_call = calls.get(record.call_index).cloned().unwrap_or_else(|| json!({}));
            let mut synthetic = json!({ "name": record.mapped_name });
            if let Some(input) = get(&raw_call, "input") {
                synthetic.as_object_mut().expect("obj").insert("input".into(), input.clone());
            }
            append_text(assistant, &tool_call_text(&synthetic));
            if record.result.is_none() {
                repairs.missing_results += 1;
            }
            if !(has_spec && record.input.is_some()) {
                repairs.invalid_tool_uses += 1;
            }
            if let Some(result) = &record.result {
                flatten_results(user, std::slice::from_ref(result));
                repairs.orphan_results += 1;
            }
            continue;
        }

        let tool_use_id = reserve_tool_id(
            get(calls.get(record.call_index).unwrap_or(&Value::Null), "toolUseId"),
            turn_index,
            record.call_index,
            &record.mapped_name,
            used_ids,
        );
        kept_calls.push(json!({
            "toolUseId": tool_use_id,
            "name": record.mapped_name,
            "input": record.input.clone().unwrap_or_else(|| json!({})),
        }));
        let mut result = record.result.clone().expect("valid berarti ada");
        result
            .as_object_mut()
            .expect("result obj")
            .insert("toolUseId".into(), Value::String(tool_use_id));
        kept_results.push(result);
    }

    if !orphan_results.is_empty() {
        flatten_results(user, &orphan_results);
        repairs.orphan_results += orphan_results.len();
    }

    let Some(asst_map) = assistant.as_object_mut() else { return };
    if kept_calls.is_empty() {
        asst_map.remove("toolUses");
    } else {
        asst_map.insert("toolUses".into(), Value::Array(kept_calls));
    }
    let Some(user_map) = user.as_object_mut() else { return };
    let ctx = user_map
        .entry("userInputMessageContext".to_string())
        .or_insert_with(|| json!({}));
    let ctx = ctx.as_object_mut().expect("ctx obj");
    if kept_results.is_empty() {
        ctx.remove("toolResults");
    } else {
        ctx.insert("toolResults".into(), Value::Array(kept_results));
    }
    clean_user_context(user);
}

struct CallRecord {
    #[allow(dead_code)]
    call_index: usize,
    key: String,
    mapped_name: String,
    input: Option<Value>,
    result: Option<Value>,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Repairs {
    /// Pasangan tool_use tanpa tool_result yang datang.
    pub missing_results: usize,
    /// tool_result tanpa tool_use yang cocok.
    pub orphan_results: usize,
    /// tool_use tanpa spec atau input tidak valid.
    pub invalid_tool_uses: usize,
}

/// Validasi percakapan Kiro final tanpa mengubah apa pun.
/// `history` + `currentMessage` harus bergantian user/assistant, pasangan tool
/// lengkap, dan id unik yang terdaftar di specs.
pub fn validate_kiro_conversation(
    history: &[Value],
    current_message: &Value,
    tool_specs: &[Value],
) -> (bool, Vec<String>) {
    let mut errors: Vec<String> = Vec::new();
    let mut turns: Vec<Value> = history.to_vec();
    if !current_message.is_null() {
        turns.push(current_message.clone());
    }
    let spec_names: HashSet<String> = tool_specs
        .iter()
        .filter_map(|spec| {
            get(spec, "toolSpecification")
                .and_then(|ts| get(ts, "name"))
                .and_then(|n| n.as_str())
                .map(str::to_string)
        })
        .collect();
    let mut used_ids: HashSet<String> = HashSet::new();

    for (index, turn) in turns.iter().enumerate() {
        let expected_user = index % 2 == 0;
        let is_user = get(turn, "userInputMessage").is_some();
        if is_user != expected_user {
            errors.push(format!("role:{index}"));
        }
        if !is_user {
            let calls = get(turn, "assistantResponseMessage")
                .and_then(|a| get(a, "toolUses"))
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            let results = turns
                .get(index + 1)
                .and_then(|next| get(next, "userInputMessage"))
                .and_then(|u| get(u, "userInputMessageContext"))
                .and_then(|ctx| get(ctx, "toolResults"))
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            let call_ids: Vec<String> = calls
                .iter()
                .map(|c| raw_id(get(c, "toolUseId")))
                .collect();
            let result_ids: Vec<String> = results
                .iter()
                .map(|r| raw_id(get(r, "toolUseId")))
                .collect();
            if calls.len() != results.len()
                || call_ids.iter().any(|id| !result_ids.contains(id))
            {
                errors.push(format!("pair:{index}"));
            }
            for call in &calls {
                let id = raw_id(get(call, "toolUseId"));
                if id.is_empty() || used_ids.contains(&id) {
                    errors.push(format!("id:{index}"));
                }
                used_ids.insert(id);
                let name = take_string(get(call, "name"));
                if !spec_names.contains(&name) {
                    errors.push(format!("spec:{index}"));
                }
            }
        } else if index == 0 {
            let results = get(turn, "userInputMessage")
                .and_then(|u| get(u, "userInputMessageContext"))
                .and_then(|ctx| get(ctx, "toolResults"))
                .and_then(|r| r.as_array())
                .map(|r| r.len())
                .unwrap_or(0);
            if results > 0 {
                errors.push("orphan:0".into());
            }
        }
    }
    let current_content = get(current_message, "userInputMessage")
        .and_then(|u| get(u, "content"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    if current_content.is_empty() {
        errors.push("current".into());
    }
    (errors.is_empty(), errors)
}

/// Lepas SEMUA struktur tool di setiap turn ke teks; dipakai sebagai perbaikan
/// kedua bila percakapan masih gagal validasi.
fn flatten_all_structured_tools(turns: &mut [Value], repairs: &mut Repairs) {
    for turn in turns.iter_mut() {
        if let Some(assistant) = get_mut(turn, "assistantResponseMessage") {
            let calls = get(assistant, "toolUses")
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            if !calls.is_empty() {
                for call in &calls {
                    append_text(assistant, &tool_call_text(call));
                }
                repairs.invalid_tool_uses += calls.len();
                if let Some(a) = assistant.as_object_mut() {
                    a.remove("toolUses");
                }
            }
        }
        if let Some(user) = get_mut(turn, "userInputMessage") {
            let results = get(user, "userInputMessageContext")
                .and_then(|ctx| get(ctx, "toolResults"))
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            if !results.is_empty() {
                flatten_results(user, &results);
                repairs.orphan_results += results.len();
                if let Some(ctx) =
                    user.get_mut("userInputMessageContext").and_then(|c| c.as_object_mut())
                {
                    ctx.remove("toolResults");
                }
                clean_user_context(user);
            }
        }
    }
}

/// Hasil kanonisasi: percakapan final + statistik perbaikan + status valid.
pub struct Canonical {
    pub history: Vec<Value>,
    pub current_message: Value,
    pub repairs: Repairs,
    pub valid: bool,
    pub errors: Vec<String>,
}

/// Hasilkan percakapan Kiro yang ketat: turn bergantian, currentMessage user,
/// pasangan tool bersebelahan satu-satu, dan tool specs hanya di currentMessage.
pub fn canonicalize_kiro_conversation(
    history: &[Value],
    current_message: &Value,
    model_id: &str,
    tool_specs: &[Value],
    name_map: &HashMap<String, String>,
) -> Canonical {
    let mut turns = normalize_turns(history, current_message, model_id);
    let mut repairs = Repairs::default();
    let spec_names: HashSet<String> = tool_specs
        .iter()
        .filter_map(|spec| {
            get(spec, "toolSpecification")
                .and_then(|ts| get(ts, "name"))
                .and_then(|n| n.as_str())
                .map(str::to_string)
        })
        .collect();
    let mut used_ids: HashSet<String> = HashSet::new();

    let mut index = 0;
    while index < turns.len() {
        if index == 0 {
            if let Some(user) = get_mut(&mut turns[0], "userInputMessage") {
                let leading = get(user, "userInputMessageContext")
                    .and_then(|ctx| get(ctx, "toolResults"))
                    .and_then(|t| t.as_array())
                    .cloned()
                    .unwrap_or_default();
                if !leading.is_empty() {
                    flatten_results(user, &leading);
                    repairs.orphan_results += leading.len();
                    if let Some(ctx) =
                        user.get_mut("userInputMessageContext").and_then(|c| c.as_object_mut())
                    {
                        ctx.remove("toolResults");
                    }
                    clean_user_context(user);
                }
            }
        }
        if index + 2 < turns.len() {
            let assistant_src = get(&turns[index + 1], "assistantResponseMessage").cloned();
            let next_user_src = get(&turns[index + 2], "userInputMessage").cloned();
            if let (Some(mut assistant), Some(mut next_user)) = (assistant_src, next_user_src) {
                reconcile_tool_pair(
                    &mut assistant,
                    &mut next_user,
                    index + 1,
                    name_map,
                    &spec_names,
                    &mut used_ids,
                    &mut repairs,
                );
                if let Some(slot) = get_mut(&mut turns[index + 1], "assistantResponseMessage") {
                    *slot = assistant;
                }
                if let Some(slot) = get_mut(&mut turns[index + 2], "userInputMessage") {
                    *slot = next_user;
                }
            }
        }
        index += 2;
    }

    let last = turns.len() - 1;
    let final_current = &mut turns[last];
    if let Some(user) = get_mut(final_current, "userInputMessage") {
        if let Some(map) = user.as_object_mut() {
            let ctx = map
                .entry("userInputMessageContext".to_string())
                .or_insert_with(|| json!({}));
            if !tool_specs.is_empty() {
                if let Some(ctx) = ctx.as_object_mut() {
                    ctx.insert("tools".into(), Value::Array(tool_specs.to_vec()));
                }
            }
        }
        clean_user_context(user);
    }

    let mut final_history: Vec<Value> = turns[..last].to_vec();
    let current = turns[last].clone();
    let (valid, errors) = validate_kiro_conversation(&final_history, &current, tool_specs);
    if !valid {
        flatten_all_structured_tools(&mut turns, &mut repairs);
        final_history = turns[..last].to_vec();
        let current = turns[last].clone();
        let (valid2, errors2) =
            validate_kiro_conversation(&final_history, &current, tool_specs);
        return Canonical {
            history: final_history,
            current_message: current,
            repairs,
            valid: valid2,
            errors: errors2,
        };
    }

    Canonical { history: final_history, current_message: current, repairs, valid, errors }
}

fn get_mut<'a>(value: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    value.as_object_mut().and_then(|map| map.get_mut(key))
}
