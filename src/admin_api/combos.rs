use crate::{ApiError, ApiResult, Components, Combo};
use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Preset 9router: nama = model ID client-native, models = model 9router berprefix.
/// `cu` = Cursor, `cc` = Claude Code (lihat `comboPresets.js` / `cliTools.js`).
const PRESETS: &[(&str, &[&str])] = &[
    ("claude-sonnet-5", &["cu/claude-sonnet-5"]),
    ("claude-sonnet-4.5", &["cu/claude-sonnet-4.5"]),
    ("claude-sonnet-4", &["cu/claude-sonnet-4"]),
    ("gpt-5.6-sol", &["cu/gpt-5.6-sol"]),
    ("sonnet", &["cc/claude-sonnet-5"]),
    ("opus", &["cc/claude-opus-5"]),
];

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn pick_str<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| obj.get(*key))
        .and_then(Value::as_str)
}

fn string_array(obj: &Map<String, Value>, keys: &[&str]) -> Result<Option<Vec<String>>, ApiError> {
    let Some(value) = keys.iter().find_map(|key| obj.get(*key)) else {
        return Ok(None);
    };
    let array = value
        .as_array()
        .ok_or_else(|| ApiError::bad("models must be an array of strings"))?;
    let models = array
        .iter()
        .map(|m| m.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| ApiError::bad("models must be an array of strings"))?;
    Ok(Some(models))
}

pub async fn list(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    Ok(Json(Value::Array(
        snap.combos.iter().map(|c| json!(c)).collect(),
    )))
}

pub async fn create(
    State(state): State<Arc<Components>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    if name.is_empty() {
        return Err(ApiError::bad("name is required"));
    }

    let models = body
        .get("models")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| ApiError::bad("models must be a non-empty array"))?;
    let models: Vec<String> = models
        .iter()
        .map(|m| m.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| ApiError::bad("models must be strings"))?;

    let id = body
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "combo-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )
        });
    // ponytail: ID dari body dipakai apa adanya; cek duplikat ditambah kalau disyaratkan.
    let combo = Combo {
        id,
        name,
        kind: body
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_owned),
        models,
    };

    let mut snap = state.loader.snapshot().as_ref().clone();
    if snap.combos.iter().any(|c| c.name == combo.name || c.id == combo.id) {
        return Err(ApiError::bad(format!("combo {} sudah ada", combo.name)));
    }
    snap.combos.push(combo.clone());
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(combo)))
}

pub async fn get(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let snap = state.loader.snapshot();
    let combo = snap
        .combos
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| ApiError::not_found("Combo not found"))?;
    Ok(Json(json!({ "combo": combo })))
}

pub async fn update(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let patch = body
        .as_object()
        .ok_or_else(|| ApiError::bad("patch must be an object"))?;
    let mut snap = state.loader.snapshot().as_ref().clone();
    let pos = snap
        .combos
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| ApiError::not_found("Combo not found"))?;
    let mut combo = snap.combos[pos].clone();

    if patch.contains_key("name") {
        let name = pick_str(patch, &["name"])
            .ok_or_else(|| ApiError::bad("name is required"))?;
        if !valid_name(name) {
            return Err(ApiError::bad(
                "Name can only contain letters, numbers, -, _ and .",
            ));
        }
        if snap
            .combos
            .iter()
            .any(|c| c.id != id && c.name == name)
        {
            return Err(ApiError::bad("Combo name already exists"));
        }
        combo.name = name.to_owned();
    }

    if let Some(models) = string_array(patch, &["models", "modelIds", "providerIds"])? {
        combo.models = models;
    }

    if let Some(kind) = patch.get("kind").or_else(|| patch.get("strategy")) {
        combo.kind = match kind {
            Value::Null => None,
            Value::String(value) => Some(value.clone()),
            _ => return Err(ApiError::bad("kind must be a string or null")),
        };
    }

    snap.combos[pos] = combo.clone();
    state.config.save(&snap)?;
    state.loader.invalidate();

    // ponytail: Combo bertipe tetap {id,name,kind,models}. Field patch lain
    // (strategy, isActive, weights, ...) cuma digema di respons, tidak disimpan.
    // Add when Snapshot.combos jadi Vec<Value>.
    let mut out = json!(combo);
    if let Some(map) = out.as_object_mut() {
        for (key, value) in patch {
            if !matches!(
                key.as_str(),
                "id" | "name" | "kind" | "models" | "modelIds" | "providerIds" | "strategy"
            ) {
                map.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(Json(json!({ "combo": out })))
}

pub async fn presets(State(state): State<Arc<Components>>) -> ApiResult {
    let snap = state.loader.snapshot();
    let presets: Vec<Value> = PRESETS
        .iter()
        .map(|(name, models)| {
            json!({
                "name": name,
                "models": models,
                "exists": snap.combos.iter().any(|c| c.name == *name),
            })
        })
        .collect();
    Ok(Json(json!({ "presets": presets })))
}

pub async fn delete(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
) -> ApiResult {
    let mut snap = state.loader.snapshot().as_ref().clone();
    let removed = snap
        .combos
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("Combo not found"))?;
    snap.combos.retain(|c| c.id != id);
    state.config.save(&snap)?;
    state.loader.invalidate();
    Ok(Json(json!(removed)))
}
