#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::clock::Clock;
use rig::{chunk, digest, info, request, rig_with, Rig};

const HOUR_MS: u64 = 3_600_000;
thread_local! {
    static CAPTURED: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Captured;

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with(|log| log.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn results_kept(dir: &tempfile::TempDir) -> i64 {
    rusqlite::Connection::open(dir.path().join("state/journal.sqlite"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM trips WHERE purged = 0", [], |r| {
            r.get(0)
        })
        .unwrap()
}

fn start_row(rig: &Rig, at_ms: u64) {
    rusqlite::Connection::open(rig.dir.path().join("state/journal.sqlite"))
        .unwrap()
        .execute(
            "INSERT INTO audit (at_ms, actor, kind, subject, detail) VALUES (?1, 'coordinator', 'start', 'fleet', '{}')",
            [at_ms as i64],
        )
        .unwrap();
}

async fn full_fleet_a_day_later() -> Rig {
    let rig = rig_with(|config, _| config.cleanup.state_dir_ceiling = "10000B".into()).await;
    for key in ["a", "b", "c"] {
        let trip = rig.start(request(key, &[("out", true)])).await;
        rig.logs(&trip, &[chunk(1, "ran\n")]).await;
        let parcel = vec![b'x'; 4000];
        rig.upload(&trip, &digest(&parcel), &parcel).await;
        let mut report = trip.exited(&rig, 0);
        report.parcels = vec![info("a1", "out", &parcel)];
        report.last_log_seq = 1;
        rig.report(&trip, &report).await;
        rig.finish(&trip, 0).await;
        rig.clock.advance(HOUR_MS);
    }
    rig.clock.advance(30 * HOUR_MS);
    rig
}

#[tokio::test]
async fn a_restart_over_the_ceiling_deletes_no_result_for_the_grace_period_950() {
    let rig = full_fleet_a_day_later().await;
    start_row(&rig, rig.clock.now_ms());
    assert_eq!(results_kept(&rig.dir), 3);
    for _ in 0..25 {
        rig.coordinator.reconcile().await.unwrap();
        rig.clock.advance(60_000);
    }
    assert_eq!(results_kept(&rig.dir), 3, "a result went inside the grace");
}

#[tokio::test]
async fn the_sweep_resumes_once_the_grace_has_passed_950() {
    let rig = full_fleet_a_day_later().await;
    start_row(&rig, rig.clock.now_ms());
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(results_kept(&rig.dir), 3);
    rig.clock.advance(HOUR_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert!(results_kept(&rig.dir) < 3, "the sweep never came back");
}

#[tokio::test]
async fn during_the_grace_the_state_is_still_reported_over_the_ceiling_and_a_warning_names_both_950(
) {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(|| Captured)
        .init();
    let rig = full_fleet_a_day_later().await;
    start_row(&rig, rig.clock.now_ms());
    rig.coordinator.reconcile().await.unwrap();
    let text = rig
        .coordinator
        .fleet_status()
        .await
        .state_over_ceiling
        .expect("over the ceiling");
    assert!(
        text.contains("cleanup.state_dir_ceiling = 10000B"),
        "{text}"
    );
    assert!(text.contains("after a start"), "{text}");
    let lines: Vec<String> = CAPTURED.with(|log| {
        String::from_utf8_lossy(&log.borrow())
            .lines()
            .filter(|line| line.contains("after a start"))
            .map(str::to_owned)
            .collect()
    });
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("WARN"), "{lines:?}");
    assert!(lines[0].contains("10000B"), "{lines:?}");
}

#[tokio::test]
async fn the_grace_follows_the_newest_start_row_not_the_latest_timestamp_950() {
    let rig = full_fleet_a_day_later().await;
    let now = rig.clock.now_ms();
    start_row(&rig, now + 10 * HOUR_MS);
    start_row(&rig, now - HOUR_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert!(
        results_kept(&rig.dir) < 3,
        "a stale future start held the sweep"
    );
}
