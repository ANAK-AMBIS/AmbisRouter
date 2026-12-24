//! Tool klien Responses yang tidak punya bentuk sendiri di wire chat: tool `custom` dan tool
//! dalam `namespace`. Keduanya menyamar sebagai function biasa ke upstream, lalu dikembalikan
//! ke bentuk aslinya di respons.
//!
//! Port `prepareTools` (`request/openai-responses.js`) dan `responsesToolCall`
//! (`response/openai-responses.js`) 9router v0.6.5.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const DEFAULT_NAMESPACE: &str = "functions";
const READABLE_NAME_LENGTH: usize = 28;
const DIGEST_LENGTH: usize = 24;

/// Identitas asli tool di dalam namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamespacedTool {
    pub namespace: String,
    pub name: String,
    pub custom: bool,
}

/// Yang harus diingat dari request supaya panggilan tool di respons bisa dikembalikan.
#[derive(Clone, Debug, Default)]
pub struct ResponsesTools {
    pub custom: HashSet<String>,
    pub namespaces: HashMap<String, NamespacedTool>,
}

impl ResponsesTools {
    pub fn is_custom(&self, name: &str) -> bool {
        match self.namespaces.get(name) {
            Some(tool) => tool.custom,
            None => self.custom.contains(name),
        }
    }

    /// Item output `function_call` / `custom_tool_call` dengan nama aslinya.
    pub fn item(&self, call_id: &str, name: &str, args: &str, status: &str) -> Value {
        let original = self.namespaces.get(name);
        let shown = original.map_or(name, |tool| &tool.name);
        let mut item = if self.is_custom(name) {
            json!({
                "id": format!("ctc_{call_id}"), "type": "custom_tool_call", "status": status,
                "call_id": call_id, "name": shown,
                "input": if args.is_empty() { String::new() } else { unwrap_custom_tool_input(args) },
            })
        } else {
            json!({
                "id": format!("fc_{call_id}"), "type": "function_call", "status": status,
                "call_id": call_id, "name": shown, "arguments": args,
            })
        };
        if let Some(tool) = original {
            item["namespace"] = json!(tool.namespace);
        }
        item
    }

    pub fn extend(&mut self, other: ResponsesTools) {
        self.custom.extend(other.custom);
        self.namespaces.extend(other.namespaces);
    }

    /// Bentuk JSON untuk menumpang di body selama translasi; dilepas sebelum body dikirim.
    pub(super) fn to_json(&self) -> Value {
        let mut custom: Vec<&String> = self.custom.iter().collect();
        custom.sort();
        let namespaces: serde_json::Map<String, Value> = self
            .namespaces
            .iter()
            .map(|(alias, t)| (alias.clone(), json!([t.namespace, t.name, t.custom])))
            .collect();
        json!({ "custom": custom, "namespaces": namespaces })
    }

    pub(super) fn from_json(value: &Value) -> Self {
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        Self {
            custom: value["custom"].as_array().into_iter().flatten().map(text).collect(),
            namespaces: value["namespaces"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(alias, t)| {
                    let tool = NamespacedTool {
                        namespace: text(&t[0]),
                        name: text(&t[1]),
                        custom: t[2].as_bool().unwrap_or(false),
                    };
                    (alias.clone(), tool)
                })
                .collect(),
        }
    }
}

/// `{"input": "..."}` hasil pembungkusan custom tool → teks bebas aslinya.
pub fn unwrap_custom_tool_input(arguments: &str) -> String {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|v| v.get("input").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| arguments.to_string())
}

fn valid_name(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|name| !name.trim().is_empty())
}

/// Jenis tool yang bisa diwakili function: `Some(true)` untuk custom.
fn callable_kind(tool: &Value) -> Option<bool> {
    match tool["type"].as_str() {
        Some("function") => Some(false),
        Some("custom") => Some(true),
        _ => None,
    }
}

/// Tool Responses yang sudah diratakan.
pub(super) struct PreparedTools {
    pub tools: Vec<Value>,
    pub namespaces: HashMap<String, NamespacedTool>,
    pub tool_choice: Option<Value>,
    aliases: HashMap<String, String>,
    reserved: HashSet<String>,
}

impl PreparedTools {
    /// `None` berarti permintaan bertentangan dengan dirinya sendiri: satu nama dengan dua jenis,
    /// atau `tool_choice` menunjuk tool namespace yang tidak dideklarasikan.
    pub fn new(tools: Vec<Value>, choice: Option<&Value>) -> Option<Self> {
        let is_group = |tool: &Value| tool["type"] == "namespace";
        let reserved = tools
            .iter()
            .filter(|t| !is_group(t))
            .filter_map(|t| valid_name(t.pointer("/function/name")).or_else(|| valid_name(t.get("name"))))
            .map(str::to_string)
            .collect();
        let mut out = Self {
            tools: Vec::new(),
            namespaces: HashMap::new(),
            tool_choice: None,
            aliases: HashMap::new(),
            reserved,
        };
        // Ejaan yang mungkin dipakai model → alias; `None` bila lebih dari satu tool cocok.
        let mut spellings: HashMap<String, Option<String>> = HashMap::new();
        for group in tools {
            if !is_group(&group) {
                out.tools.push(group);
                continue;
            }
            let (Some(namespace), Some(members)) = (valid_name(group.get("name")), group["tools"].as_array())
            else {
                continue;
            };
            for tool in members {
                let (Some(custom), Some(name)) = (callable_kind(tool), valid_name(tool.get("name"))) else {
                    continue;
                };
                let alias = out.flatten_name(Some(namespace), name);
                if let Some(previous) = out.namespaces.get(&alias) {
                    if previous.custom != custom {
                        return None;
                    }
                    continue;
                }
                out.namespaces.insert(alias.clone(), NamespacedTool {
                    namespace: namespace.to_string(),
                    name: name.to_string(),
                    custom,
                });
                let mut remember = |spelling: String, value: Option<String>| {
                    spellings.entry(spelling).and_modify(|v| *v = None).or_insert(value);
                };
                remember(format!("{namespace}.{name}"), Some(alias.clone()));
                remember(name.to_string(), (namespace == DEFAULT_NAMESPACE).then(|| alias.clone()));

                let mut description = vec![format!("Namespace: {namespace}.")];
                for source in [&group, tool] {
                    description.extend(valid_name(source.get("description")).map(str::to_string));
                }
                let mut flat = json!({
                    "type": tool["type"], "name": alias, "description": description.join("\n\n"),
                });
                for key in ["parameters", "strict", "format"] {
                    if let Some(value) = tool.get(key) {
                        flat[key] = value.clone();
                    }
                }
                out.tools.push(flat);
            }
        }
        for (spelling, alias) in spellings {
            if let Some(alias) = alias.filter(|_| !out.reserved.contains(&spelling)) {
                out.namespaces.insert(spelling.clone(), out.namespaces[&alias].clone());
                out.aliases.insert(spelling, alias);
            }
        }

        if let Some((choice, custom)) = choice.and_then(|c| Some((c, callable_kind(c)?))) {
            let requested =
                valid_name(choice.get("name")).or_else(|| valid_name(choice.pointer("/function/name")))?;
            let namespace = valid_name(choice.get("namespace"));
            let name = out.flatten_name(namespace, requested);
            let known = out.namespaces.get(&name);
            if (namespace.is_some() || known.is_some()) && known.map(|t| t.custom) != Some(custom) {
                return None;
            }
            out.tool_choice = Some(json!({ "type": "function", "function": { "name": name } }));
        }
        Some(out)
    }

    /// Alias tetap untuk pasangan namespace dan nama, sehingga riwayat lama tetap cocok.
    pub fn flatten_name(&mut self, namespace: Option<&str>, name: &str) -> String {
        let Some(namespace) = namespace.filter(|n| !n.trim().is_empty()) else {
            return self.aliases.get(name).cloned().unwrap_or_else(|| name.to_string());
        };
        let key = json!([namespace, name]).to_string();
        if let Some(alias) = self.aliases.get(&key) {
            return alias.clone();
        }
        let label: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .take(READABLE_NAME_LENGTH)
            .collect();
        let alias = (0..)
            .map(|attempt| {
                let digest = Sha256::digest(format!("{key}:{attempt}"));
                let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                format!("ns_{label}_{}", &hex[..DIGEST_LENGTH])
            })
            .find(|alias| !self.reserved.contains(alias))
            .expect("hash selalu menemukan nama bebas");
        self.reserved.insert(alias.clone());
        self.aliases.insert(key, alias.clone());
        alias
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translator::{RequestContext, StreamState, Translator};
    use crate::wire::Format;

    // Alias diambil dari keluaran 9router v0.6.5.
    const READ: &str = "ns_read_07399553120473c312aeded5";
    const PATCH: &str = "ns_patch_4f96ae16bea9bd3e1753ae90";

    fn namespace(name: &str, tools: Value) -> Value {
        json!({ "type": "namespace", "name": name, "description": "Files", "tools": tools })
    }

    fn translate(body: &Value) -> Option<crate::translator::TranslatedRequest> {
        let ctx = RequestContext { model: "m", body, stream: true, provider: "groq" };
        Translator::builtin().translate_chat_request(Format::OpenaiResponses, Format::Openai, &ctx)
    }

    #[test]
    fn namespaced_tools_survive_the_round_trip() {
        let body = json!({
            "input": [
                { "type": "function_call", "call_id": "c1", "namespace": "mcp__files", "name": "read", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "c1", "output": "ok" },
                { "role": "user", "content": "hi" },
            ],
            "tools": [
                { "type": "function", "name": "shell", "parameters": { "type": "object", "properties": {} } },
                namespace("mcp__files", json!([
                    { "type": "function", "name": "read", "description": "Read", "strict": false },
                    { "type": "custom", "name": "patch", "description": "Patch" },
                ])),
                { "type": "web_search", "name": "web_search" },
            ],
            "tool_choice": { "type": "function", "namespace": "mcp__files", "name": "read" },
        });
        let out = translate(&body).unwrap();
        let names: Vec<_> =
            out.body["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["shell", READ, PATCH]);
        assert_eq!(out.body["tools"][1]["function"]["description"], "Namespace: mcp__files.\n\nFiles\n\nRead");
        assert_eq!(out.body["tool_choice"]["function"]["name"], READ);
        assert_eq!(out.body["messages"][0]["tool_calls"][0]["function"]["name"], READ);
        assert!(!out.body.to_string().contains("_responsesTools"));

        // Nama datang terpecah, dan model memakai ejaan `namespace.nama` untuk panggilan kedua.
        let mut state = StreamState { responses_tools: out.responses_tools.clone(), ..Default::default() };
        let call = |index: u64, id: Option<&str>, name: &str, args: &str| {
            json!({ "choices": [{ "delta": { "tool_calls": [{
                "index": index, "id": id, "function": { "name": name, "arguments": args },
            }] } }] })
        };
        let mut events = Vec::new();
        for chunk in [
            call(0, Some("a"), &READ[..10], ""),
            call(0, None, &READ[10..], ""),
            call(0, None, "", "{\"p\":1}"),
            call(1, Some("b"), "mcp__files.patch", "{\"input\":\"x\"}"),
            call(2, Some("c"), "shell", "{}"),
            json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
            Value::Null,
        ] {
            events.extend(
                crate::translator::responses_stream::openai_to_responses_frame(&mut state, &chunk).unwrap_or_default(),
            );
        }
        let output = &events.last().unwrap()["data"]["response"]["output"];
        assert_eq!(output[0]["type"], "function_call");
        assert_eq!((&output[0]["namespace"], &output[0]["name"]), (&json!("mcp__files"), &json!("read")));
        assert_eq!(output[0]["arguments"], "{\"p\":1}");
        assert_eq!(output[1]["type"], "custom_tool_call");
        assert_eq!((&output[1]["name"], &output[1]["input"]), (&json!("patch"), &json!("x")));
        assert_eq!(output[2]["name"], "shell");
        assert!(output[2].get("namespace").is_none());
    }

    #[test]
    fn contradicting_tools_are_refused() {
        let twice = json!({ "input": "hi", "tools": [namespace("a", json!([
            { "type": "function", "name": "x" }, { "type": "custom", "name": "x" },
        ]))] });
        assert!(translate(&twice).is_none());
        let unknown = json!({ "input": "hi", "tools": [], "tool_choice": { "type": "function", "namespace": "a", "name": "x" } });
        assert!(translate(&unknown).is_none());
        // Nama yang ada di dua namespace tidak boleh ditebak.
        let tool = json!([{ "type": "function", "name": "x" }]);
        let out = translate(&json!({ "input": "hi", "tools": [namespace("a", tool.clone()), namespace("b", tool)] })).unwrap();
        assert!(!out.responses_tools.namespaces.contains_key("x"));
        assert_eq!(out.responses_tools.namespaces["b.x"].namespace, "b");
    }
}
