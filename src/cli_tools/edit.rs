//! Mengubah sebagian isi config milik program lain. Komentar, urutan, dan bagian lain tetap.

use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use jsonc_parser::ParseOptions;
use serde_json::{Map, Value};
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Json,
    Toml,
}

/// Satu isian: nilai baru, atau `None` untuk dihapus.
#[derive(Clone, Debug)]
pub struct Change {
    pub path: &'static [&'static str],
    pub value: Option<Value>,
}

pub fn set(path: &'static [&'static str], value: impl Into<Value>) -> Change {
    Change { path, value: Some(value.into()) }
}

pub fn drop(path: &'static [&'static str]) -> Change {
    Change { path, value: None }
}

pub fn at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, key| value.get(key))
}

fn clean(text: &str) -> &str {
    text.trim_start_matches('\u{feff}')
}

fn json_root(text: &str) -> Result<CstRootNode, String> {
    let text = clean(text);
    let text = if text.trim().is_empty() { "{}\n" } else { text };
    CstRootNode::parse(text, &ParseOptions::default()).map_err(|e| format!("bukan JSON yang sah: {e}"))
}

fn json_object(text: &str) -> Result<(CstRootNode, CstObject), String> {
    let root = json_root(text)?;
    let object = root.object_value().ok_or("isinya bukan objek JSON")?;
    Ok((root, object))
}

fn toml_doc(text: &str) -> Result<DocumentMut, String> {
    clean(text).parse().map_err(|e: toml_edit::TomlError| format!("bukan TOML yang sah: {}", e.message()))
}

/// Isi file sebagai nilai biasa, hanya untuk dibaca.
pub fn read(kind: Kind, text: &str) -> Result<Value, String> {
    match kind {
        Kind::Json => Ok(json_root(text)?.to_serde_value().unwrap_or(Value::Null)),
        Kind::Toml => Ok(from_table(toml_doc(text)?.as_table())),
    }
}

pub fn edit(kind: Kind, text: &str, changes: &[Change]) -> Result<String, String> {
    match kind {
        Kind::Json => {
            let (root, object) = json_object(text)?;
            for change in changes {
                json_change(&object, change.path, change.value.as_ref());
            }
            Ok(root.to_string())
        }
        Kind::Toml => {
            let mut doc = toml_doc(text)?;
            for change in changes {
                toml_change(doc.as_table_mut(), change.path, change.value.as_ref())?;
            }
            Ok(doc.to_string())
        }
    }
}

/// Batalkan `changes`: tiap isian kembali ke nilainya di `original`. Bagian lain yang berubah
/// sejak itu tetap, begitu juga isian yang dulu dihapus tetapi sudah diisi lagi oleh pengguna.
pub fn undo(kind: Kind, text: &str, original: Option<&str>, changes: &[Change]) -> Result<String, String> {
    let now = read(kind, text)?;
    let before = original.map_or(Ok(Value::Null), |text| read(kind, text))?;
    let back: Vec<Change> = changes
        .iter()
        .filter(|change| change.value.is_some() || at(&now, change.path).is_none())
        .map(|change| Change { path: change.path, value: at(&before, change.path).cloned() })
        .collect();
    let text = edit(kind, text, &back)?;

    // Wadah yang dibuat untuk isian kita ikut hilang kalau sudah kosong.
    let now = read(kind, &text)?;
    let mut empty: Vec<Change> = Vec::new();
    for change in changes {
        for depth in 1..change.path.len() {
            let parent = &change.path[..depth];
            let is_empty = at(&now, parent).and_then(Value::as_object).is_some_and(Map::is_empty);
            if is_empty && at(&before, parent).is_none() {
                empty.push(drop(parent));
            }
        }
    }
    edit(kind, &text, &empty)
}

/// `chatLanguageModels.json` milik VS Code: larik berisi satu objek per grup.
/// Grup bernama `name` diganti dengan `entry`, atau dihapus.
pub fn edit_group(text: &str, name: &str, entry: Option<&Value>) -> Result<String, String> {
    let text = if clean(text).trim().is_empty() { "[]\n" } else { text };
    let root = json_root(text)?;
    let list = root.array_value().ok_or("isinya bukan larik JSON")?;
    for element in list.elements() {
        if element.to_serde_value().is_some_and(|group| group["name"] == name) {
            element.remove();
        }
    }
    if let Some(entry) = entry {
        list.append(to_json(entry));
        list.ensure_multiline();
    }
    Ok(root.to_string())
}

fn to_json(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(items) => CstInputValue::Array(items.iter().map(to_json).collect()),
        Value::Object(map) => {
            CstInputValue::Object(map.iter().map(|(key, value)| (key.clone(), to_json(value))).collect())
        }
    }
}

fn json_change(root: &CstObject, path: &[&str], value: Option<&Value>) {
    let Some((last, parents)) = path.split_last() else { return };
    let mut object = root.clone();
    for key in parents {
        object = match value {
            Some(_) => object.object_value_or_set(key),
            None => match object.object_value(key) {
                Some(inner) => inner,
                None => return,
            },
        };
    }
    match (object.get(last), value) {
        (Some(prop), Some(value)) => prop.set_value(to_json(value)),
        (None, Some(value)) => {
            object.append(last, to_json(value));
        }
        (Some(prop), None) => prop.remove(),
        (None, None) => {}
    }
}

fn toml_change(root: &mut Table, path: &[&str], value: Option<&Value>) -> Result<(), String> {
    let Some((last, parents)) = path.split_last() else { return Ok(()) };
    let mut table: &mut dyn TableLike = root;
    for key in parents {
        if !table.contains_key(key) {
            if value.is_none() {
                return Ok(());
            }
            // Tersirat: `[a.b]` cukup, tanpa `[a]` kosong di atasnya.
            let mut parent = Table::new();
            parent.set_implicit(true);
            table.insert(key, Item::Table(parent));
        }
        table = table
            .get_mut(key)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| format!("`{key}` bukan tabel"))?;
    }
    match (value, table.get_mut(last)) {
        (None, _) => {
            table.remove(last);
        }
        (Some(value), Some(old)) => {
            let mut item = to_item(value);
            // Komentar di baris yang sama tetap.
            if let (Some(old), Some(new)) = (old.as_value(), item.as_value_mut()) {
                *new.decor_mut() = old.decor().clone();
            }
            *old = item;
        }
        (Some(value), None) => {
            table.insert(last, to_item(value));
        }
    }
    Ok(())
}

fn to_item(value: &Value) -> Item {
    match value {
        Value::Object(map) => {
            let mut table = Table::new();
            for (key, value) in map {
                if let Some(value) = to_toml(value) {
                    table.insert(key, Item::Value(value));
                }
            }
            Item::Table(table)
        }
        other => to_toml(other).map_or(Item::None, Item::Value),
    }
}

fn to_toml(value: &Value) -> Option<toml_edit::Value> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(n) => n.into(),
            None => n.as_f64()?.into(),
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(items) => items.iter().filter_map(to_toml).collect::<toml_edit::Array>().into(),
        Value::Object(map) => map
            .iter()
            .filter_map(|(key, value)| Some((key.as_str(), to_toml(value)?)))
            .collect::<InlineTable>()
            .into(),
    })
}

fn from_table(table: &dyn TableLike) -> Value {
    Value::Object(table.iter().map(|(key, item)| (key.to_owned(), from_item(item))).collect())
}

fn from_item(item: &Item) -> Value {
    match item {
        Item::None => Value::Null,
        Item::Table(table) => from_table(table),
        Item::ArrayOfTables(tables) => tables.iter().map(|table| from_table(table)).collect(),
        Item::Value(value) => from_toml(value),
    }
}

fn from_toml(value: &toml_edit::Value) -> Value {
    use toml_edit::Value as Toml;
    match value {
        Toml::String(s) => s.value().as_str().into(),
        Toml::Integer(n) => (*n.value()).into(),
        Toml::Float(n) => (*n.value()).into(),
        Toml::Boolean(b) => (*b.value()).into(),
        Toml::Datetime(at) => at.value().to_string().into(),
        Toml::Array(items) => items.iter().map(from_toml).collect(),
        Toml::InlineTable(table) => from_table(table),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MODEL: &[&str] = &["model"];
    const KEY: &[&str] = &["env", "TOKEN"];
    const OURS: &[&str] = &["providers", "kita"];

    #[test]
    fn json_keeps_comments_and_order() {
        let text = "{\n  // punyaku\n  \"z\": 1,\n  \"model\": \"lama\", // utama\n  \"a\": [1, 2,],\n}\n";
        let changes = [set(MODEL, "baru"), set(KEY, "x")];
        let new = edit(Kind::Json, text, &changes).unwrap();
        assert!(new.contains("// punyaku") && new.contains("// utama"), "{new}");
        assert!(new.find("\"z\"") < new.find("\"a\""), "{new}");
        assert_eq!(read(Kind::Json, &new).unwrap(), json!({ "z": 1, "model": "baru", "a": [1, 2], "env": { "TOKEN": "x" } }));
        let back = undo(Kind::Json, &new, Some(text), &changes).unwrap();
        assert_eq!(read(Kind::Json, &back).unwrap(), read(Kind::Json, text).unwrap());
        assert!(back.contains("// punyaku"), "{back}");
    }

    #[test]
    fn toml_keeps_comments_and_order() {
        let text = "# punyaku\nmodel = \"lama\" # utama\n\n[lain]\nx = 1\n";
        let changes = [set(MODEL, "baru"), set(OURS, json!({ "url": "u", "headers": { "A": "b" } }))];
        let new = edit(Kind::Toml, text, &changes).unwrap();
        assert!(new.starts_with("# punyaku\nmodel = \"baru\" # utama\n"), "{new}");
        assert!(new.contains("[providers.kita]") && !new.contains("[providers]\n"), "{new}");
        assert_eq!(
            read(Kind::Toml, &new).unwrap(),
            json!({ "model": "baru", "lain": { "x": 1 }, "providers": { "kita": { "url": "u", "headers": { "A": "b" } } } })
        );
        assert_eq!(undo(Kind::Toml, &new, Some(text), &changes).unwrap(), text);
        // Kunci baru di file yang sudah punya tabel tetap menjadi kunci teratas.
        let new = edit(Kind::Toml, "[lain]\nx = 1\n", &changes).unwrap();
        assert_eq!(read(Kind::Toml, &new).unwrap()["model"], "baru", "{new}");
    }

    #[test]
    fn undo_keeps_later_changes() {
        let changes = [set(KEY, "kita"), drop(MODEL)];
        let applied = edit(Kind::Json, r#"{"model":"opus"}"#, &changes).unwrap();
        // Pengguna memilih model lain dan menambah isian sesudahnya.
        let later = edit(Kind::Json, &applied, &[set(MODEL, "haiku"), set(&["izin"], true)]).unwrap();
        let back = undo(Kind::Json, &later, Some(r#"{"model":"opus"}"#), &changes).unwrap();
        assert_eq!(read(Kind::Json, &back).unwrap(), json!({ "model": "haiku", "izin": true }));
        let back = undo(Kind::Json, &applied, Some(r#"{"model":"opus"}"#), &changes).unwrap();
        assert_eq!(read(Kind::Json, &back).unwrap(), json!({ "model": "opus" }));
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(edit(Kind::Json, "{ \"a\": ", &[]).is_err());
        assert!(edit(Kind::Json, "[1]", &[]).is_err());
        assert!(edit(Kind::Toml, "a = = 1", &[]).is_err());
        assert!(edit_group("{}", "kita", None).is_err());
        assert_eq!(read(Kind::Json, &edit(Kind::Json, "\u{feff}", &[set(MODEL, "m")]).unwrap()).unwrap(), json!({ "model": "m" }));
    }

    #[test]
    fn groups_are_replaced_by_name() {
        let text = "[\n  // lain\n  { \"name\": \"Lain\", \"vendor\": \"x\" }\n]";
        let one = edit_group(text, "Kita", Some(&json!({ "name": "Kita", "v": 1 }))).unwrap();
        let two = edit_group(&one, "Kita", Some(&json!({ "name": "Kita", "v": 2 }))).unwrap();
        let names = |text: &str| json_root(text).unwrap().to_serde_value().unwrap();
        assert_eq!(names(&two), json!([{ "name": "Lain", "vendor": "x" }, { "name": "Kita", "v": 2 }]));
        let back = edit_group(&two, "Kita", None).unwrap();
        assert_eq!(names(&back), json!([{ "name": "Lain", "vendor": "x" }]));
        assert!(back.contains("// lain"));
    }
}
