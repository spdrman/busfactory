#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use fleet_rig::{fleet, size};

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
async fn a_bus_that_left_stays_listed_for_a_day_with_when_it_was_last_seen_597() {
    let fleet = fleet(&[("w1", size(4, 8)), ("w2", size(2, 4))]);
    fleet.tick().await;
    let first = fleet.coordinator.buses().await;
    assert!(first.gone.is_empty());
    assert_eq!(first.fleet_now, size(6, 12));
    assert_eq!(first.fleet_peak_24h, size(6, 12));

    fleet.backend.remove_bus("w2");
    fleet.clock.advance(HOUR_MS);
    fleet.tick().await;
    let later = fleet.coordinator.buses().await;
    assert_eq!(later.buses.len(), 1);
    assert_eq!(later.gone.len(), 1);
    assert_eq!(later.gone[0].id, "w2");
    assert_eq!(later.gone[0].last_seen_ms, fleet_rig::START);
    assert_eq!(later.gone[0].total, size(2, 4));
    assert_eq!(later.fleet_now, size(4, 8));
    assert_eq!(later.fleet_peak_24h, size(6, 12));

    fleet.clock.advance(25 * HOUR_MS);
    fleet.tick().await;
    let much_later = fleet.coordinator.buses().await;
    assert!(much_later.gone.is_empty());
    assert_eq!(much_later.fleet_peak_24h, size(4, 8));
}

#[tokio::test]
async fn a_bus_that_comes_back_is_no_longer_gone_597() {
    let fleet = fleet(&[("w1", size(4, 8))]);
    fleet.tick().await;
    fleet.backend.remove_bus("w1");
    fleet.clock.advance(HOUR_MS);
    fleet.tick().await;
    assert_eq!(fleet.coordinator.buses().await.gone.len(), 1);
    fleet.backend.add_bus("w1", size(4, 8));
    fleet.clock.advance(60_000);
    fleet.tick().await;
    let back = fleet.coordinator.buses().await;
    assert!(back.gone.is_empty());
    assert_eq!(back.buses.len(), 1);
}

#[tokio::test]
async fn every_change_in_membership_is_logged_597() {
    logged();
    let fleet = fleet(&[("watched-1", size(4, 8))]);
    fleet.tick().await;
    let text = logged();
    assert!(
        text.contains("bus joined") && text.contains("watched-1"),
        "{text}"
    );

    fleet.backend.remove_bus("watched-1");
    fleet.clock.advance(60_000);
    fleet.tick().await;
    let text = logged();
    assert!(
        text.contains("bus left the swarm") && text.contains("watched-1"),
        "{text}"
    );

    fleet.backend.add_bus("watched-1", size(4, 8));
    fleet.clock.advance(60_000);
    fleet.tick().await;
    assert!(logged().contains("bus returned"));
}
