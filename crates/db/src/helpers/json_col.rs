//! Kolom JSON: `parseJson` / `stringifyJson` referensi.

use serde_json::Value;

/// Parse kolom JSON; nilai yang rusak menjadi `fallback` alih-alih menggagalkan permintaan.
pub fn parse_json(raw: Option<&str>, fallback: Value) -> Value {
    match raw {
        None => fallback,
        Some(text) => serde_json::from_str(text).unwrap_or(fallback),
    }
}

/// Serialisasi untuk kolom JSON. `null` ditulis apa adanya, sama seperti referensi.
pub fn stringify_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_valid_json() {
        assert_eq!(parse_json(Some(r#"{"a":1}"#), json!({})), json!({"a": 1}));
    }

    #[test]
    fn falls_back_on_missing_or_broken() {
        assert_eq!(parse_json(None, json!([])), json!([]));
        assert_eq!(parse_json(Some("{rusak"), json!({})), json!({}));
    }

    #[test]
    fn stringifies_null_like_reference() {
        assert_eq!(stringify_json(&Value::Null), "null");
        assert_eq!(stringify_json(&json!([1, 2])), "[1,2]");
    }
}
