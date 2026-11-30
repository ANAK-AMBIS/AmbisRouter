use ambis_router::{ComboStrategy, Route, Snapshot};
use ambis_router::combo::FallbackComboStrategy;

fn route(provider: &str, model: &str) -> Route {
    Route {
        provider: provider.into(),
        model: model.into(),
        combo_name: None,
    }
}

#[test]
fn fallback_drops_duplicates_and_empty_models() {
    let snap = Snapshot::default();
    let ordered = FallbackComboStrategy::new().order(
        vec![
            route("a", "m1"),
            route("a", "m1"),
            route("b", ""),
            route("b", "m2"),
        ],
        &snap,
    );
    assert_eq!(ordered.len(), 2);
    assert_eq!(ordered[0].model, "m1");
    assert_eq!(ordered[1].provider, "b");
}
