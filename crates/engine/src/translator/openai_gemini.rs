//! Pasangan translator openai↔gemini (plus openai→vertex).
//!
//! Port dari `open-sse/translator/request/openai-to-gemini.js`,
//! `open-sse/translator/request/gemini-to-openai.js`,
//! `open-sse/translator/request/openai-to-vertex.js`,
//! `open-sse/translator/formats/gemini.js`, dan
//! `open-sse/translator/response/gemini-to-openai.js`.
//!
//! Semua fungsi murni: `serde_json::Value` masuk, `Value` keluar, tanpa panic,
//! tanpa state global (signature store di referensi diganti parameter).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::{Pair, RequestContext, StreamState, TranslatedRequest};
use crate::wire::Format;

// ===== Konstanta schema (salinan persis dari referensi) =====

/// `open-sse/translator/formats/gemini.js` — daftar keyword JSON Schema yang
/// ditolak protos Gemini. Salin persis; satu keyword terlewat = 400 INVALID_ARGUMENT.
pub const UNSUPPORTED_SCHEMA_CONSTRAINTS: &[&str] = &[
    // Basic constraints (not supported by Gemini API)
    "minLength", "maxLength", "exclusiveMinimum", "exclusiveMaximum",
    "minItems", "maxItems", "format", "multipleOf",
    // Array keywords the Gemini schema proto has no field for.
    "uniqueItems", "contains",
    // 2020-12 keywords with no Gemini equivalent
    "unevaluatedProperties", "unevaluatedItems", "contentSchema",
    // Tuple-array keywords; converted to items first, leftovers stripped
    "prefixItems", "additionalItems",
    // Claude rejects these in VALIDATED mode
    "default", "examples",
    // JSON Schema meta keywords
    "$schema", "$defs", "definitions", "const", "$ref", "$comment",
    // Annotation keywords (rejected by Gemini/Antigravity - e.g. MCP tool schemas set these)
    "deprecated", "readOnly", "writeOnly",
    // Object validation keywords (not supported)
    "additionalProperties", "propertyNames", "patternProperties", "enumDescriptions",
    // Complex schema keywords (handled by flattenAnyOfOneOf/mergeAllOf)
    "anyOf", "oneOf", "allOf", "not",
    // Dependency keywords (not supported)
    "dependencies", "dependentSchemas", "dependentRequired",
    // Other unsupported keywords
    "title", "optional", "deprecated", "if", "then", "else", "contentMediaType", "contentEncoding",
    // UI/Styling properties (from Cursor tools - NOT JSON Schema standard)
    "cornerRadius", "fillColor", "fontFamily", "fontSize", "fontWeight",
    "gap", "padding", "strokeColor", "strokeThickness", "textColor",
    // Non-standard annotation/error keywords used by some MCP tool schemas (#4283).
    "errorMessage", "errorMessages", "x-errorMessage", "x-errorMessages",
    "markdownDescription", "x-intellij-html-description",
    "x-taplo-info", "x-taplo", "doNotSuggest", "suggestSortText",
    "minProperties", "maxProperties",
];

/// `DEFAULT_SAFETY_SETTINGS` — semua kategori OFF supaya request tidak diblokir.
fn default_safety_settings() -> Value {
    json!([
        { "category": "HARM_CATEGORY_HATE_SPEECH", "threshold": "OFF" },
        { "category": "HARM_CATEGORY_DANGEROUS_CONTENT", "threshold": "OFF" },
        { "category": "HARM_CATEGORY_SEXUALLY_EXPLICIT", "threshold": "OFF" },
        { "category": "HARM_CATEGORY_HARASSMENT", "threshold": "OFF" },
        { "category": "HARM_CATEGORY_CIVIC_INTEGRITY", "threshold": "OFF" }
    ])
}

/// `DEFAULT_THINKING_AG_SIGNATURE` dari `open-sse/config/defaultThinkingSignature.js`.
const DEFAULT_THINKING_AG_SIGNATURE: &str = "EuwGCukGAXLI2nxwZIq54WWSoL/YN0P3TsDZ7zRnLi8g0S4aVr2HUGxvaHKySuY6HAVzcE0GPGjXrytLIldxthSvfxgUlJh6Qa9Z+Oj5QZBlYdg6HaJ6yuY5R7waE6rdwBsRf7Ft2j3DJ9rMi9qhWFqApewYtPhls3VHtuvND3l8Rm09+lbAXQs6KKWEWrxNLKTBkfpMgXhRERc/TQRMZu1twAablm6/Zk1tsYRvfWKLsNbeKF+CCojJdXJKvnR/8Ouuoa+Y2Ti20hcW7aZIIjZDFYPU//k6Ybmhg69J/imbFai2ckhfLaisqdDkdoIiBJScTOUvYqP6AE9d4MsydSC+UlhIMk4hoP76R8vUSCZRMkjOaDXstf/QoVZKbt94wyRZgAJ1G0BqI8L5ow86kLpA4wJEtxsRGymOE4bKUvApveBakYDNM9APkf+LbtbzWSseGjoZcSlycF9iN8Q2XNYKRrHbv3Lr5Y8JjdH/5y/6SHkNehTEZugaeGnSPSyCTWto1kQgHpxdWmhkLfJGNUGLmue7Mesj4TSms4J33mRpYVhNB/J333FCqIP0hr/E7BkkjEn7yZ4X7SQlh+xKPurapsnHRwiKmtsilmEFrnTE9iQr+pMr6M29qqFNv1tr5yumbaJw8JW9sB15tNsRv+dW6BjNanbsKz7HCgKUBc8tGy+7YuhXzAfViyRefcjK7eZW0Fbyt7AbybJTKz78W8NH7ye6LAwzOebXpeZ4D43fNIt8bKh26qgduSQv/7o+pAflkuqHZ99YWgHQ8h8OkZFi3eOiSYjsjhdZ/czWOdoPI/OnqIldzMPF5YlrKBLFX8VhRKVmqgsmWf5PHGulHhMkVlS+XG2UIseGy69ARa93D78Gsa+1n1kJr7EEB7Rh+27vUMxVYLdz1yMSvE5nalTAlg/ZeG8+XQ0cHuAI3KbQpHW2Q++RdXfm5JzD5WdJZUU+Zn8t8UUn85BH4RxZLeE0qJikgSsKoYVBc6YhiMjhPgkR95ReimY4Z0xCJdRo1gjexOFeODZMpQF6Yxnoic7IrdgsFA3iePTbFnPp3IAM1fAThWhXJUn3QInUOTd5o1qmTmn6REbL15g/JQNl+dqUoPkhleeb2V3kjqp1okmO3wMZbPknR3S1LZNmlS72/iBQUm+n2b/RCn4PjmM2";

/// `DEFAULT_THINKING_VERTEX_SIGNATURE` dari `open-sse/config/defaultThinkingSignature.js`.
const DEFAULT_THINKING_VERTEX_SIGNATURE: &str = "CloBjz1rX5+yg1ILh/Ag+suum5k1f/9m/hI0XDQ33lsQIYnOHLn9KZwN0C7E4jgep5MzZvz5Se1Z1xxYrA1+Iz0Il4tabBhaDfMKNa5dGdEA3KnikfjfIpMlPaAKaQGPPWtf2hodPdBgguiZqDn+Qz2LwGEqHVJ16LVBUpeSx7UnYBLSwio8cyNy0jPijOh5QXKLTeHVdO2tKKcCCrtG2JCW3dOSrW2qA8eyAg40iQUnMNECjbcjkqB1+zrab7jX9ILwg7L9OgqYAQGPPWtfT4nzaPzSkXePAa920abYxPs3fg/RHDlg8PUVFLa+ko6qOjt7nXJTMxN0cpCwUCFX7eHHcMnA6vApyA/rXvJiAABkHZ3HilAktXRtxr/thHU0H8/4H5gT3kzoQcq9aMznrKomd3ct0mFi0ioSKnOEfoY1Mrfj00p/ZWm0tT7Wrjcm3BQXZ+T9Vrb94k+6CjtcEBrGCq8BAY89a1/vTMczqwB1NP3HCCuBdnds2vDXkj6XAYaXjsjmik8tGqwMKHz8R9RAWsx6SO6pkGEpXXpRzAaUx6c+aofsL/z1xOcN7ArCAa6uEeQKEgNngZuCP05p4+9P95epVmgOjFa4KfsPnyg+NKUkEFmpPSDrIRyMT+xERlclVcCI98/u7i8a9+vTbgzl8TRFYryClNH37K1ye5i6kqSGDUcMyiEasjke5BxbUh3i6wqMAgGPPWtfk+A+iY38QAldu117FEkTIkzbYOIt67lk9c6Ou3Y3Ct8TFHFw5QwGfSFc0YWjeTFHdm9UdV5jPK35p6VfhiRSva3w2+JLIHb4jvv5HutZPOJ3yQTt/+hUDj80oMNMbwnxNZvCEdzKS+D9vwmTACAm5H0ZetBSH2gPJXnhhuQo9AegS3wIWVR2a5k643Vx9r4u4pOvij4476lxKswIHvqsjL4jnTzRCvd44G6dn7vD0ENGb1K/i+dMRQMcOBaOxPN0ynk9bKxXWRDbZ+Rhakfr+y74z+6eYCdRPVqO9I7s+riilFuRIfaQ+U6/vuVKGIWEVKCfZZi0z6H5Xgz1xmse0u0AsittDlIKxwEBjz1rX783A0vehvUeabRia+/pX46IsN5efTAxFEBUeUce3jLuXIghkMV2b8KNhUs2G0aZldDDewRQbkluQabBMDT82N5I7reJP0VZgLIKccCL5DoGv1J7YWM2npLMIgZ6aP8aSlT3PFFJ0IXbUZUrzduczmIm6nzAJf9zxmq1aIFYw8YrgW8RjUdy0UvUmRoBEShSGUrvsyaRTl7J//KJW5utIPunFMu53GPWLidCFHzM1QA3Cj1+4zv5UXajP/V92RQayWbzCvYBAY89a1+yzoVSWukUGH7kX71Tg9dx7HA7OyKYwnYaqekG98zJfcUM/3KoiiiotW5t4xYu//ksEl36bSWvUHsRnxGByg+3WYdnZqKg0AtdRB/EXbI5PsjvS5ko96bkjSuFkY3TjHGwAM2B94K6/t6OTE/NBbxCsY9sT4d+1sbFv/iyfmfCnfvJaSzGmC9CDWKy4iqQ/vBNWps9j1JXk0p5uPAYC2BaMkxl5xoTVZqI3zAuRtQF5JLmPPy+PdqOgFxMKcLGNhwp7dbhIFLF68vCYQ9CL0NnK2d3CFk1UFVYxsi1TsolR1xahe/Rxt5HZDz/z65nevrQ";

/// `DEFAULT_THINKING_GEMINI_CLI_SIGNATURE` dari `open-sse/config/defaultThinkingSignature.js`.
pub const DEFAULT_THINKING_GEMINI_CLI_SIGNATURE: &str = "CiQBjz1rX/AlslZWMe5RgBt4Tv9j4+YNZTTez+JH2/+5oAlICygKXgGPPWtf7/Sux9eLYap/bmYAdPqFThLXj+l7o0DLu/hdgU98MA9ZrlRDNHXx+T0tuY8AcnjPZbiDyOq2bE11Fjhsk6p5axqayaapC/Pt9GczcgIQf1z15WTxCeKWAPYKYQGPPWtfDYj0nlNFNoTlU39RC91Z16xFKJ2MLEmkm+NvimsoOJ6be3g2BssNPtJ/9BKDXRA5cVs17tBeeW72lH8TMB5999udtxHM2SiUsnWsrHlfVuGSCpNQQ+5REw8HNvEKkgEBjz1rXzBNWrqZGbjun55K+vgYPBhJO2qZ67uRWXUA5/qcU12U/mbi5XoA3swoxYE8LEXfZvFFC9WG/W28QNCA0Qd4Trk/WkWiAwZmB8a84Fs14rkv3wqyxwFavPkJorqurAfd2XzGiFy0sB0ITCOPYi1HzDGV5WfXk6b9k+jT66/RuzGa8EcSOWo/QtC3Bkhgowo4AY89a1/f/tw8A02zjIoK7JVDAbf8W4UfmbApJJhwXIiGtu1M0JItObx7g2reYqT+HHL2Q/R4VDc=";

// ===== Helper umum =====

/// `safeParseJSON(str, null)`: string di-parse, non-string diteruskan, gagal → null.
pub fn try_parse_json(value: &Value) -> Value {
    match value {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

/// Kondisi `isGemini4Model` di `providers/capabilities.js` —
/// Gemini 4 menghapus parameter sampling; meneruskannya malah ditolak.
pub fn is_gemini4_model(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m == "gemini-4" || m.starts_with("gemini-4-") || m.starts_with("gemini-4.")
}

// ===== Pembersihan JSON Schema (formats/gemini.js) =====

/// `removeUnsupportedKeywords`: hapus keyword yang tak didukung + semua vendor
/// extension `x-` (kecuali yang sudah ada di daftar yang di-rename... di referensi
/// `x-` dihapus semua; entri `x-...` di daftar hanya dokumentasi).
fn remove_unsupported_keywords(value: &mut Value) {
    match value {
        Value::Array(items) => {
            for item in items {
                remove_unsupported_keywords(item);
            }
        }
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                if UNSUPPORTED_SCHEMA_CONSTRAINTS.contains(&key.as_str()) || key.starts_with("x-") {
                    map.remove(&key);
                    continue;
                }
                if let Some(child) = map.get_mut(&key) {
                    remove_unsupported_keywords(child);
                }
            }
        }
        _ => {}
    }
}

/// `convertConstToEnum`: `const: X` → `enum: [X]`.
fn convert_const_to_enum(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.contains_key("const") && !map.contains_key("enum") {
                let c = map.remove("const").unwrap_or(Value::Null);
                map.insert("enum".into(), json!([c]));
            }
            for (_, child) in map.iter_mut() {
                convert_const_to_enum(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                convert_const_to_enum(item);
            }
        }
        _ => {}
    }
}

/// `convertEnumValuesToStrings`: nilai enum harus string + wajib punya `type:"string"`
/// kalau belum ada `type`, kalau tidak Gemini balas 400.
fn convert_enum_values_to_strings(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(items)) = map.get_mut("enum") {
                for item in items.iter_mut() {
                    *item = stringified(item);
                }
                if !map.contains_key("type") {
                    map.insert("type".into(), json!("string"));
                }
            }
            for (_, child) in map.iter_mut() {
                convert_enum_values_to_strings(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                convert_enum_values_to_strings(item);
            }
        }
        _ => {}
    }
}

fn stringified(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(s.clone()),
        other => Value::String(other.to_string()),
    }
}

/// `mergeAllOf`: gabung properties/required dari semua cabang allOf ke schema induk.
fn merge_all_of(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(branches)) = map.get("allOf") {
                let mut merged_properties = Map::new();
                let mut merged_required: Vec<Value> = Vec::new();
                for branch in branches {
                    if let Some(Value::Object(props)) = branch.get("properties") {
                        for (k, v) in props {
                            merged_properties.insert(k.clone(), v.clone());
                        }
                    }
                    if let Some(Value::Array(reqs)) = branch.get("required") {
                        for req in reqs {
                            if !merged_required.contains(req) {
                                merged_required.push(req.clone());
                            }
                        }
                    }
                }
                map.remove("allOf");
                if !merged_properties.is_empty() {
                    let existing = map
                        .get("properties")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let merged = match existing {
                        Value::Object(props) => {
                            let mut m = props;
                            for (k, v) in merged_properties {
                                m.insert(k, v);
                            }
                            Value::Object(m)
                        }
                        _ => Value::Object(merged_properties),
                    };
                    map.insert("properties".into(), merged);
                }
                if !merged_required.is_empty() {
                    let existing = map
                        .get("required")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut all = existing;
                    for req in merged_required {
                        if !all.contains(&req) {
                            all.push(req);
                        }
                    }
                    map.insert("required".into(), Value::Array(all));
                }
            }
            for (_, child) in map.iter_mut() {
                merge_all_of(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                merge_all_of(item);
            }
        }
        _ => {}
    }
}

/// `convertPrefixItems`: tuple validation → `items` (Gemini tak bisa menyatakan tuple,
/// dan array tanpa items ditolak "missing field").
fn convert_prefix_items(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(prefix)) = map.get("prefixItems") {
                let variants: Vec<Value> = prefix
                    .iter()
                    .filter(|s| s.get("type").and_then(Value::as_str) != Some("null"))
                    .cloned()
                    .collect();
                let has_items = map
                    .get("items")
                    .map(|i| i.as_object().map(|o| !o.is_empty()).unwrap_or(true))
                    .unwrap_or(false);
                if !has_items {
                    if variants.len() == 1 {
                        map.insert("items".into(), variants[0].clone());
                    } else if variants.len() > 1 {
                        map.insert("items".into(), json!({ "anyOf": variants }));
                    }
                }
                map.remove("prefixItems");
            }
            for (_, child) in map.iter_mut() {
                convert_prefix_items(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                convert_prefix_items(item);
            }
        }
        _ => {}
    }
}

/// `selectBest`: pilih schema terbaik dari anyOf/oneOf (object > array > scalar lain).
fn select_best(items: &[Value]) -> usize {
    let mut best_idx = 0usize;
    let mut best_score: i32 = -1;
    for (i, item) in items.iter().enumerate() {
        let mut score = 0i32;
        let ty = item.get("type").and_then(Value::as_str);
        if ty == Some("object") || item.get("properties").is_some() {
            score = 3;
        } else if ty == Some("array") || item.get("items").is_some() {
            score = 2;
        } else if let Some(t) = ty {
            if t != "null" {
                score = 1;
            }
        }
        if score > best_score {
            best_score = score;
            best_idx = i;
        }
    }
    best_idx
}

/// `flattenAnyOfOneOf`: pilih satu cabang terbaik, buang sisanya.
fn flatten_any_of_one_of(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in ["anyOf", "oneOf"] {
                if let Some(Value::Array(items)) = map.get(key) {
                    let non_null: Vec<Value> = items
                        .iter()
                        .filter(|s| s.get("type").and_then(Value::as_str) != Some("null"))
                        .cloned()
                        .collect();
                    if !non_null.is_empty() {
                        let selected = non_null[select_best(&non_null)].clone();
                        map.remove(key);
                        if let Some(selected_obj) = selected.as_object() {
                            for (k, v) in selected_obj {
                                map.insert(k.clone(), v.clone());
                            }
                        }
                    } else {
                        map.remove(key);
                    }
                }
            }
            for (_, child) in map.iter_mut() {
                flatten_any_of_one_of(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                flatten_any_of_one_of(item);
            }
        }
        _ => {}
    }
}

/// `flattenTypeArrays`: `type: ["null","string"]` → `type: "string"` dsb.
fn flatten_type_arrays(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(types)) = map.get_mut("type") {
                let non_null: Vec<Value> = types
                    .iter()
                    .filter(|t| t.as_str() != Some("null"))
                    .cloned()
                    .collect();
                if non_null.is_empty() {
                    map.insert("type".into(), json!("string"));
                } else if non_null.len() == 1 {
                    map.insert("type".into(), non_null[0].clone());
                } else {
                    let names: Vec<&str> = non_null.iter().filter_map(Value::as_str).collect();
                    let has_properties = map.contains_key("properties");
                    let has_items = map
                        .get("items")
                        .and_then(Value::as_object)
                        .map(|o| !o.is_empty())
                        .unwrap_or(false);
                    let items_type = map
                        .get("items")
                        .and_then(|i| i.get("type"))
                        .and_then(Value::as_str);
                    let chosen = if has_properties && names.contains(&"object") {
                        "object"
                    } else if has_items
                        && items_type.is_some()
                        && names.contains(&"array")
                    {
                        "array"
                    } else if names.contains(&"string") {
                        "string"
                    } else if names.contains(&"number") {
                        "number"
                    } else if names.contains(&"integer") {
                        "integer"
                    } else if names.contains(&"boolean") {
                        "boolean"
                    } else {
                        names[0]
                    };
                    map.insert("type".into(), json!(chosen));
                }
            }
            for (_, child) in map.iter_mut() {
                flatten_type_arrays(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                flatten_type_arrays(item);
            }
        }
        _ => {}
    }
}

/// `ensureObjectType`: properti tanpa `type` implisit object → eksplisit.
fn ensure_object_type(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.contains_key("properties") && !map.contains_key("type") {
                map.insert("type".into(), json!("object"));
            }
            let entries: Vec<(String, Value)> =
                map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            for (key, mut child) in entries {
                if !child.is_object() {
                    continue;
                }
                if key == "properties" {
                    if let Value::Object(_) = child {
                        let props: Vec<(String, Value)> = child
                            .as_object()
                            .unwrap()
                            .iter()
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect();
                        let mut props_map = Map::new();
                        for (pk, mut pv) in props {
                            ensure_object_type(&mut pv);
                            props_map.insert(pk, pv);
                        }
                        child = Value::Object(props_map);
                        map.insert(key, child);
                        continue;
                    }
                }
                ensure_object_type(&mut child);
                map.insert(key, child);
            }
        }
        Value::Array(items) => {
            for item in items {
                ensure_object_type(item);
            }
        }
        _ => {}
    }
}

/// `ensureArrayItems`: setiap `type:"array"` wajib punya `items` ber-tipe.
fn ensure_array_items(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let is_array = map.get("type").and_then(Value::as_str) == Some("array");
            if is_array {
                let needs_default = match map.get("items") {
                    None => true,
                    Some(Value::Object(o)) => o.is_empty() || !o.contains_key("type"),
                    Some(_) => false,
                };
                if needs_default {
                    match map.get_mut("items") {
                        Some(Value::Object(o)) if !o.is_empty() && !o.contains_key("type") => {
                            o.insert(
                                "type".into(),
                                json!(if o.contains_key("properties") {
                                    "object"
                                } else if o.contains_key("items") {
                                    "array"
                                } else {
                                    "string"
                                }),
                            );
                        }
                        _ => {
                            map.insert("items".into(), json!({ "type": "string" }));
                        }
                    }
                }
            }
            for (_, child) in map.iter_mut() {
                ensure_array_items(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                ensure_array_items(item);
            }
        }
        _ => {}
    }
}

/// `enforceTypeConstraints`: predikat protos Gemini —
/// `items` hanya boleh pada `type:"array"`, `properties`/`required` hanya pada `type:"object"`.
fn enforce_type_constraints(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (_, child) in map.iter_mut() {
                enforce_type_constraints(child);
            }
            let ty_owned = map.get("type").and_then(Value::as_str).map(str::to_string);
            if ty_owned.as_deref() == Some("array") {
                map.remove("properties");
                map.remove("required");
                match map.get_mut("items") {
                    Some(Value::Object(o)) if !o.is_empty() && !o.contains_key("type") => {
                        o.insert(
                            "type".into(),
                            json!(if o.contains_key("properties") {
                                "object"
                            } else if o.contains_key("items") {
                                "array"
                            } else {
                                "string"
                            }),
                        );
                    }
                    _ => {
                        map.insert("items".into(), json!({ "type": "string" }));
                    }
                }
            } else {
                map.remove("items");
            }
            if ty_owned.as_deref() != Some("object") {
                map.remove("properties");
                map.remove("required");
            }
        }
        Value::Array(items) => {
            for item in items {
                enforce_type_constraints(item);
            }
        }
        _ => {}
    }
}

/// `cleanupRequired`: buang nama required yang tak ada di properties.
fn cleanup_required(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let (Some(Value::Array(required)), Some(Value::Object(properties))) =
                (map.get("required").cloned(), map.get("properties"))
            {
                let valid: Vec<Value> = required
                    .iter()
                    .filter(|field| {
                        properties
                            .contains_key(field.as_str().unwrap_or_default())
                    })
                    .cloned()
                    .collect();
                if valid.is_empty() {
                    map.remove("required");
                } else {
                    map.insert("required".into(), Value::Array(valid));
                }
            }
            for (_, child) in map.iter_mut() {
                cleanup_required(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                cleanup_required(item);
            }
        }
        _ => {}
    }
}

const REASON_PLACEHOLDER: &str = "Brief explanation of why you are calling this tool";

/// `addPlaceholders`: schema `{}` atau object tanpa properties butuh placeholder
/// `reason` (kebutuhan Antigravity).
fn add_placeholders(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                *value = json!({
                    "type": "object",
                    "properties": {
                        "reason": { "type": "string", "description": REASON_PLACEHOLDER }
                    },
                    "required": ["reason"]
                });
                return;
            }
            if map.get("type").and_then(Value::as_str) == Some("object") {
                let empty_props = map
                    .get("properties")
                    .and_then(Value::as_object)
                    .map(|p| p.is_empty())
                    .unwrap_or(true);
                if empty_props {
                    map.insert(
                        "properties".into(),
                        json!({
                            "reason": { "type": "string", "description": REASON_PLACEHOLDER }
                        }),
                    );
                    map.insert("required".into(), json!(["reason"]));
                }
            }
            for (_, child) in map.iter_mut() {
                add_placeholders(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                add_placeholders(item);
            }
        }
        _ => {}
    }
}

/// `cleanJSONSchemaForAntigravity` — pipeline 6 fase referensi.
pub fn clean_json_schema_for_antigravity(schema: &Value) -> Value {
    if !schema.is_object() {
        // Referensi mengembalikan input apa adanya untuk non-object.
        return schema.clone();
    }
    let mut cleaned = schema.clone();
    convert_const_to_enum(&mut cleaned);
    convert_enum_values_to_strings(&mut cleaned);
    merge_all_of(&mut cleaned);
    convert_prefix_items(&mut cleaned);
    flatten_any_of_one_of(&mut cleaned);
    flatten_type_arrays(&mut cleaned);
    ensure_object_type(&mut cleaned);
    ensure_array_items(&mut cleaned);
    remove_unsupported_keywords(&mut cleaned);
    cleanup_required(&mut cleaned);
    add_placeholders(&mut cleaned);
    enforce_type_constraints(&mut cleaned);
    cleaned
}

// ===== openai → gemini =====

/// Sanitasi nama fungsi untuk Gemini API:
/// harus mulai `[a-zA-Z_]`, lanjut `[a-zA-Z0-9_.:-]`, maksimal 64 karakter.
fn sanitize_gemini_function_name(name: &str) -> String {
    if name.is_empty() {
        return "_unknown".into();
    }
    let mut sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if !sanitized
        .chars()
        .next()
        .map(|c| c.is_ascii_alphabetic() || c == '_')
        .unwrap_or(false)
    {
        sanitized.insert(0, '_');
    }
    sanitized.chars().take(64).collect()
}

/// Uniquifier id tool-call per OCCURRENCE (#4532): Gemini menolak id duplikat
/// di seluruh history. Id yang sudah unik diteruskan apa adanya.
struct ToolCallIdUniquifier {
    used: HashSet<String>,
    /// Suffix berikutnya per id dasar, supaya id duplikat tidak memicu probing kuadratik.
    next_suffix: HashMap<String, u32>,
}

impl ToolCallIdUniquifier {
    fn new() -> Self {
        Self { used: HashSet::new(), next_suffix: HashMap::new() }
    }

    fn next(&mut self, id: &str) -> String {
        if id.is_empty() {
            return id.into();
        }
        if self.used.insert(id.to_string()) {
            return id.into();
        }
        let n = self.next_suffix.entry(id.to_string()).or_insert(2);
        let mut candidate = format!("{id}-{n}");
        while self.used.contains(&candidate) {
            *n += 1;
            candidate = format!("{id}-{n}");
        }
        *n += 1;
        self.used.insert(candidate.clone());
        candidate
    }
}

/// `extractTextContent`: gabung blok `{type:"text"}` menjadi satu string.
fn extract_text_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// `convertOpenAIContentToParts`: string / blok text / image / audio / file → parts Gemini.
fn convert_openai_content_to_parts(content: &Value) -> Vec<Value> {
    let mut parts: Vec<Value> = Vec::new();
    match content {
        Value::String(s) => parts.push(json!({ "text": s })),
        Value::Array(items) => {
            for item in items {
                let ty = item.get("type").and_then(Value::as_str);
                match ty {
                    Some("text") => {
                        parts.push(json!({ "text": item.get("text").cloned().unwrap_or(Value::Null) }));
                    }
                    Some("image_url") => {
                        let url = item
                            .pointer("/image_url/url")
                            .and_then(Value::as_str);
                        if let Some(url) = url {
                            if let Some(rest) = url.strip_prefix("data:") {
                                if let Some(comma) = rest.find(',') {
                                    // `url.substring(5)` referensi → mime sampai koma, data setelah koma.
                                    let mime_part = &rest[..comma];
                                    let data = &rest[comma + 1..];
                                    let mime_type = mime_part.split(';').next().unwrap_or("");
                                    parts.push(json!({
                                        "inlineData": { "mime_type": mime_type, "data": data }
                                    }));
                                }
                            } else if url.starts_with("http://") || url.starts_with("https://") {
                                parts.push(json!({
                                    "fileData": { "fileUri": url, "mimeType": "image/*" }
                                }));
                            }
                        }
                    }
                    Some("input_audio") => {
                        if let Some(data) = item.pointer("/input_audio/data").and_then(Value::as_str)
                        {
                            let format = item
                                .pointer("/input_audio/format")
                                .and_then(Value::as_str)
                                .unwrap_or("wav");
                            let mime_type = if format == "mp3" {
                                "audio/mpeg".to_string()
                            } else {
                                format!("audio/{format}")
                            };
                            parts.push(json!({
                                "inlineData": { "mime_type": mime_type, "data": data }
                            }));
                        }
                    }
                    Some("audio_url") => {
                        if let Some(url) =
                            item.pointer("/audio_url/url").and_then(Value::as_str)
                        {
                            if let Some(rest) = url.strip_prefix("data:") {
                                if let Some(comma) = rest.find(',') {
                                    let mime_part = &rest[..comma];
                                    let data = &rest[comma + 1..];
                                    let mime_type = mime_part.split(';').next().unwrap_or("");
                                    parts.push(json!({
                                        "inlineData": { "mime_type": mime_type, "data": data }
                                    }));
                                }
                            }
                        }
                    }
                    Some("file") => {
                        if let Some(url) =
                            item.pointer("/file/file_data").and_then(Value::as_str)
                        {
                            if let Some(rest) = url.strip_prefix("data:") {
                                if let Some(comma) = rest.find(',') {
                                    let mime_part = &rest[..comma];
                                    let data = &rest[comma + 1..];
                                    let mime_type = mime_part.split(';').next().unwrap_or("");
                                    parts.push(json!({
                                        "inlineData": { "mime_type": mime_type, "data": data }
                                    }));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    parts
}

/// Nama fallback untuk functionResponse: potong dua segmen terakhir dari id
/// (`call-weather-123` → `call-weather`) — heuristik referensi.
fn fallback_name_from_id(id: &str) -> String {
    let parts: Vec<&str> = id.split('-').collect();
    if parts.len() > 2 {
        parts[..parts.len() - 2].join("-")
    } else {
        id.to_string()
    }
}

/// Part functionResponse dengan payload yang di-sanitize (`$ref` → `_ref`,
/// rekursif; Cloud Code menolak `$ref` di functionResponse.response).
fn sanitize_function_response_payload(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(sanitize_function_response_payload)
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, val) in map {
                let renamed = if key == "$ref" { "_ref" } else { key.as_str() };
                out.insert(renamed.into(), sanitize_function_response_payload(val));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `normalizeGeminiContents`: merge turn role sama, buang parts kosong,
/// sanitize functionResponse, pastikan turn awal user & turn akhir bukan model.
fn normalize_gemini_contents(contents: &[Value], model: &str, fr_last: bool) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();

    for content in contents {
        let role = match content.get("role").and_then(Value::as_str) {
            Some(r) => r,
            None => continue,
        };
        let raw_parts = match content.get("parts").and_then(Value::as_array) {
            Some(p) => p,
            None => continue,
        };
        let mut parts: Vec<Value> = Vec::new();
        for part in raw_parts {
            let is_function_response = part.get("functionResponse").is_some();
            let empty = part.as_object().map(|o| o.is_empty()).unwrap_or(true);
            if empty {
                continue;
            }
            if is_function_response {
                let mut sanitized = part.clone();
                if let Some(response) = sanitized
                    .pointer_mut("/functionResponse/response")
                    .filter(|r| r.is_object())
                {
                    *response = sanitize_function_response_payload(response);
                }
                parts.push(sanitized);
            } else {
                parts.push(part.clone());
            }
        }
        if parts.is_empty() {
            continue;
        }
        // Merge ke turn sebelumnya kalau role sama.
        if let Some(last) = out.last_mut() {
            if last.get("role").and_then(Value::as_str) == Some(role) {
                if let Some(last_parts) = last.get_mut("parts").and_then(Value::as_array_mut) {
                    last_parts.extend(parts);
                    if fr_last && role == "user" {
                        move_function_responses_last(last_parts);
                    }
                    continue;
                }
            }
        }
        out.push(json!({ "role": role, "parts": parts }));
    }

    // Turn pertama harus user; kalau bukan, sisipkan prompt placeholder.
    if let Some(first) = out.first() {
        if first.get("role").and_then(Value::as_str) != Some("user") {
            out.insert(0, json!({ "role": "user", "parts": [{ "text": "..." }] }));
        }
    }

    // Turn terakhir model → butuh penutup user (prefill/langsung balas functionCall).
    if let Some(last) = out.last() {
        if last.get("role").and_then(Value::as_str) == Some("model") {
            let fn_calls: Vec<Value> = last
                .get("parts")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter(|p| p.get("functionCall").is_some())
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if !fn_calls.is_empty() {
                let mut responses: Vec<Value> = Vec::new();
                for call_part in &fn_calls {
                    let call = call_part.get("functionCall").cloned().unwrap_or(json!({}));
                    let mut fr = json!({
                        "name": call.get("name").and_then(Value::as_str).unwrap_or("tool"),
                        "response": { "result": "Continue." }
                    });
                    if let Some(id) = call.get("id") {
                        if !id.is_null() {
                            fr["id"] = id.clone();
                        }
                    }
                    responses.push(json!({ "functionResponse": fr }));
                }
                out.push(json!({ "role": "user", "parts": responses }));
            } else {
                out.push(json!({ "role": "user", "parts": [{ "text": "Continue." }] }));
            }
        }
    }

    let _ = model;
    out
}

/// `moveFunctionResponsesLast` (#4802): Gemini 4 menolak user turn yang
/// berakhiran bukan functionResponse.
fn move_function_responses_last(parts: &mut Vec<Value>) {
    let responses: Vec<Value> = parts
        .iter()
        .filter(|p| p.get("functionResponse").is_some())
        .cloned()
        .collect();
    if responses.is_empty() {
        return;
    }
    let mut reordered: Vec<Value> = parts
        .iter()
        .filter(|p| p.get("functionResponse").is_none())
        .cloned()
        .collect();
    reordered.extend(responses);
    *parts = reordered;
}

/// `openaiToGeminiBase` — inti translasi openai → Gemini.
fn openai_to_gemini_base(
    model: &str,
    body: &Value,
    signature: &str,
) -> Value {
    let mut result = json!({
        "model": model,
        "contents": [],
        "generationConfig": {},
        "safetySettings": default_safety_settings()
    });

    // Gemini 4 menghapus parameter sampling; meneruskannya gagal.
    let allow_sampling = !is_gemini4_model(model);
    let mut generation_config = Map::new();
    if allow_sampling {
        if let Some(temperature) = body.get("temperature") {
            generation_config.insert("temperature".into(), temperature.clone());
        }
        if let Some(top_p) = body.get("top_p") {
            generation_config.insert("topP".into(), top_p.clone());
        }
        if let Some(top_k) = body.get("top_k") {
            generation_config.insert("topK".into(), top_k.clone());
        }
    }
    if let Some(max_tokens) = body.get("max_tokens") {
        generation_config.insert("maxOutputTokens".into(), max_tokens.clone());
    }
    result["generationConfig"] = Value::Object(generation_config);

    let messages: Vec<Value> = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // Peta tool_call_id → nama tool (fallback saat functionResponse tak menyebut nama).
    let mut tc_id_to_name: HashMap<String, String> = HashMap::new();
    for msg in &messages {
        if msg.get("role").and_then(Value::as_str) == Some("assistant") {
            if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
                for tc in tool_calls {
                    if tc.get("type").and_then(Value::as_str) == Some("function") {
                        if let (Some(id), Some(name)) = (
                            tc.get("id").and_then(Value::as_str),
                            tc.pointer("/function/name").and_then(Value::as_str),
                        ) {
                            tc_id_to_name.insert(id.to_string(), name.to_string());
                        }
                    }
                }
            }
        }
    }

    // Antrean hasil tool per id (#4273): satu id bisa dipakai dua hasil tool berbeda;
    // tiap functionCall mengambil hasil paling lama yang belum dikonsumsi.
    let mut tool_responses: HashMap<String, Vec<Value>> = HashMap::new();
    for msg in &messages {
        if msg.get("role").and_then(Value::as_str) == Some("tool") {
            if let (Some(id), Some(content)) = (
                msg.get("tool_call_id").and_then(Value::as_str),
                msg.get("content"),
            ) {
                tool_responses
                    .entry(id.to_string())
                    .or_default()
                    .push(content.clone());
            }
        }
    }
    let mut tool_response_cursor: HashMap<String, usize> = HashMap::new();

    let mut tool_call_uniquifier = ToolCallIdUniquifier::new();

    for (index, msg) in messages.iter().enumerate() {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        let content = msg.get("content").cloned().unwrap_or(Value::Null);

        // System → systemInstruction (kecuali jadi satu-satunya message).
        if role == "system" && messages.len() > 1 {
            let text = match &content {
                Value::String(s) => s.clone(),
                other => extract_text_content(other),
            };
            result["systemInstruction"] =
                json!({ "role": "user", "parts": [{ "text": text }] });
            continue;
        }

        if role == "user" || (role == "system" && messages.len() == 1) {
            let parts = convert_openai_content_to_parts(&content);
            if !parts.is_empty() {
                result["contents"]
                    .as_array_mut()
                    .expect("contents array")
                    .push(json!({ "role": "user", "parts": parts }));
            }
            continue;
        }

        if role == "assistant" {
            let mut parts: Vec<Value> = Vec::new();

            // Reasoning → part thought + signature sintetis.
            if let Some(reasoning) = msg.get("reasoning_content").and_then(Value::as_str) {
                parts.push(json!({ "thought": true, "text": reasoning }));
                parts.push(json!({ "thoughtSignature": signature, "text": "" }));
            }

            if let Some(text) = match &content {
                Value::String(s) => Some(s.clone()),
                other => {
                    let t = extract_text_content(other);
                    if t.is_empty() { None } else { Some(t) }
                }
            } {
                if !text.is_empty() {
                    parts.push(json!({ "text": text }));
                }
            }

            let tool_calls: Vec<Value> = msg
                .get("tool_calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            if !tool_calls.is_empty() {
                let mut tool_call_ids: Vec<(Option<String>, String, Option<String>)> = Vec::new();
                let mut first_function_call_seen = false;
                for tc in &tool_calls {
                    if tc.get("type").and_then(Value::as_str) != Some("function") {
                        continue;
                    }
                    let args = try_parse_json(
                        tc.pointer("/function/arguments").unwrap_or(&Value::String("{}".into())),
                    );
                    let orig_id = tc.get("id").and_then(Value::as_str);
                    // Signature lookup tetap pakai id asli supaya cache ketemu.
                    let call_sig = if first_function_call_seen {
                        None
                    } else {
                        Some(signature)
                    };
                    first_function_call_seen = true;
                    let emit_id = tool_call_uniquifier.next(orig_id.unwrap_or(""));

                    let mut part = json!({
                        "functionCall": {
                            "id": emit_id,
                            "name": sanitize_gemini_function_name(
                                tc.pointer("/function/name").and_then(Value::as_str).unwrap_or(""),
                            ),
                            "args": args
                        }
                    });
                    if let Some(sig) = call_sig {
                        part["thoughtSignature"] = json!(sig);
                    }
                    parts.push(part);
                    tool_call_ids.push((
                        orig_id.map(str::to_string),
                        emit_id,
                        tc.pointer("/function/name")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    ));
                }

                if !parts.is_empty() {
                    result["contents"]
                        .as_array_mut()
                        .expect("contents array")
                        .push(json!({ "role": "model", "parts": parts }));
                }

                // functionResponse menyusul hanya kalau ada hasil tool nyata
                // atau turn ini bukan turn terakhir.
                let is_intermediate = index < messages.len() - 1;
                let has_actual_responses = tool_call_ids.iter().any(|(orig_id, _, _)| {
                    orig_id
                        .as_deref()
                        .and_then(|oid| {
                            let queue = tool_responses.get(oid)?;
                            let cursor = tool_response_cursor.entry(oid.to_string()).or_insert(0);
                            Some(*cursor < queue.len())
                        })
                        .unwrap_or(false)
                });

                if has_actual_responses || is_intermediate {
                    let mut tool_parts: Vec<Value> = Vec::new();
                    for (orig_id, emit_id, call_name) in &tool_call_ids {
                        // Konten diresolve pada id ASLI, konsumsi hasil tertua.
                        let resp = orig_id
                            .as_deref()
                            .and_then(|id| {
                                let queue = tool_responses.get(id)?;
                                let cursor = tool_response_cursor.entry(id.to_string()).or_insert(0);
                                if *cursor < queue.len() {
                                    let r = queue[*cursor].clone();
                                    *cursor += 1;
                                    Some(r)
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(Value::String(String::new()));

                        // Nama dari call ini, bukan peta global yang bisa tertimpa.
                        let name = call_name
                            .clone()
                            .or_else(|| orig_id.as_deref().and_then(|id| tc_id_to_name.get(id).cloned()))
                            .unwrap_or_else(|| {
                                fallback_name_from_id(orig_id.as_deref().unwrap_or(""))
                            });

                        let mut parsed = try_parse_json(&resp);
                        if parsed.is_null() {
                            parsed = json!({ "result": resp });
                        } else if !parsed.is_object() {
                            parsed = json!({ "result": parsed });
                        }
                        tool_parts.push(json!({
                            "functionResponse": {
                                "id": emit_id,
                                "name": sanitize_gemini_function_name(&name),
                                "response": { "result": parsed }
                            }
                        }));
                    }
                    if !tool_parts.is_empty() {
                        result["contents"]
                            .as_array_mut()
                            .expect("contents array")
                            .push(json!({ "role": "user", "parts": tool_parts }));
                    }
                }
            } else if !parts.is_empty() {
                result["contents"]
                    .as_array_mut()
                    .expect("contents array")
                    .push(json!({ "role": "model", "parts": parts }));
            }
        }
    }

    // Tools → functionDeclarations. Terima format Claude (name + input_schema)
    // dan format OpenAI (type: "function").
    let tools: Vec<Value> = body
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !tools.is_empty() {
        let mut function_declarations: Vec<Value> = Vec::new();
        for t in &tools {
            let (name, description, parameters) = if t.get("name").is_some() && t.get("input_schema").is_some() {
                (
                    t.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    t.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
                    t.get("input_schema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                )
            } else if t.get("type").and_then(Value::as_str) == Some("function") && t.get("function").is_some() {
                let f = t.get("function").expect("function");
                (
                    f.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    f.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
                    f.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                )
            } else {
                continue;
            };
            function_declarations.push(json!({
                "name": sanitize_gemini_function_name(&name),
                "description": description,
                "parameters": clean_json_schema_for_antigravity(&parameters)
            }));
        }
        if !function_declarations.is_empty() {
            result["tools"] = json!([{ "functionDeclarations": function_declarations }]);
        }
    }

    let fr_last = is_gemini4_model(model);
    let contents = result["contents"].as_array().expect("contents array").clone();
    let normalized = normalize_gemini_contents(&contents, model, fr_last);
    result["contents"] = Value::Array(normalized);
    result
}

/// `openaiToGeminiRequest`.
pub fn openai_to_gemini_request(model: &str, body: &Value, _stream: bool) -> Value {
    openai_to_gemini_base(model, body, DEFAULT_THINKING_AG_SIGNATURE)
}

/// `openaiToGeminiCLIRequest` (dipakai pasangan antigravity): base Gemini CLI
/// + pembersihan ulang schema tools.
pub fn openai_to_gemini_cli_request(model: &str, body: &Value) -> Value {
    let mut gemini = openai_to_gemini_base(model, body, DEFAULT_THINKING_GEMINI_CLI_SIGNATURE);
    if let Some(decls) = gemini
        .pointer_mut("/tools/0/functionDeclarations")
        .and_then(Value::as_array_mut)
    {
        for fn_decl in decls {
            if let Some(params) = fn_decl.get_mut("parameters") {
                *params = clean_json_schema_for_antigravity(params);
            }
        }
    }
    gemini
}

/// `openaiToVertexRequest`: translasi Gemini + strip `id` functionCall/functionResponse
/// (Vertex menolaknya) + tukar signature ke versi Vertex-native.
pub fn openai_to_vertex_request(model: &str, body: &Value, stream: bool) -> Value {
    let mut gemini = openai_to_gemini_request(model, body, stream);
    post_process_for_vertex(&mut gemini);
    gemini
}

fn post_process_for_vertex(body: &mut Value) {
    let Some(contents) = body.get_mut("contents").and_then(Value::as_array_mut) else {
        return;
    };
    for turn in contents.iter_mut() {
        let Some(parts) = turn.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut() {
            if part.get("thoughtSignature").is_some() {
                part["thoughtSignature"] = json!(DEFAULT_THINKING_VERTEX_SIGNATURE);
            }
            if let Some(call) = part.get_mut("functionCall") {
                if let Some(obj) = call.as_object_mut() {
                    obj.remove("id");
                }
            }
            if let Some(resp) = part.get_mut("functionResponse") {
                if let Some(obj) = resp.as_object_mut() {
                    obj.remove("id");
                }
            }
        }
    }
}

// ===== gemini → openai =====

/// `encodeDataUri`.
fn encode_data_uri(mime_type: &str, base64_data: &str) -> String {
    format!("data:{mime_type};base64,{base64_data}")
}

/// `toOpenAIFinish("gemini")`: STOP→stop, MAX_TOKENS→length,
/// SAFETY/RECITATION/BLOCKLIST/PROHIBITED_CONTENT→content_filter, lainnya→stop.
fn to_openai_finish(reason: &str) -> &'static str {
    match reason.to_ascii_uppercase().as_str() {
        "STOP" => "stop",
        "MAX_TOKENS" => "length",
        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" => "content_filter",
        _ => "stop",
    }
}

/// `toOpenAIUsage("gemini")` — map token Gemini → OpenAI.
fn to_openai_usage(raw: &Value) -> Option<Value> {
    let n = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
    let prompt = n(raw, "promptTokenCount");
    let thoughts = n(raw, "thoughtsTokenCount");
    let total = n(raw, "totalTokenCount");
    let mut candidates = n(raw, "candidatesTokenCount");
    if candidates == 0 && total > 0 {
        candidates = total.saturating_sub(prompt + thoughts);
    }
    let cached = n(raw, "cachedContentTokenCount");

    let mut usage = json!({
        "prompt_tokens": prompt,
        "completion_tokens": candidates + thoughts,
        "total_tokens": total
    });
    if cached > 0 {
        usage["prompt_tokens_details"] = json!({ "cached_tokens": cached });
    }
    if thoughts > 0 {
        usage["completion_tokens_details"] = json!({ "reasoning_tokens": thoughts });
    }
    Some(usage)
}

/// `buildChunk`: satu chunk chat.completion.chunk; caller yang isi id/created/model.
fn build_chunk(id: &str, created: i64, model: &str, delta: Value, finish_reason: Option<&str>) -> Value {
    json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason
        }]
    })
}

/// `geminiToOpenAIResponse` — satu frame SSE Gemini → nol/lebih chunk OpenAI.
/// Return `None` = frame dibuang.
pub fn gemini_to_openai_response(state: &mut StreamState, chunk: &Value) -> Option<Vec<Value>> {
    let response = match chunk.get("response") {
        Some(r) if r.is_object() => r.clone(),
        _ => chunk.clone(),
    };
    let Some(candidate) = response.pointer("/candidates/0") else {
        return None;
    };

    let mut results: Vec<Value> = Vec::new();
    let created = 0i64; // ponytail: created=epoch harus diisi executor; translator murni tidak melihat jam.
    let created_ref = created;

    if state.message_id.is_none() {
        state.message_id = Some(
            response
                .get("responseId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| "msg_0".to_string()),
        );
        state.model = response
            .get("modelVersion")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| state.model.clone());
        results.push(build_chunk(
            &format!("chatcmpl-{}", state.message_id.clone().unwrap_or_default()),
            created_ref,
            state.model.as_deref().unwrap_or("gemini"),
            json!({ "role": "assistant" }),
            None,
        ));
    }

    let parts: Vec<Value> = candidate
        .pointer("/content/parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut pending_signature: Option<String> = None;
    let mut tool_call_index = state.tool_call_index;

    for part in &parts {
        let has_signature = part
            .get("thoughtSignature")
            .or_else(|| part.get("thought_signature"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);

        if let Some(sig) = has_signature {
            let text = part.get("text").and_then(Value::as_str).unwrap_or("");
            let has_text_content = part.get("text").is_some() && !text.is_empty();
            let has_function_call = part.get("functionCall").is_some();

            if !has_text_content && !has_function_call {
                pending_signature = Some(sig);
                continue;
            }

            if has_text_content {
                let delta = if is_thought {
                    json!({ "reasoning_content": text })
                } else {
                    json!({ "content": text })
                };
                results.push(build_chunk(
                    &format!("chatcmpl-{}", state.message_id.clone().unwrap_or_default()),
                    created_ref,
                    state.model.as_deref().unwrap_or("gemini"),
                    delta,
                    None,
                ));
            }

            if has_function_call {
                if let Some(fc) = part.get("functionCall") {
                    let entry =
                        emit_function_call(fc, &mut tool_call_index, state, Some(sig.as_str()));
                    results.push(build_chunk(
                        &format!("chatcmpl-{}", state.message_id.clone().unwrap_or_default()),
                        created_ref,
                        state.model.as_deref().unwrap_or("gemini"),
                        json!({ "tool_calls": [entry] }),
                        None,
                    ));
                    state.gemini_tool_call_count += 1;
                    pending_signature = None;
                }
            }
            continue;
        }

        if let Some(text) = part.get("text").and_then(Value::as_str) {
            if !text.is_empty() {
                let delta = if is_thought {
                    json!({ "reasoning_content": text })
                } else {
                    json!({ "content": text })
                };
                results.push(build_chunk(
                    &format!("chatcmpl-{}", state.message_id.clone().unwrap_or_default()),
                    created_ref,
                    state.model.as_deref().unwrap_or("gemini"),
                    delta,
                    None,
                ));
            }
        }

        if let Some(fc) = part.get("functionCall") {
            let sig = pending_signature.clone();
            let entry = emit_function_call(fc, &mut tool_call_index, state, sig.as_deref());
            results.push(build_chunk(
                &format!("chatcmpl-{}", state.message_id.clone().unwrap_or_default()),
                created_ref,
                state.model.as_deref().unwrap_or("gemini"),
                json!({ "tool_calls": [entry] }),
                None,
            ));
            state.gemini_tool_call_count += 1;
            pending_signature = None;
        }

        if let Some(inline) = part
            .get("inlineData")
            .or_else(|| part.get("inline_data"))
        {
            if let Some(data) = inline.get("data").and_then(Value::as_str) {
                let mime = inline
                    .get("mimeType")
                    .or_else(|| inline.get("mime_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("image/png");
                results.push(build_chunk(
                    &format!("chatcmpl-{}", state.message_id.clone().unwrap_or_default()),
                    created_ref,
                    state.model.as_deref().unwrap_or("gemini"),
                    json!({
                        "images": [{
                            "type": "image_url",
                            "image_url": { "url": encode_data_uri(mime, data) }
                        }]
                    }),
                    None,
                ));
            }
        }
    }
    state.tool_call_index = tool_call_index;

    if let Some(usage_meta) = response
        .get("usageMetadata")
        .or_else(|| chunk.get("usageMetadata"))
    {
        if usage_meta.is_object() {
            state.usage = to_openai_usage(usage_meta);
        }
    }

    if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
        let mut finish_reason = to_openai_finish(reason);
        if finish_reason == "stop" && state.gemini_tool_call_count > 0 {
            finish_reason = "tool_calls";
        }
        let mut final_chunk = build_chunk(
            &format!("chatcmpl-{}", state.message_id.clone().unwrap_or_default()),
            created_ref,
            state.model.as_deref().unwrap_or("gemini"),
            json!({}),
            Some(finish_reason),
        );
        if let Some(usage) = state.usage.clone() {
            final_chunk["usage"] = usage;
        }
        results.push(final_chunk);
    }

    if results.is_empty() {
        None
    } else {
        Some(results)
    }
}

/// `emitFunctionCall`: satu part functionCall → chunk tool_calls.
fn emit_function_call(
    function_call: &Value,
    tool_call_index: &mut usize,
    state: &StreamState,
    signature: Option<&str>,
) -> Value {
    let raw_name = function_call.get("name").and_then(Value::as_str).unwrap_or("");
    let fc_name = state
        .tool_name_map
        .get(raw_name)
        .cloned()
        .unwrap_or_else(|| raw_name.to_string());
    let fc_args = function_call.get("args").cloned().unwrap_or(json!({}));
    let index = *tool_call_index;
    *tool_call_index += 1;
    let call_id = function_call
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{fc_name}-{index}"));
    // ponytail: thoughtSignature store (simpan/cari ulang antar request) tidak diport di
    // sini — butuh KV lintas request; tambahkan saat engine punya session store.
    let _ = signature;
    json!({
        "id": call_id,
        "index": index,
        "type": "function",
        "function": {
            "name": fc_name,
            "arguments": fc_args.to_string()
        }
    })
}

// ===== Perekaman pasangan =====

/// Pair openai → gemini.
pub struct OpenaiToGemini;

impl Pair for OpenaiToGemini {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: openai_to_gemini_request(ctx.model, ctx.body, ctx.stream),
            ..Default::default()
        }
    }
}

/// Pair openai → vertex: gemini-shaped dengan strip id + signature Vertex.
pub struct OpenaiToVertex;

impl Pair for OpenaiToVertex {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: openai_to_vertex_request(ctx.model, ctx.body, ctx.stream),
            ..Default::default()
        }
    }
}

/// Pair gemini → openai: request arah balik + frame response SSE.
pub struct GeminiToOpenai;

impl GeminiToOpenai {
    /// `geminiToOpenAIRequest` — gemini contents → openai messages.
    fn request_body(&self, model: &str, body: &Value, stream: bool) -> Value {
        let mut result = json!({
            "model": model,
            "messages": [],
            "stream": stream
        });

        if let Some(config) = body.get("generationConfig") {
            if let Some(max_output) = config.get("maxOutputTokens") {
                // adjustMaxTokens: tools menaikkan minimum 32000, ceiling 64000.
                let mut max_tokens = max_output.as_u64().unwrap_or(0);
                let has_tools = body
                    .get("tools")
                    .and_then(Value::as_array)
                    .map(|t| !t.is_empty())
                    .unwrap_or(false);
                if has_tools && max_tokens < 32000 {
                    max_tokens = 32000;
                }
                if max_tokens > 64000 {
                    max_tokens = 64000;
                }
                result["max_tokens"] = json!(max_tokens);
            }
            if let Some(temperature) = config.get("temperature") {
                result["temperature"] = temperature.clone();
            }
            if let Some(top_p) = config.get("topP") {
                result["top_p"] = top_p.clone();
            }
        }

        if let Some(system_instruction) = body.get("systemInstruction") {
            let text = extract_gemini_text(system_instruction);
            if !text.is_empty() {
                result["messages"]
                    .as_array_mut()
                    .expect("messages array")
                    .push(json!({ "role": "system", "content": text }));
            }
        }

        if let Some(contents) = body.get("contents").and_then(Value::as_array) {
            for content in contents {
                result["messages"]
                    .as_array_mut()
                    .expect("messages array")
                    .extend(convert_gemini_content(content));
            }
        }

        if let Some(tools) = body.get("tools").and_then(Value::as_array) {
            let mut openai_tools: Vec<Value> = Vec::new();
            for tool in tools {
                if let Some(decls) = tool.get("functionDeclarations").and_then(Value::as_array) {
                    for func in decls {
                        openai_tools.push(json!({
                            "type": "function",
                            "function": {
                                "name": func.get("name").cloned().unwrap_or(Value::Null),
                                "description": func.get("description").and_then(Value::as_str).unwrap_or(""),
                                "parameters": func.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
                            }
                        }));
                    }
                }
            }
            result["tools"] = Value::Array(openai_tools);
        }

        result
    }
}

impl Pair for GeminiToOpenai {
    fn request(&self, ctx: &RequestContext<'_>) -> TranslatedRequest {
        TranslatedRequest {
            body: self.request_body(ctx.model, ctx.body, ctx.stream),
            ..Default::default()
        }
    }

    fn frame(&self, state: &mut StreamState, frame: &Value) -> Option<Vec<Value>> {
        gemini_to_openai_response(state, frame)
    }
}

/// `extractGeminiText`.
fn extract_gemini_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        other => {
            if let Some(parts) = other.get("parts").and_then(Value::as_array) {
                parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("")
            } else {
                String::new()
            }
        }
    }
}

/// `convertGeminiContent` — satu contents entry → pesan OpenAI. Semua hasil tool mendahului teks
/// dan panggilan baru yang ada di entri yang sama.
fn convert_gemini_content(content: &Value) -> Vec<Value> {
    let role = if content.get("role").and_then(Value::as_str) == Some("user") {
        "user"
    } else {
        "assistant"
    };
    let Some(parts) = content.get("parts").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut messages: Vec<Value> = Vec::new();

    let mut text_parts: Vec<Value> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    for part in parts {
        if let Some(text) = part.get("text") {
            text_parts.push(json!({ "type": "text", "text": text }));
        }
        if let Some(inline) = part.get("inlineData") {
            // Quirk referensi: openai→gemini hanya membaca `mimeType` camelCase
            // (inlineData gemini balasan), BUKAN `mime_type` snake_case yang dikirim
            // sendiri oleh openai→gemini. mime undefined → `data:undefined;base64,...`.
            let mime = inline.get("mimeType").and_then(Value::as_str).unwrap_or("undefined");
            let data = inline.get("data").and_then(Value::as_str).unwrap_or("");
            text_parts.push(json!({
                "type": "image_url",
                "image_url": { "url": encode_data_uri(mime, data) }
            }));
        }
        if let Some(fc) = part.get("functionCall") {
            let id = fc
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{}", fc.get("name").and_then(Value::as_str).unwrap_or("")));
            tool_calls.push(json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": fc.get("name").cloned().unwrap_or(Value::Null),
                    "arguments": fc.get("args").cloned().unwrap_or(json!({})).to_string()
                }
            }));
        }
        if let Some(fr) = part.get("functionResponse") {
            let id = fr
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{}", fr.get("name").and_then(Value::as_str).unwrap_or("")));
            let inner = fr
                .pointer("/response/result")
                .cloned()
                .or_else(|| fr.get("response").cloned())
                .unwrap_or(json!({}));
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": inner.to_string()
            }));
        }
    }

    if !tool_calls.is_empty() {
        let mut result = json!({ "role": "assistant" });
        if !text_parts.is_empty() {
            if text_parts.len() == 1 {
                result["content"] = text_parts[0]["text"].clone();
            } else {
                result["content"] = Value::Array(text_parts);
            }
        }
        result["tool_calls"] = Value::Array(tool_calls);
        messages.push(result);
    } else if !text_parts.is_empty() {
        // collapseTextParts: satu text → string, lebih dari satu → array.
        let content_value = if text_parts.len() == 1 {
            text_parts[0]["text"].clone()
        } else {
            Value::Array(text_parts)
        };
        messages.push(json!({ "role": role, "content": content_value }));
    }

    messages
}

// ===== Handler trait yang diregistrasi =====

/// Pasangan request openai → gemini (dipakai juga sebagai basis test).
pub fn register_pairs(translator: &mut super::Translator) {
    translator.register(Format::Openai, Format::Gemini, Box::new(OpenaiToGemini));
    translator.register(Format::Openai, Format::Vertex, Box::new(OpenaiToVertex));
    translator.register(Format::Gemini, Format::Openai, Box::new(GeminiToOpenai));
    // Respons Vertex berbentuk sama dengan Gemini.
    translator.register(Format::Vertex, Format::Openai, Box::new(GeminiToOpenai));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_function_names_follows_gemini_rules() {
        assert_eq!(sanitize_gemini_function_name("get_weather"), "get_weather");
        assert_eq!(sanitize_gemini_function_name("1bad"), "_1bad");
        assert_eq!(sanitize_gemini_function_name("sp ace"), "sp_ace");
        assert_eq!(sanitize_gemini_function_name(""), "_unknown");
        let long = "a".repeat(70);
        assert_eq!(sanitize_gemini_function_name(&long).len(), 64);
    }

    #[test]
    fn schema_cleanup_removes_unsupported_keywords() {
        let schema = json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "minLength": 1 },
                "count": { "type": "integer", "errorMessage": "bad" }
            },
            "required": ["path", "count"],
            "additionalProperties": false
        });
        let cleaned = clean_json_schema_for_antigravity(&schema);
        assert!(cleaned.pointer("/properties/path/minLength").is_none());
        assert!(cleaned
            .pointer("/properties/count/errorMessage")
            .is_none());
        assert!(cleaned.get("additionalProperties").is_none());
        assert_eq!(
            cleaned["required"],
            json!(["path", "count"])
        );
    }

    #[test]
    fn schema_cleanup_requires_items_on_array_only() {
        let schema = json!({
            "type": "object",
            "properties": {
                "tags": { "type": "array", "items": {} },
                "scalar": { "type": "string", "items": { "type": "string" } }
            }
        });
        let cleaned = clean_json_schema_for_antigravity(&schema);
        assert_eq!(cleaned.pointer("/properties/tags/items/type"), Some(&json!("string")));
        assert!(cleaned.pointer("/properties/scalar/items").is_none());
    }

    #[test]
    fn duplicate_tool_call_ids_are_uniquified_per_occurrence() {
        let body = json!({
            "messages": [
                { "role": "user", "content": "run step 1" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_51859", "type": "function", "function": { "name": "bash", "arguments": "{\"command\":\"echo 1\"}" } }
                ] },
                { "role": "tool", "tool_call_id": "call_51859", "content": "1" },
                { "role": "user", "content": "run step 2" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_51859", "type": "function", "function": { "name": "bash", "arguments": "{\"command\":\"echo 2\"}" } }
                ] },
                { "role": "tool", "tool_call_id": "call_51859", "content": "2" }
            ]
        });
        let out = openai_to_gemini_request("gemini-2.0-flash", &body, false);
        let mut call_ids: Vec<String> = Vec::new();
        let mut resp_ids: Vec<String> = Vec::new();
        for c in out["contents"].as_array().unwrap() {
            for p in c["parts"].as_array().unwrap() {
                if let Some(fc) = p.get("functionCall") {
                    call_ids.push(fc["id"].as_str().unwrap().to_string());
                }
                if let Some(fr) = p.get("functionResponse") {
                    resp_ids.push(fr["id"].as_str().unwrap().to_string());
                }
            }
        }
        assert_eq!(call_ids.len(), 2);
        assert_eq!(call_ids[0], "call_51859");
        assert_ne!(call_ids[0], call_ids[1]);
        assert_eq!(resp_ids, call_ids);
    }

    #[test]
    fn system_only_message_becomes_user_turn() {
        let body = json!({ "messages": [{ "role": "system", "content": "just system" }] });
        let out = openai_to_gemini_request("m", &body, false);
        assert!(out.get("systemInstruction").is_none());
        assert_eq!(out["contents"][0]["role"], "user");
        assert_eq!(out["contents"][0]["parts"][0]["text"], "just system");
    }

    #[test]
    fn image_and_tool_flow_matches_reference_shape() {
        let body = json!({
            "messages": [
                { "role": "system", "content": "You are helpful." },
                { "role": "user", "content": [
                    { "type": "text", "text": "What's in this image?" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,IMGDATA" } }
                ] },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_1", "type": "function", "function": { "name": "get_weather", "arguments": "{\"city\":\"NYC\"}" } }
                ] },
                { "role": "tool", "tool_call_id": "call_1", "content": "sunny" }
            ],
            "tools": [
                { "type": "function", "function": {
                    "name": "get_weather", "description": "Get weather",
                    "parameters": { "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] }
                } }
            ],
            "temperature": 0.7
        });
        let out = openai_to_gemini_request("gemini-3-pro", &body, true);
        assert_eq!(out["contents"][0]["parts"][0]["text"], "What's in this image?");
        assert_eq!(out["contents"][0]["parts"][1]["inlineData"]["data"], "IMGDATA");
        assert_eq!(out["contents"][1]["parts"][0]["functionCall"]["id"], "call_1");
        assert_eq!(out["contents"][2]["parts"][0]["functionResponse"]["name"], "get_weather");
        assert_eq!(out["generationConfig"]["temperature"], 0.7);
        assert_eq!(out["safetySettings"].as_array().unwrap().len(), 5);
        assert_eq!(out["tools"][0]["functionDeclarations"][0]["name"], "get_weather");
    }

    #[test]
    fn vertex_variant_strips_ids_and_swaps_signature() {
        let body = json!({
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "", "tool_calls": [
                    { "id": "call_1", "type": "function", "function": { "name": "ls", "arguments": "{}" } }
                ] },
                { "role": "tool", "tool_call_id": "call_1", "content": "a.txt" }
            ]
        });
        let out = openai_to_vertex_request("m", &body, false);
        let call = out.pointer("/contents/1/parts/0/functionCall").unwrap();
        assert!(call.get("id").is_none());
        let sig = out.pointer("/contents/1/parts/0/thoughtSignature").unwrap();
        assert_eq!(sig, &json!(DEFAULT_THINKING_VERTEX_SIGNATURE));
    }

    #[test]
    fn gemini_response_frame_becomes_openai_chunks() {
        let mut state = StreamState::default();
        state.model = Some("gemini-3-pro".into());
        let frame = json!({
            "response": {
                "responseId": "r1",
                "candidates": [{
                    "content": { "role": "model", "parts": [
                        { "text": "hello" },
                        { "thought": true, "text": "thinking..." },
                        { "functionCall": { "id": "call_9", "name": "ls", "args": {} } }
                    ] },
                    "finishReason": "STOP"
                }],
                "usageMetadata": {
                    "promptTokenCount": 10,
                    "candidatesTokenCount": 5,
                    "thoughtsTokenCount": 2,
                    "totalTokenCount": 17,
                    "cachedContentTokenCount": 3
                }
            }
        });
        let chunks = gemini_to_openai_response(&mut state, &frame).expect("chunks");
        assert_eq!(chunks.len(), 5);
        assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(chunks[1]["choices"][0]["delta"]["content"], "hello");
        assert_eq!(chunks[2]["choices"][0]["delta"]["reasoning_content"], "thinking...");
        let tool_call = &chunks[3]["choices"][0]["delta"]["tool_calls"][0];
        assert_eq!(tool_call["id"], "call_9");
        assert_eq!(tool_call["function"]["name"], "ls");
        let final_chunk = chunks.last().unwrap();
        assert_eq!(final_chunk["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(final_chunk["usage"]["prompt_tokens"], 10);
        assert_eq!(final_chunk["usage"]["completion_tokens"], 7);
        assert_eq!(final_chunk["usage"]["prompt_tokens_details"]["cached_tokens"], 3);
        assert_eq!(final_chunk["usage"]["completion_tokens_details"]["reasoning_tokens"], 2);
    }

    #[test]
    fn finish_reason_maps_to_openai_values() {
        assert_eq!(to_openai_finish("STOP"), "stop");
        assert_eq!(to_openai_finish("MAX_TOKENS"), "length");
        assert_eq!(to_openai_finish("SAFETY"), "content_filter");
        assert_eq!(to_openai_finish("RECITATION"), "content_filter");
        assert_eq!(to_openai_finish("WHATEVER"), "stop");
    }

    #[test]
    fn gemini_request_to_openai_messages() {
        let body = json!({
            "contents": [
                { "role": "user", "parts": [{ "text": "What's in this image?" }, { "inlineData": { "mimeType": "image/png", "data": "IMGDATA" } }] },
                { "role": "model", "parts": [{ "functionCall": { "name": "get_weather", "args": { "city": "NYC" } } }] },
                { "role": "user", "parts": [{ "functionResponse": { "name": "get_weather", "response": { "result": "sunny" } } }] }
            ],
            "systemInstruction": { "parts": [{ "text": "You are helpful." }] },
            "generationConfig": { "temperature": 0.7 }
        });
        let out = GeminiToOpenai.request_body("gpt-4o", &body, true);
        assert_eq!(out["messages"][0]["role"], "system");
        assert_eq!(out["messages"][0]["content"], "You are helpful.");
        assert_eq!(out["messages"][1]["content"][1]["image_url"]["url"], "data:image/png;base64,IMGDATA");
        assert_eq!(out["messages"][2]["tool_calls"][0]["id"], "call_get_weather");
        assert_eq!(out["messages"][3]["tool_call_id"], "call_get_weather");
        assert_eq!(out["messages"][3]["content"], "\"sunny\"");
        assert_eq!(out["temperature"], 0.7);
    }

    #[test]
    fn parallel_results_come_before_the_text_beside_them() {
        let result = |name: &str| json!({ "functionResponse": { "name": name, "response": { "result": name } } });
        let messages = convert_gemini_content(&json!({
            "role": "user", "parts": [{ "text": "lanjut" }, result("a"), result("b")],
        }));
        let roles: Vec<_> = messages.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["tool", "tool", "user"]);
        assert_eq!(messages[1]["tool_call_id"], "call_b");
    }
}
