#[path = "common/pool_rig.rs"]
mod pool_rig;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use pool_rig::{pool, size};

struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn logged() -> String {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    let log = LOG.get_or_init(|| {
        let log: Arc<Mutex<Vec<u8>>> = Arc::default();
        let sink = log.clone();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Capture(sink.clone()))
            .init();
        log
    });
    String::from_utf8_lossy(&log.lock().unwrap()).into_owned()
}

const HOUR_MS: u64 = 3600 * 1000;

#[tokio::test]
async fn a_node_that_left_stays_listed_for_a_day_with_when_it_was_last_seen_597() {
    let pool = pool(&[("w1", size(4, 8)), ("w2", size(2, 4))]);
    pool.tick().await;
    let first = pool.coordinator.workers().await;
    assert!(first.gone.is_empty());
    assert_eq!(first.pool_now, size(6, 12));
    assert_eq!(first.pool_peak_24h, size(6, 12));

    pool.backend.remove_worker("w2");
    pool.clock.advance(HOUR_MS);
    pool.tick().await;
    let later = pool.coordinator.workers().await;
    assert_eq!(later.workers.len(), 1);
    assert_eq!(later.gone.len(), 1);
    assert_eq!(later.gone[0].id, "w2");
    assert_eq!(later.gone[0].last_seen_ms, pool_rig::START);
    assert_eq!(later.gone[0].total, size(2, 4));
    assert_eq!(later.pool_now, size(4, 8));
    assert_eq!(later.pool_peak_24h, size(6, 12));

    pool.clock.advance(25 * HOUR_MS);
    pool.tick().await;
    let much_later = pool.coordinator.workers().await;
    assert!(much_later.gone.is_empty());
    assert_eq!(much_later.pool_peak_24h, size(4, 8));
}

#[tokio::test]
async fn a_node_that_comes_back_is_no_longer_gone_597() {
    let pool = pool(&[("w1", size(4, 8))]);
    pool.tick().await;
    pool.backend.remove_worker("w1");
    pool.clock.advance(HOUR_MS);
    pool.tick().await;
    assert_eq!(pool.coordinator.workers().await.gone.len(), 1);
    pool.backend.add_worker("w1", size(4, 8));
    pool.clock.advance(60_000);
    pool.tick().await;
    let back = pool.coordinator.workers().await;
    assert!(back.gone.is_empty());
    assert_eq!(back.workers.len(), 1);
}

#[tokio::test]
async fn every_change_in_membership_is_logged_597() {
    logged();
    let pool = pool(&[("watched-1", size(4, 8))]);
    pool.tick().await;
    let text = logged();
    assert!(
        text.contains("node joined") && text.contains("watched-1"),
        "{text}"
    );

    pool.backend.remove_worker("watched-1");
    pool.clock.advance(60_000);
    pool.tick().await;
    let text = logged();
    assert!(
        text.contains("node left the swarm") && text.contains("watched-1"),
        "{text}"
    );

    pool.backend.add_worker("watched-1", size(4, 8));
    pool.clock.advance(60_000);
    pool.tick().await;
    assert!(logged().contains("node returned"));
}
