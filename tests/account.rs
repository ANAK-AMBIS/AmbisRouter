use ambis_router::account::CooldownAccountPicker;
use ambis_router::{AccountPicker, Connection, Snapshot};
use serde_json::Value;
use std::thread;
use std::time::Duration;

fn conn(id: &str, provider: &str, priority: i32, is_active: bool) -> Connection {
    Connection {
        id: id.into(),
        provider: provider.into(),
        auth_type: String::new(),
        name: None,
        email: None,
        priority,
        is_active,
        data: Value::Null,
    }
}

fn snapshot(connections: Vec<Connection>) -> Snapshot {
    Snapshot {
        connections,
        ..Default::default()
    }
}

#[test]
fn picks_highest_priority_for_provider_with_id_tiebreak() {
    let picker = CooldownAccountPicker::new();
    let snap = snapshot(vec![
        conn("b", "openai", 10, true),
        conn("a", "openai", 10, true),
        conn("top", "claude", 99, true),
        conn("low", "openai", 1, true),
    ]);

    let picked = picker.pick(&snap, "openai").unwrap();
    assert_eq!(picked.id, "a");

    assert_eq!(picker.pick(&snap, "missing").map(|c| c.id), None);
}

#[test]
fn skips_inactive_connections() {
    let picker = CooldownAccountPicker::new();
    let snap = snapshot(vec![
        conn("dead", "openai", 100, false),
        conn("live", "openai", 5, true),
    ]);

    assert_eq!(picker.pick(&snap, "openai").unwrap().id, "live");
}

#[test]
fn cooldown_excludes_then_expires() {
    let picker = CooldownAccountPicker::new();
    let snap = snapshot(vec![
        conn("hot", "openai", 10, true),
        conn("backup", "openai", 1, true),
    ]);

    assert_eq!(picker.pick(&snap, "openai").unwrap().id, "hot");
    picker.mark_unavailable("hot", Duration::from_millis(50));
    assert_eq!(picker.pick(&snap, "openai").unwrap().id, "backup");

    thread::sleep(Duration::from_millis(120));
    assert_eq!(picker.pick(&snap, "openai").unwrap().id, "hot");
}
