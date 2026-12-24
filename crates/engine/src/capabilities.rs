//! Kemampuan model (`open-sse/providers/capabilities.js`) dan level thinking yang diterimanya
//! (`thinkingLevels.js`). Tabelnya dibuat oleh `scripts/gen-capabilities.mjs`.

use std::collections::HashMap;

use serde::Deserialize;

use crate::live::Live;
use crate::registry::Registry;
use crate::translator::openai_claude::looks_like_vision_model;

const CAPABILITIES_JSON: &str = include_str!("../assets/capabilities.json");

#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub vision: bool,
    pub pdf: bool,
    pub reasoning: bool,
    pub thinking_format: Option<&'static str>,
    pub thinking_can_disable: bool,
    pub thinking_range: Option<(f64, f64)>,
    /// Model menerima effort eksplisit di endpoint yang biasanya membuangnya.
    pub thinking_effort_supported: bool,
    /// Level yang disebut langsung untuk model ini, lebih kuat dari pola.
    pub thinking_levels: Option<&'static [String]>,
    /// Pengganti `thinking.type: "disabled"` untuk model yang menolaknya.
    pub thinking_off_type: Option<&'static str>,
    /// `false` = model menolak `tool_choice` any/tool.
    pub forced_tool_choice: bool,
    pub context_window: i64,
    pub max_output: i64,
}

/// `DEFAULT_CAPABILITIES`.
pub const DEFAULT_CAPABILITIES: Capabilities = Capabilities {
    vision: false,
    pdf: false,
    reasoning: false,
    thinking_format: None,
    thinking_can_disable: true,
    thinking_range: None,
    thinking_effort_supported: false,
    thinking_levels: None,
    thinking_off_type: None,
    forced_tool_choice: true,
    context_window: 200_000,
    max_output: 64_000,
};

#[derive(Deserialize)]
struct Range {
    min: Option<f64>,
    max: Option<f64>,
}

/// Baris tabel: hanya field yang berbeda dari default.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Row {
    vision: Option<bool>,
    pdf: Option<bool>,
    reasoning: Option<bool>,
    thinking_format: Option<String>,
    thinking_can_disable: Option<bool>,
    thinking_range: Option<Range>,
    thinking_effort_supported: Option<bool>,
    thinking_levels: Option<Vec<String>>,
    thinking_off_type: Option<String>,
    forced_tool_choice: Option<bool>,
    context_window: Option<i64>,
    max_output: Option<i64>,
}

impl Row {
    fn resolve(&'static self) -> Capabilities {
        let d = DEFAULT_CAPABILITIES;
        Capabilities {
            vision: self.vision.unwrap_or(d.vision),
            pdf: self.pdf.unwrap_or(d.pdf),
            reasoning: self.reasoning.unwrap_or(d.reasoning),
            thinking_format: self.thinking_format.as_deref(),
            thinking_can_disable: self.thinking_can_disable.unwrap_or(d.thinking_can_disable),
            thinking_range: self.thinking_range.as_ref().map(|r| {
                (r.min.unwrap_or(f64::NEG_INFINITY), r.max.unwrap_or(f64::INFINITY))
            }),
            thinking_effort_supported: self.thinking_effort_supported.unwrap_or(false),
            thinking_levels: self.thinking_levels.as_deref(),
            thinking_off_type: self.thinking_off_type.as_deref(),
            forced_tool_choice: self.forced_tool_choice.unwrap_or(true),
            context_window: self.context_window.unwrap_or(d.context_window),
            max_output: self.max_output.unwrap_or(d.max_output),
        }
    }
}

#[derive(Deserialize)]
struct PatternRow {
    pattern: String,
    caps: Row,
}

#[derive(Deserialize)]
struct LevelPattern {
    provider: Option<String>,
    pattern: String,
    levels: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Tables {
    models: HashMap<String, Row>,
    providers: HashMap<String, HashMap<String, Row>>,
    patterns: Vec<PatternRow>,
    level_patterns: Vec<LevelPattern>,
    levels_by_format: HashMap<String, Vec<String>>,
    max_effort_levels: Vec<String>,
}

static TABLES: Live<Tables> = Live::new();

pub(crate) fn install(tables: Tables) {
    TABLES.set(tables);
}

fn tables() -> &'static Tables {
    TABLES.get(|| {
        serde_json::from_str(CAPABILITIES_JSON).expect("assets/capabilities.json harus valid")
    })
}

/// `matchPattern`: glob `*` atas seluruh teks, tanpa membedakan huruf besar.
pub fn match_pattern(pattern: &str, model: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = model.chars().collect();
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let (mut pi, mut ti, mut mark) = (0, 0, 0);
    let mut star = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if pi < p.len() && same(p[pi], t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// `COMMANDCODE_TEXT_ONLY`: model commandcode tanpa input gambar.
fn commandcode_text_only(model: &str) -> bool {
    const TEXT_ONLY: [&str; 23] = [
        "deepseek/deepseek-v4-pro",
        "deepseek/deepseek-v4-flash",
        "deepseek/deepseek-v4-flash-fast",
        "zai-org/glm-5.3",
        "zai-org/glm-5.2",
        "zai-org/glm-5.2-fast",
        "zai-org/glm-5.1",
        "zai-org/glm-5",
        "minimaxai/minimax-m2.7",
        "minimax/minimax-m2.7-free",
        "minimaxai/minimax-m2.5",
        "xiaomi/mimo-v2.5-pro",
        "qwen/qwen3.6-max-preview",
        "qwen/qwen3.7-max",
        "meituan/longcat-2.0:free",
        "stepfun/step-3.5-flash",
        "tencent/hy4-preview",
        "tencent/hy3",
        "tencent/hy3-paid",
        "nvidia/nemotron-3-ultra-550b-a55b",
        "poolside/laguna-s-2.1-free",
        "inclusionai/ling-3.0-flash-free",
        "inclusionai/ling-3.0-flash-sante:free",
    ];
    let key = model.to_lowercase();
    TEXT_ONLY.iter().any(|id| {
        let base = id.rsplit('/').next().unwrap_or(id);
        key == *id || key == base || key.ends_with(&format!("/{base}"))
    })
}

/// `getCapabilitiesForModel(provider, model)`: baris provider → baris model → pola → default.
pub fn get_capabilities_for_model(provider: &str, model: &str) -> Capabilities {
    known_capabilities(provider, model).unwrap_or_else(|| Capabilities {
        vision: !model.is_empty() && looks_like_vision_model(model),
        ..DEFAULT_CAPABILITIES
    })
}

/// `glm-5-4-air` ditulis `glm-5.4-air` di tabel.
fn dotted_glm(model: &str) -> String {
    let versioned = model.get(..4).filter(|p| p.eq_ignore_ascii_case("glm-")).and_then(|_| {
        let (major, rest) = model[4..].split_once('-')?;
        let minor = rest.split('-').next()?;
        let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        (number(major) && number(minor)).then(|| format!("glm-{major}.{rest}"))
    });
    versioned.unwrap_or_else(|| model.to_string())
}

/// Spasi dan garis bawah menjadi satu tanda hubung.
fn join_words(model: &str) -> String {
    let mut out = String::with_capacity(model.len());
    let mut gap = false;
    for c in model.chars() {
        let blank = c.is_whitespace() || c == '_';
        if !blank {
            out.push(c);
        } else if !gap {
            out.push('-');
        }
        gap = blank;
    }
    out
}

/// `None` = model tidak ada di tabel mana pun, jadi kemampuannya tidak diketahui.
pub fn known_capabilities(provider: &str, model: &str) -> Option<Capabilities> {
    if model.is_empty() {
        return None;
    }
    let tables = tables();
    let base = model.rsplit('/').next().unwrap_or(model);
    let commandcode = matches!(provider, "commandcode" | "cmc");

    let provider_rows = tables.providers.get(if commandcode { "commandcode" } else { provider });
    if let Some(row) = provider_rows.and_then(|rows| rows.get(model).or_else(|| rows.get(base))) {
        return Some(row.resolve());
    }
    if commandcode {
        return Some(Capabilities {
            vision: !commandcode_text_only(model),
            reasoning: true,
            thinking_format: Some("commandcode"),
            thinking_effort_supported: true,
            context_window: 1_000_000,
            // Upstream menolak `max_tokens` di atas ini.
            max_output: 200_000,
            ..DEFAULT_CAPABILITIES
        });
    }

    let dotted = dotted_glm(base);
    let exact = [base, model, &dotted].into_iter().find_map(|id| tables.models.get(id));
    let row = exact.or_else(|| {
        let spaced = join_words(&dotted);
        let mut patterns = tables.patterns.iter();
        patterns
            .find(|row| [&dotted, model, &spaced].into_iter().any(|id| match_pattern(&row.pattern, id)))
            .map(|row| &row.caps)
    });
    row.map(|row| {
        let mut caps = row.resolve();
        caps.vision = caps.vision || looks_like_vision_model(model);
        caps
    })
}

/// `/(?:^|\/)gpt-(?:5\.6|6)(?:[.-]|$)/i`.
fn openai_max_effort_model(model: &str) -> bool {
    let model = model.to_lowercase();
    let mut starts = std::iter::once(0).chain(model.match_indices('/').map(|(i, _)| i + 1));
    starts.any(|start| {
        ["gpt-5.6", "gpt-6"].iter().any(|prefix| {
            model[start..]
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-']))
        })
    })
}

/// `getThinkingLevels(provider, model)`. `None` = model tidak punya reasoning.
///
/// Kiro tidak lewat sini: effort-nya diurus di translator Kiro.
pub fn get_thinking_levels(provider: &str, model: &str) -> Option<Vec<String>> {
    let caps = get_capabilities_for_model(provider, model);
    if !caps.reasoning {
        return None;
    }
    let tables = tables();
    let base = model.strip_suffix(')').and_then(|m| m.rsplit_once('(')).map_or(model, |(id, _)| id.trim_end());
    let codebuddy = |id: &str| matches!(id, "codebuddy-cn" | "codebuddy-intl");
    let declared = (provider == "codex")
        .then(|| Registry::global().get("codex"))
        .flatten()
        .and_then(|codex| codex.models.iter().find(|m| m.id == base))
        .map(|m| m.thinking_levels.as_slice())
        .filter(|levels| !levels.is_empty());
    let levels = declared
        .or(caps.thinking_levels)
        .or_else(|| {
            tables
                .level_patterns
                .iter()
                .find(|row| {
                    row.provider
                        .as_deref()
                        .is_none_or(|p| p == provider || (codebuddy(p) && codebuddy(provider)))
                        && match_pattern(&row.pattern, model)
                })
                .map(|row| row.levels.as_slice())
        })
        .or_else(|| {
            (provider.starts_with("openai-compatible-") && openai_max_effort_model(base))
                .then_some(tables.max_effort_levels.as_slice())
        })
        .or_else(|| tables.levels_by_format.get(caps.thinking_format?).map(Vec::as_slice))
        .or_else(|| tables.levels_by_format.get("qwen").map(Vec::as_slice))?;
    Some(
        levels
            .iter()
            .filter(|level| caps.thinking_can_disable || *level != "none")
            .cloned()
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_beyond_claude_are_known() {
        for (model, format) in [
            ("gpt-5.6-sol", "openai"),
            ("deepseek-v4-pro", "deepseek"),
            ("glm-5.3", "zai"),
            ("gemini-3-pro", "gemini-level"),
            ("claude-opus-4-6", "claude-adaptive"),
        ] {
            let caps = get_capabilities_for_model("", model);
            assert!(caps.reasoning, "{model}");
            assert_eq!(caps.thinking_format, Some(format), "{model}");
        }
        assert!(!get_capabilities_for_model("", "model-tak-dikenal").reasoning);
    }

    #[test]
    fn provider_rows_win_and_vendor_prefix_is_ignored() {
        let direct = get_capabilities_for_model("", "claude-opus-4.7");
        let prefixed = get_capabilities_for_model("", "anthropic/claude-opus-4.7");
        assert_eq!(direct.max_output, prefixed.max_output);
        assert!(!get_capabilities_for_model("commandcode", "deepseek/deepseek-v4-pro").vision);
        assert!(get_capabilities_for_model("commandcode", "claude-sonnet-5").vision);
    }

    #[test]
    fn levels_respect_models_that_always_think() {
        let levels = |provider: &str, model: &str| get_thinking_levels(provider, model).unwrap();
        assert!(!levels("", "claude-opus-5-5").contains(&"none".to_string()));
        assert!(!levels("", "claude-opus-4-6").contains(&"xhigh".to_string()));
        assert!(levels("openai-compatible-x", "gpt-6").contains(&"max".to_string()));
        assert!(!levels("openai", "gpt-6").contains(&"max".to_string()));
        assert_eq!(get_thinking_levels("", "model-tak-dikenal"), None);
    }

    #[test]
    fn max_effort_pattern_needs_a_boundary() {
        assert!(openai_max_effort_model("vendor/gpt-5.6-sol"));
        assert!(!openai_max_effort_model("gpt-60"));
        assert!(!openai_max_effort_model("my-gpt-6"));
    }
}
