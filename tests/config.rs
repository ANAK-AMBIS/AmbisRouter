use ambis_router::config::ConfigLoader;
use ambis_router::{BridgeError, ConfigStore, Snapshot};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

struct FakeStore {
    loads: AtomicUsize,
    fail: AtomicBool,
}

impl FakeStore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            loads: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
        })
    }

    fn count(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }

    fn fail(&self, value: bool) {
        self.fail.store(value, Ordering::SeqCst);
    }
}

impl ConfigStore for FakeStore {
    fn load(&self) -> Result<Snapshot, BridgeError> {
        let n = self.loads.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail.load(Ordering::SeqCst) {
            return Err(BridgeError::Config("boom".into()));
        }
        let mut snap = Snapshot::default();
        snap.settings.combo_strategy = format!("s{n}");
        Ok(snap)
    }
}

#[test]
fn cached_until_ttl_then_reload() {
    let store = FakeStore::new();
    let loader = ConfigLoader::new(store.clone(), Duration::from_millis(80));

    let first = loader.snapshot();
    assert_eq!(first.settings.combo_strategy, "s1");
    assert!(Arc::ptr_eq(&first, &loader.snapshot()));
    assert_eq!(store.count(), 1);

    sleep(Duration::from_millis(160));
    let second = loader.snapshot();
    assert_eq!(second.settings.combo_strategy, "s2");
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(store.count(), 2);
}

#[test]
fn load_error_keeps_stale_cache() {
    let store = FakeStore::new();
    let loader = ConfigLoader::new(store.clone(), Duration::from_millis(80));

    let cached = loader.snapshot();
    assert_eq!(cached.settings.combo_strategy, "s1");

    store.fail(true);
    sleep(Duration::from_millis(160));
    let still = loader.snapshot();
    assert!(Arc::ptr_eq(&cached, &still));
    assert_eq!(still.settings.combo_strategy, "s1");
    assert_eq!(store.count(), 2);

    // Gagal tidak memperbarui timestamp, jadi call berikutnya langsung coba load lagi.
    store.fail(false);
    let fresh = loader.snapshot();
    assert_eq!(fresh.settings.combo_strategy, "s3");
    assert_eq!(store.count(), 3);
}

#[test]
fn first_load_error_returns_default_without_panic() {
    let store = FakeStore::new();
    store.fail(true);
    let loader = ConfigLoader::new(store.clone(), Duration::from_millis(80));

    let snap = loader.snapshot();
    assert_eq!(snap.settings.combo_strategy, "");
    assert_eq!(store.count(), 1);
}
