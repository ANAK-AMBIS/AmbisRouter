use ambis_router::account::Accounts;
use ambis_router::{Connection, Settings, Snapshot};
use serde_json::{json, Value};
use std::thread;
use std::time::Duration;

fn conn(id: &str, priority: i32) -> Connection {
    Connection {
        id: id.into(),
        provider: "openai".into(),
        auth_type: String::new(),
        name: None,
        email: None,
        priority,
        is_active: true,
        data: json!({ "apiKey": id }),
    }
}

fn settings(extra: Value) -> Settings {
    Settings { extra, ..Default::default() }
}

/// `siap | istirahat`, masing-masing berurutan.
fn order(accounts: &Accounts, settings: &Settings, model: &str, pool: &[Connection]) -> String {
    let (ready, resting) = accounts.order(settings, "openai", model, pool.to_vec());
    let ids = |list: Vec<Connection>| list.into_iter().map(|c| c.id).collect::<Vec<_>>().join(" ");
    format!("{} | {}", ids(ready), ids(resting))
}

#[test]
fn small_priority_numbers_go_first_and_unset_goes_last() {
    let accounts = Accounts::default();
    let pool = [conn("unset", 0), conn("b", 2), conn("c", 1), conn("a", 2)];
    assert_eq!(order(&accounts, &Settings::default(), "m", &pool), "c a b unset | ");
}

#[test]
fn pick_skips_inactive_and_other_providers() {
    let accounts = Accounts::default();
    let snap = Snapshot {
        connections: vec![
            Connection { is_active: false, ..conn("dead", 1) },
            Connection { provider: "claude".into(), ..conn("other", 1) },
            conn("live", 5),
        ],
        ..Default::default()
    };
    assert_eq!(accounts.pick(&snap, "openai", "m").unwrap().id, "live");
    assert!(accounts.pick(&snap, "missing", "m").is_none());
}

#[test]
fn a_limit_rests_one_model_only_and_success_ends_it() {
    let accounts = Accounts::default();
    let (none, pool) = (Settings::default(), [conn("a", 1), conn("b", 2)]);
    assert!(accounts.failed(&pool[0], "m", 429, "", None));
    assert_eq!(order(&accounts, &none, "m", &pool), "b | a");
    assert_eq!(order(&accounts, &none, "lain", &pool), "a b | ");
    let resting = accounts.resting(&pool[0]).unwrap();
    assert_eq!((resting.status, resting.models), (429, vec!["m".to_string()]));
    accounts.succeeded(&pool[0], "m");
    assert_eq!(order(&accounts, &none, "m", &pool), "a b | ");
    assert!(accounts.resting(&pool[0]).is_none());
}

#[test]
fn a_restricted_account_rests_for_every_model() {
    let accounts = Accounts::default();
    let pool = [conn("a", 1), conn("b", 2)];
    accounts.failed(&pool[0], "m", 403, "account restricted (11140): x", None);
    assert_eq!(order(&accounts, &Settings::default(), "lain", &pool), "b | a");
    assert!(accounts.resting(&pool[0]).unwrap().models.is_empty());
}

#[test]
fn a_rejected_request_does_not_rest_the_account() {
    let accounts = Accounts::default();
    let pool = [conn("a", 1)];
    assert!(!accounts.failed(&pool[0], "m", 400, "context too long", None));
    assert_eq!(order(&accounts, &Settings::default(), "m", &pool), "a | ");
}

#[test]
fn rest_follows_the_reported_time_and_backs_off_otherwise() {
    let accounts = Accounts::default();
    let pool = [conn("a", 1), conn("b", 2)];
    accounts.failed(&pool[0], "m", 429, "", Some("0.05"));
    accounts.failed(&pool[1], "m", 429, "", Some("60"));
    assert_eq!(order(&accounts, &Settings::default(), "m", &pool), " | a b");
    thread::sleep(Duration::from_millis(80));
    assert_eq!(order(&accounts, &Settings::default(), "m", &pool), "a | b");
    // Tingkat naik hanya setelah istirahat selesai, bukan setiap kegagalan.
    accounts.failed(&pool[0], "x", 429, "", None);
    accounts.failed(&pool[0], "x", 429, "", None);
    assert!(accounts.wait_for(&pool[0], "x").unwrap() <= Duration::from_secs(2));
    accounts.failed(&pool[0], "y", 429, "", None);
    assert!(accounts.wait_for(&pool[0], "y").unwrap() > Duration::from_secs(3));
}

#[test]
fn a_new_login_ends_the_rest() {
    let accounts = Accounts::default();
    let old = conn("a", 1);
    accounts.failed(&old, "m", 401, "", None);
    let fresh = Connection { data: json!({ "apiKey": "baru" }), ..old.clone() };
    assert_eq!(order(&accounts, &Settings::default(), "m", &[fresh]), "a | ");
    assert_eq!(order(&accounts, &Settings::default(), "m", &[old]), " | a");
}

#[test]
fn round_robin_changes_account_after_the_sticky_limit() {
    let accounts = Accounts::default();
    let pool = [conn("a", 1), conn("b", 2), conn("c", 3)];
    let turns = settings(json!({
        "fallbackStrategy": "fill-first",
        "providerStrategies": { "openai": { "fallbackStrategy": "round-robin", "stickyRoundRobinLimit": 2 } },
    }));
    let mut used = String::new();
    for _ in 0..8 {
        let (ready, _) = accounts.order(&turns, "openai", "m", pool.to_vec());
        accounts.used(&ready[0]);
        used += &ready[0].id;
    }
    assert_eq!(used, "aabbccaa");
}

#[test]
fn a_codex_account_can_be_limited_to_some_models() {
    let accounts = Accounts::default();
    let data = json!({ "accessToken": "t", "providerSpecificData": { "enabledModels": ["gpt-5.5"] } });
    let limited = Connection { provider: "codex".into(), data, ..conn("a", 1) };
    let count = |model| accounts.order(&Settings::default(), "codex", model, vec![limited.clone()]).0.len();
    assert_eq!((count("gpt-5.5"), count("gpt-6")), (1, 0));
}
