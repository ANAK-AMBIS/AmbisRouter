//! Gambar dan PDF di request: apa yang dibutuhkan, dan membuangnya kalau model tidak bisa
//! membacanya (`translator/concerns/modality.js`, `detectRequiredCapabilities` di `combo.js`).

use serde_json::{json, Value};

use crate::capabilities::{known_capabilities, Capabilities};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Media {
    pub image: bool,
    pub pdf: bool,
}

impl Media {
    pub fn any(self) -> bool {
        self.image || self.pdf
    }

    /// Isi giliran pengguna yang sekarang. Gambar di giliran lama tidak memaksa combo pindah model.
    pub fn needed_by(body: &Value) -> Self {
        let mut found = Self::default();
        for items in ["messages", "input"].iter().filter_map(|key| body[*key].as_array()) {
            for item in items.iter().rev().take_while(|item| item["role"] != "assistant") {
                scan(&item["content"], &mut found);
                scan(&item["output"], &mut found);
            }
        }
        found
    }

    /// 0 = pasti bisa, 1 = tidak diketahui, 2 = pasti tidak bisa.
    pub fn fit(self, provider: &str, model: &str) -> u8 {
        match known_capabilities(provider, model) {
            None => 1,
            Some(caps) if (self.image && !caps.vision) || (self.pdf && !caps.pdf) => 2,
            Some(_) => 0,
        }
    }
}

/// Jenis media sebuah blok OpenAI, Claude, atau Responses.
fn kind(block: &Value) -> Option<Media> {
    let image = Some(Media { image: true, pdf: false });
    let pdf = Some(Media { image: false, pdf: true });
    match block["type"].as_str()? {
        "image" | "image_url" | "input_image" => image,
        "document" | "file" | "input_file" => {
            let data = [&block["file"]["file_data"], &block["file_data"]].iter().find_map(|v| v.as_str());
            let mime = block["source"]["media_type"]
                .as_str()
                .or_else(|| data?.strip_prefix("data:")?.split([';', ',']).next());
            match mime {
                Some(mime) if mime.starts_with("image/") => image,
                Some(mime) if mime != "application/pdf" => None,
                _ => pdf,
            }
        }
        _ => None,
    }
}

fn scan(content: &Value, found: &mut Media) {
    for block in content.as_array().into_iter().flatten() {
        if let Some(media) = kind(block) {
            found.image |= media.image;
            found.pdf |= media.pdf;
        }
        // Claude Code mengirim gambar yang ia baca sebagai isi `tool_result`.
        if block["type"] == "tool_result" {
            scan(&block["content"], found);
        }
    }
}

/// Ganti media yang tidak bisa dibaca model dengan catatan singkat, supaya pesan tidak kosong dan
/// provider tidak menolak request. Model yang tidak dikenal tidak disentuh.
pub fn strip_unreadable(body: &mut Value, provider: &str, model: &str) {
    let Some(caps) = known_capabilities(provider, model).filter(|caps| !caps.vision || !caps.pdf) else {
        return;
    };
    for key in ["messages", "input"] {
        let Some(items) = body.get_mut(key).and_then(Value::as_array_mut) else { continue };
        let last = items.len().saturating_sub(1);
        for (index, item) in items.iter_mut().enumerate() {
            for field in ["content", "output"] {
                if let Some(content) = item.get_mut(field) {
                    strip(content, &caps, index == last, key == "input");
                }
            }
        }
    }
}

fn strip(content: &mut Value, caps: &Capabilities, current: bool, responses: bool) {
    let Some(blocks) = content.as_array_mut() else { return };
    let mut removed = Media::default();
    blocks.retain(|block| match kind(block) {
        Some(media) if (media.image && !caps.vision) || (media.pdf && !caps.pdf) => {
            removed.image |= media.image;
            removed.pdf |= media.pdf;
            false
        }
        _ => true,
    });
    for block in blocks.iter_mut().filter(|b| b["type"] == "tool_result") {
        if let Some(content) = block.get_mut("content") {
            strip(content, caps, current, false);
        }
    }
    let kinds = [(removed.image, "image", "vision"), (removed.pdf, "file", "document")];
    for (_, name, ability) in kinds.into_iter().filter(|(gone, ..)| *gone) {
        let text = if current {
            format!("[{name} omitted: model has no {ability} support]")
        } else {
            format!("[Previous {name} omitted from context.]")
        };
        blocks.push(json!({ "type": if responses { "input_text" } else { "text" }, "text": text }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLIND: (&str, &str) = ("deepseek", "deepseek-chat");
    const SEES: (&str, &str) = ("anthropic", "claude-sonnet-4-5");

    fn stripped(mut body: Value, (provider, model): (&str, &str)) -> Value {
        strip_unreadable(&mut body, provider, model);
        body
    }

    #[test]
    fn images_become_a_note_for_models_without_vision() {
        let image = json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } });
        let body = json!({ "messages": [
            { "role": "user", "content": [{ "type": "text", "text": "apa ini" }, image] },
            { "role": "assistant", "content": "kucing" },
            { "role": "user", "content": [image] },
        ] });
        let out = stripped(body.clone(), BLIND);
        assert_eq!(out["messages"][0]["content"][1]["text"], "[Previous image omitted from context.]");
        assert_eq!(
            out["messages"][2]["content"],
            json!([{ "type": "text", "text": "[image omitted: model has no vision support]" }])
        );
        assert_eq!(stripped(body.clone(), SEES), body);
        assert_eq!(stripped(body.clone(), ("node-saya", "model-buatan-sendiri")), body);
    }

    #[test]
    fn images_inside_claude_tool_results_and_responses_are_covered() {
        let source = json!({ "type": "base64", "media_type": "image/png", "data": "AA" });
        let result = json!({ "type": "tool_result", "tool_use_id": "t", "content": [{ "type": "image", "source": source }] });
        let body = json!({ "messages": [{ "role": "user", "content": [result] }] });
        assert!(Media::needed_by(&body).image);
        let out = stripped(body, BLIND);
        assert_eq!(out["messages"][0]["content"][0]["content"][0]["type"], "text");

        let body = json!({ "input": [{ "role": "user", "content": [{ "type": "input_image", "image_url": "x" }] }] });
        assert_eq!(stripped(body, BLIND)["input"][0]["content"][0]["type"], "input_text");
    }

    #[test]
    fn only_the_current_turn_decides_what_is_needed() {
        let image = json!([{ "type": "image", "source": {} }]);
        let old = json!({ "messages": [
            { "role": "user", "content": image }, { "role": "assistant", "content": "a" }, { "role": "user", "content": "b" },
        ] });
        assert!(!Media::needed_by(&old).any());
        let pdf = json!({ "messages": [{ "role": "user", "content": [
            { "type": "document", "source": { "media_type": "application/pdf" } },
            { "type": "document", "source": { "media_type": "text/plain" } },
        ] }] });
        assert_eq!(Media::needed_by(&pdf), Media { image: false, pdf: true });
        assert_eq!(Media::needed_by(&json!({ "input": "teks" })), Media::default());
    }

    #[test]
    fn unknown_models_sit_between_able_and_unable() {
        let need = Media { image: true, pdf: false };
        assert_eq!(need.fit(SEES.0, SEES.1), 0);
        assert_eq!(need.fit("x", "model-buatan-sendiri"), 1);
        assert_eq!(need.fit(BLIND.0, BLIND.1), 2);
    }
}
