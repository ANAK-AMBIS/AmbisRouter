use ambis_router::model::ComboModelResolver;
use ambis_router::{BridgeError, Combo, ModelResolver, Route, Snapshot};
use std::collections::HashMap;

fn snap_with_aliases(pairs: &[(&str, &str)]) -> Snapshot {
    Snapshot {
        aliases: pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
        ..Default::default()
    }
}

fn resolve(snap: &Snapshot, requested: &str) -> Vec<Route> {
    ComboModelResolver::new().resolve(snap, requested).unwrap()
}

#[test]
fn alias_chain_resolves_two_hops() {
    let snap = snap_with_aliases(&[("a", "b"), ("b", "vendor/model-b")]);
    let routes = resolve(&snap, "a");
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].provider, "vendor");
    assert_eq!(routes[0].model, "model-b");
    assert_eq!(routes[0].combo_name, None);
}

#[test]
fn alias_target_can_be_combo() {
    let mut snap = snap_with_aliases(&[("shortcut", "duo")]);
    snap.combos = vec![Combo {
        id: "c1".into(),
        name: "duo".into(),
        kind: None,
        models: vec!["x/one".into(), "y/two".into()],
    }];
    let routes = resolve(&snap, "shortcut");
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0].model, "one");
    assert_eq!(routes[0].combo_name.as_deref(), Some("duo"));
    assert_eq!(routes[1].provider, "y");
    assert_eq!(routes[1].combo_name.as_deref(), Some("duo"));
}

#[test]
fn combo_expands_one_route_per_member() {
    let snap = Snapshot {
        combos: vec![Combo {
            id: "c1".into(),
            name: "mix".into(),
            kind: Some("fallback".into()),
            models: vec!["openai/gpt-4o".into(), "anthropic/claude".into(), "bare".into()],
        }],
        ..Default::default()
    };
    let routes = resolve(&snap, "mix");
    assert_eq!(routes.len(), 3);
    assert_eq!(routes[0].provider, "openai");
    assert_eq!(routes[0].model, "gpt-4o");
    assert_eq!(routes[1].provider, "anthropic");
    assert_eq!(routes[2].provider, "openai");
    assert_eq!(routes[2].model, "bare");
    assert!(routes.iter().all(|r| r.combo_name.as_deref() == Some("mix")));
}

#[test]
fn provider_model_splits_at_first_slash_and_defaults_to_openai() {
    let snap = Snapshot::default();
    let routes = resolve(&snap, "foo/bar/baz");
    assert_eq!(routes[0].provider, "foo");
    assert_eq!(routes[0].model, "bar/baz");

    let routes = resolve(&snap, "gpt-4o-mini");
    assert_eq!(routes[0].provider, "openai");
    assert_eq!(routes[0].model, "gpt-4o-mini");
    assert_eq!(routes[0].combo_name, None);
}

#[test]
fn marker_is_stripped() {
    let snap = snap_with_aliases(&[("gpt", "vendor/gpt")]);
    let routes = resolve(&snap, "[1m]gpt");
    assert_eq!(routes[0].provider, "vendor");
    assert_eq!(routes[0].model, "gpt");

    let routes = resolve(&snap, "plain[1m]");
    assert_eq!(routes[0].provider, "openai");
    assert_eq!(routes[0].model, "plain");
}

#[test]
fn alias_cycle_does_not_loop() {
    let snap = snap_with_aliases(&[("a", "b"), ("b", "a")]);
    let routes = resolve(&snap, "a");
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].provider, "openai");
    assert_eq!(routes[0].model, "a");
}

#[test]
fn empty_provider_or_model_is_not_found() {
    let snap = Snapshot::default();
    for bad in ["", "[1m]", "/foo", "foo/"] {
        assert!(
            matches!(
                ComboModelResolver::new().resolve(&snap, bad),
                Err(BridgeError::NotFound(_))
            ),
            "expected NotFound for {bad:?}"
        );
    }
}
