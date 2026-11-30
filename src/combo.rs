use crate::contracts::{ComboStrategy, Route, Snapshot};
use std::collections::HashSet;

#[derive(Default)]
pub struct FallbackComboStrategy;

impl FallbackComboStrategy {
    pub fn new() -> Self {
        Self
    }
}

impl ComboStrategy for FallbackComboStrategy {
    fn order(&self, routes: Vec<Route>, _snap: &Snapshot) -> Vec<Route> {
        // ponytail: fallback = urutan asli; sticky/fusion/smart masuk Fase 7.
        let mut seen = HashSet::new();
        routes
            .into_iter()
            .filter(|r| !r.model.is_empty())
            .filter(|r| seen.insert((r.provider.clone(), r.model.clone())))
            .collect()
    }
}
