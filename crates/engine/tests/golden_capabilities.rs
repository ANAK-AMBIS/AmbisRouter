//! Kemampuan dan level thinking setiap model di katalog harus sama dengan jawaban 9router.
//! Fixture-nya ditulis `scripts/gen-capabilities.mjs`.

use std::collections::BTreeMap;

use ambis_engine::capabilities::{get_capabilities_for_model, get_thinking_levels};

/// konteks, output, format thinking, flag, level
type Answer = (i64, i64, String, String, Option<String>);

fn ours(provider: &str, model: &str) -> Answer {
    let c = get_capabilities_for_model(provider, model);
    let flags = [
        (c.vision, 'v'),
        (c.pdf, 'p'),
        (c.reasoning, 'r'),
        (c.thinking_can_disable, 'd'),
        (c.thinking_effort_supported, 'e'),
        (c.forced_tool_choice, 'f'),
    ];
    // Effort Kiro diurus di translatornya.
    let levels = (provider != "kiro").then(|| get_thinking_levels(provider, model)).flatten();
    (
        c.context_window,
        c.max_output,
        c.thinking_format.unwrap_or_default().to_string(),
        flags.iter().filter(|(on, _)| *on).map(|(_, flag)| *flag).collect(),
        levels.map(|levels| levels.join(" ")),
    )
}

#[test]
fn every_catalog_model_matches_the_reference() {
    let expected: BTreeMap<String, BTreeMap<String, Answer>> =
        serde_json::from_str(include_str!("golden/capabilities.json")).unwrap();
    let mut wrong = Vec::new();
    let mut checked = 0;
    for (provider, models) in &expected {
        for (model, want) in models {
            checked += 1;
            let got = ours(provider, model);
            if got != *want {
                wrong.push(format!("{provider}/{model}\n  9router {want:?}\n  kita    {got:?}"));
            }
        }
    }
    assert!(checked > 1000, "fixture terlalu kecil: {checked}");
    assert!(wrong.is_empty(), "{} dari {checked} berbeda:\n{}", wrong.len(), wrong.join("\n"));
}
