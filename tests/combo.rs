use ambis_router::combo::{strategy, Combos, Strategy};
use ambis_router::{Route, Settings};
use serde_json::{json, Value};

fn route(provider: &str, model: &str) -> Route {
    Route { provider: provider.into(), model: model.into(), combo_name: Some("tim".into()) }
}

fn models(routes: &[Route]) -> String {
    routes.iter().map(|r| r.model.as_str()).collect::<Vec<_>>().join(" ")
}

#[test]
fn fallback_keeps_order_and_drops_duplicates_and_empty_models() {
    let routes = vec![route("a", "m1"), route("a", "m1"), route("b", ""), route("b", "m2")];
    let ordered = Combos::default().order(routes, &Settings::default(), &Value::Null);
    assert_eq!(models(&ordered), "m1 m2");
}

#[test]
fn a_combo_overrides_the_general_strategy() {
    let mut settings = Settings { combo_strategy: "round-robin".into(), ..Default::default() };
    assert_eq!(strategy(&settings, "tim"), Strategy::RoundRobin);
    settings.extra = json!({ "comboStrategies": { "tim": { "fallbackStrategy": "fusion" } } });
    assert_eq!(strategy(&settings, "tim"), Strategy::Fusion);
    assert_eq!(strategy(&settings, "lain"), Strategy::RoundRobin);
    assert_eq!(strategy(&Settings::default(), "tim"), Strategy::Fallback);
}

#[test]
fn round_robin_moves_on_after_the_sticky_limit() {
    let combos = Combos::default();
    let settings = Settings {
        combo_strategy: "round-robin".into(),
        combo_sticky_round_robin_limit: 2,
        ..Default::default()
    };
    let routes = vec![route("p", "a"), route("p", "b"), route("p", "c")];
    let turns: Vec<String> =
        (0..7).map(|_| models(&combos.order(routes.clone(), &settings, &Value::Null))).collect();
    assert_eq!(turns, ["a b c", "a b c", "b c a", "b c a", "c a b", "c a b", "a b c"]);
}

#[test]
fn an_image_brings_a_model_with_vision_to_the_front() {
    let routes = vec![route("deepseek", "deepseek-chat"), route("anthropic", "claude-sonnet-4-5")];
    let ask = |content: Value| {
        let body = json!({ "messages": [{ "role": "user", "content": content }] });
        models(&Combos::default().order(routes.clone(), &Settings::default(), &body))
    };
    assert_eq!(ask(json!("halo")), "deepseek-chat claude-sonnet-4-5");
    assert_eq!(ask(json!([{ "type": "image", "source": {} }])), "claude-sonnet-4-5 deepseek-chat");
}

#[test]
fn a_session_keeps_its_model_while_it_is_still_in_the_combo() {
    let combos = Combos::default();
    let routes = [route("p", "a"), route("p", "b")];
    combos.remember("tim", "sesi", &routes[1]);
    assert_eq!(combos.session_choice("tim", "sesi", &routes).unwrap().model, "b");
    assert!(combos.session_choice("tim", "sesi lain", &routes).is_none());
    assert!(combos.session_choice("tim", "sesi", &routes[..1]).is_none());
    combos.forget("tim", "sesi");
    assert!(combos.session_choice("tim", "sesi", &routes).is_none());
}
