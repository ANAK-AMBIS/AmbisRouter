use ambis_router::usage::{read_events, JsonlUsageWriter};
use ambis_router::{UsageEvent, UsageWriter};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("ambis-usage-test-{}-{nanos}", std::process::id()))
}

fn event(n: u64) -> UsageEvent {
    UsageEvent {
        ts_ms: 1_700_000_000_000 + n as u128,
        model: format!("model-{n}"),
        provider: "openai".into(),
        connection_id: if n == 0 { Some("conn-a".into()) } else { None },
        status: 200 + n as u16,
        latency_ms: 12 + n,
        prompt_tokens: 100 + n,
        completion_tokens: 20 + n,
        cached_tokens: 5 + n,
        saved_tokens: 0,
    }
}

fn assert_same(got: &UsageEvent, want: &UsageEvent) {
    assert_eq!(got.ts_ms, want.ts_ms);
    assert_eq!(got.model, want.model);
    assert_eq!(got.provider, want.provider);
    assert_eq!(got.connection_id, want.connection_id);
    assert_eq!(got.status, want.status);
    assert_eq!(got.latency_ms, want.latency_ms);
    assert_eq!(got.prompt_tokens, want.prompt_tokens);
    assert_eq!(got.completion_tokens, want.completion_tokens);
}

#[test]
fn appends_two_events_and_reads_them_back() {
    let root = temp_root();
    let path = root.join("new").join("nested").join("usage.jsonl");
    let parent = path.parent().unwrap();
    assert!(!parent.exists());

    let writer = JsonlUsageWriter::new(path.clone());
    let first = event(0);
    let second = event(1);
    writer.record(first.clone()).unwrap();
    writer.record(second.clone()).unwrap();

    assert!(path.is_file());
    let events = read_events(&path).unwrap();
    assert_eq!(events.len(), 2);
    assert_same(&events[0], &first);
    assert_same(&events[1], &second);

    std::fs::remove_dir_all(&root).unwrap();
}
