#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::cli::Action;
use busfactory_depot::commands::run_with;
use busfactory_depot::doctor::examine;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::luggage::{pack, PackOptions};
use busfactory_depot_core::{PassengerState, TicketId};
use rig::{chunk, digest, info, operator, request, rig_with, Rig, Trip};

const HOUR_MS: u64 = 3_600_000;
const CHILD: &str = "CEILING_SWEEP_901_CHILD";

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

fn capture_log() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(|| Captured)
            .init();
    });
    CAPTURED.with(|log| log.borrow_mut().clear());
}

fn logged(text: &str) -> Vec<String> {
    CAPTURED.with(|log| {
        String::from_utf8_lossy(&log.borrow())
            .lines()
            .filter(|line| line.contains(text))
            .map(str::to_owned)
            .collect()
    })
}

async fn fleet(ceiling: &str) -> Rig {
    rig_with(|config, _| config.cleanup.state_dir_ceiling = ceiling.into()).await
}

fn stage(rig: &Rig, name: &str, size: usize) -> String {
    let source = rig.dir.path().join(format!("source-{name}"));
    std::fs::create_dir_all(&source).unwrap();
    let mut noise = name.bytes().fold(7u64, |seed, b| seed * 31 + u64::from(b));
    let content: Vec<u8> = (0..size)
        .map(|_| {
            noise = noise
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (noise >> 56) as u8
        })
        .collect();
    std::fs::write(source.join("f"), content).unwrap();
    let upload = rig.coordinator.staging_dir().join("upload");
    let packed = pack(&source, &upload, &PackOptions::default()).unwrap();
    let id = packed.manifest.digest();
    let bytes = std::fs::metadata(&upload).unwrap().len();
    rig.coordinator
        .stage("local", &id, &packed.manifest, &upload, bytes)
        .unwrap();
    id
}

async fn finish(rig: &Rig, key: &str, luggage: Option<&str>, size: usize) -> TicketId {
    let mut wanted = request(key, &[("out", true)]);
    wanted.luggage = luggage.map(str::to_owned);
    let trip = rig.start(wanted).await;
    rig.logs(&trip, &[chunk(1, "ran\n")]).await;
    let parcel = vec![b'x'; size];
    rig.upload(&trip, &digest(&parcel), &parcel).await;
    let mut report = trip.exited(rig, 0);
    report.parcels = vec![info("a1", "out", &parcel)];
    report.last_log_seq = 1;
    rig.report(&trip, &report).await;
    rig.finish(&trip, 0).await;
    assert_eq!(rig.state(trip.passenger), PassengerState::Succeeded);
    trip.passenger
}

async fn is_kept(rig: &Rig, passenger: TicketId) -> bool {
    let output = rig
        .coordinator
        .logs(&operator(), passenger, 0, 1024)
        .await
        .unwrap();
    let parcels = rig.coordinator.parcels(&operator(), passenger).unwrap();
    assert_eq!(output.chunks.is_empty(), parcels.parcels.is_empty());
    !output.chunks.is_empty()
}

async fn ceiling_warnings(rig: &Rig) -> Vec<serde_json::Value> {
    let mut config = DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    let report = serde_json::to_value(examine(&config).await).unwrap();
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["id"] == "state-ceiling")
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_sweep_over_the_ceiling_never_takes_what_finished_a_moment_ago_901() {
    let rig = fleet("10000B").await;
    let first = finish(&rig, "first", None, 4000).await;
    let second = finish(&rig, "second", None, 4000).await;
    let third = finish(&rig, "third", None, 4000).await;
    rig.clock.advance(60_000);
    rig.tick().await;
    for passenger in [first, second, third] {
        assert!(is_kept(&rig, passenger).await);
    }
}

#[tokio::test]
async fn the_oldest_results_go_first_and_only_as_many_as_it_takes_to_reach_ninety_percent_901() {
    let rig = fleet("10000B").await;
    let oldest = finish(&rig, "oldest", None, 3000).await;
    rig.clock.advance(HOUR_MS);
    let older = finish(&rig, "older", None, 3000).await;
    rig.clock.advance(HOUR_MS);
    let old = finish(&rig, "old", None, 3000).await;
    rig.clock.advance(48 * HOUR_MS);
    let new = finish(&rig, "new", None, 3000).await;
    for passenger in [oldest, older] {
        assert!(
            !is_kept(&rig, passenger).await,
            "down to 90% of the ceiling"
        );
    }
    for passenger in [old, new] {
        assert!(is_kept(&rig, passenger).await, "more went than was needed");
    }
}

#[tokio::test]
async fn what_the_sum_counts_as_kept_is_kept_901() {
    let rig = fleet("10000B").await;
    let two_and_a_half_days = finish(&rig, "a", None, 4000).await;
    rig.clock.advance(24 * HOUR_MS);
    let one_and_a_half_days = finish(&rig, "b", None, 4000).await;
    rig.clock.advance(36 * HOUR_MS);
    let now = finish(&rig, "c", None, 4000).await;
    assert!(!is_kept(&rig, two_and_a_half_days).await);
    assert!(
        is_kept(&rig, one_and_a_half_days).await,
        "it fits, so it stays"
    );
    assert!(is_kept(&rig, now).await);
}

#[tokio::test]
async fn unused_luggage_goes_before_any_result_901() {
    let rig = fleet("9000B").await;
    let luggage = stage(&rig, "source", 5000);
    let old = finish(&rig, "old", Some(&luggage), 3000).await;
    rig.clock.advance(30 * HOUR_MS);
    let new = finish(&rig, "new", None, 3000).await;
    assert!(!rig.coordinator.has_luggage("local", &luggage).unwrap());
    assert!(!rig
        .dir
        .path()
        .join(format!("state/luggage/{luggage}.tar.zst"))
        .exists());
    assert!(is_kept(&rig, old).await);
    assert!(is_kept(&rig, new).await);
}

#[tokio::test]
async fn the_luggage_used_longest_ago_goes_first_901() {
    let rig = fleet("9000B").await;
    let reused = stage(&rig, "reused", 4000);
    finish(&rig, "a", Some(&reused), 100).await;
    rig.clock.advance(HOUR_MS);
    let idle = stage(&rig, "idle", 4000);
    finish(&rig, "b", Some(&idle), 100).await;
    rig.clock.advance(20 * HOUR_MS);
    finish(&rig, "c", Some(&reused), 100).await;
    rig.clock.advance(2 * HOUR_MS);
    finish(&rig, "d", None, 1000).await;
    assert!(!rig.coordinator.has_luggage("local", &idle).unwrap());
    assert!(
        rig.coordinator.has_luggage("local", &reused).unwrap(),
        "one was enough"
    );
}

#[tokio::test]
async fn luggage_staged_a_moment_ago_waits_for_its_passenger_901() {
    let rig = fleet("1000B").await;
    let luggage = stage(&rig, "source", 5000);
    rig.clock.advance(60_000);
    rig.tick().await;
    assert!(rig.coordinator.has_luggage("local", &luggage).unwrap());
    finish(&rig, "a", Some(&luggage), 10).await;
    rig.clock.advance(2 * HOUR_MS);
    rig.tick().await;
    assert!(!rig.coordinator.has_luggage("local", &luggage).unwrap());
}

#[tokio::test]
async fn an_unfinished_trip_and_its_luggage_count_and_are_never_touched_901() {
    let rig = fleet("6000B").await;
    let old = finish(&rig, "old", None, 4000).await;
    rig.clock.advance(30 * HOUR_MS);
    let luggage = stage(&rig, "source", 1000);
    let mut wanted = request("running", &[]);
    wanted.luggage = Some(luggage.clone());
    wanted.execution_timeout_seconds = 80_000;
    let running = rig.start(wanted).await;
    rig.logs(&running, &[chunk(1, &"y".repeat(5000))]).await;
    rig.clock.advance(2 * HOUR_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert!(!is_kept(&rig, old).await, "the running trip's bytes count");
    let output = rig
        .coordinator
        .logs(&operator(), running.passenger, 0, 10_000)
        .await
        .unwrap();
    assert_eq!(output.chunks.len(), 1);
    assert!(rig.coordinator.has_luggage("local", &luggage).unwrap());
}

async fn start_unfinished(rig: &Rig, luggage: Option<&str>, extra: Option<&str>) -> Trip {
    let mut wanted = request("unfinished", &[("out", false)]);
    wanted.luggage = luggage.map(str::to_owned);
    if let Some(extra) = extra {
        wanted.extra_luggage.insert("OTHER".into(), extra.into());
    }
    wanted.execution_timeout_seconds = 80_000;
    rig.start(wanted).await
}

fn forget_how_it_ended(rig: &Rig, state: &str) {
    rusqlite::Connection::open(rig.dir.path().join("state/journal.sqlite"))
        .unwrap()
        .execute(
            "UPDATE trips SET state = ?1, finished_ms = NULL, gone = 1, created_ms = 1, updated_ms = 1",
            [state],
        )
        .unwrap();
}

#[tokio::test]
async fn an_unfinished_trip_keeps_its_output_however_old_it_is_901() {
    for state in ["running", "collecting", "outcome_unknown"] {
        let rig = fleet("1000B").await;
        let passenger = finish(&rig, "a", None, 4000).await;
        forget_how_it_ended(&rig, state);
        rig.clock.advance(30 * 24 * HOUR_MS);
        rig.coordinator.reconcile().await.unwrap();
        assert!(is_kept(&rig, passenger).await, "{state}");
    }
}

#[tokio::test]
async fn luggage_of_an_unfinished_trip_outlives_the_retention_901() {
    let rig = fleet("50GiB").await;
    let luggage = stage(&rig, "source", 1000);
    finish(&rig, "a", Some(&luggage), 10).await;
    forget_how_it_ended(&rig, "outcome_unknown");
    rig.clock.advance(30 * 24 * HOUR_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.coordinator.has_luggage("local", &luggage).unwrap());
}

#[tokio::test]
async fn luggage_shared_with_an_unfinished_trip_stays_901() {
    let rig = fleet("1000B").await;
    let shared = stage(&rig, "shared", 5000);
    finish(&rig, "done", Some(&shared), 10).await;
    start_unfinished(&rig, Some(&shared), None).await;
    rig.clock.advance(3 * HOUR_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.coordinator.has_luggage("local", &shared).unwrap());
}

#[tokio::test]
async fn extra_luggage_of_an_unfinished_trip_stays_901() {
    let rig = fleet("1000B").await;
    let extra = stage(&rig, "extra", 5000);
    start_unfinished(&rig, None, Some(&extra)).await;
    rig.clock.advance(3 * HOUR_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.coordinator.has_luggage("local", &extra).unwrap());
}

#[tokio::test]
async fn the_parcels_of_a_settled_trip_are_measured_once_901() {
    let rig = fleet("10000B").await;
    let passenger = finish(&rig, "a", None, 4000).await;
    rig.clock.advance(25 * HOUR_MS);
    rig.tick().await;
    let trip = rig.status(passenger).trip.id;
    let parcels = rig.dir.path().join(format!("state/parcels/{trip}"));
    std::fs::write(parcels.join("grown"), vec![b'x'; 20_000]).unwrap();
    for _ in 0..3 {
        rig.clock.advance(60_000);
        rig.tick().await;
    }
    assert!(
        is_kept(&rig, passenger).await,
        "the directory was read again"
    );
}

#[tokio::test]
async fn the_parcels_of_an_unfinished_trip_are_measured_again_901() {
    let rig = fleet("10000B").await;
    let old = finish(&rig, "old", None, 4000).await;
    rig.clock.advance(30 * HOUR_MS);
    let running = start_unfinished(&rig, None, None).await;
    rig.clock.advance(2 * HOUR_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert!(is_kept(&rig, old).await);
    let parcel = vec![b'y'; 8000];
    rig.upload(&running, &digest(&parcel), &parcel).await;
    rig.coordinator.reconcile().await.unwrap();
    assert!(!is_kept(&rig, old).await, "the new upload counts");
}

#[tokio::test]
async fn a_ceiling_that_cannot_be_met_is_a_warning_in_the_log_and_in_doctor_901() {
    capture_log();
    let rig = fleet("1000B").await;
    let result = finish(&rig, "a", None, 4000).await;
    rig.clock.advance(23 * HOUR_MS);
    for _ in 0..3 {
        rig.tick().await;
    }
    assert!(is_kept(&rig, result).await, "younger than 24 hours");
    let warned = logged("cleanup.state_dir_ceiling");
    assert_eq!(
        warned.len(),
        2,
        "once when the result finished, once an hour later: {warned:?}"
    );
    assert!(warned[0].contains("WARN"), "{warned:?}");
    let found = ceiling_warnings(&rig).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["verdict"], "warn");
    assert!(!found[0]["fix"].as_str().unwrap().is_empty());

    rig.clock.advance(2 * HOUR_MS);
    rig.tick().await;
    assert!(!is_kept(&rig, result).await);
    let found = ceiling_warnings(&rig).await;
    assert!(found.is_empty(), "it fits again: {found:?}");
}

#[tokio::test]
async fn a_sweep_that_deletes_something_logs_one_line_with_counts_and_bytes_901() {
    capture_log();
    let rig = fleet("1000B").await;
    let luggage = stage(&rig, "source", 2000);
    let staged = std::fs::metadata(
        rig.dir
            .path()
            .join(format!("state/luggage/{luggage}.tar.zst")),
    )
    .unwrap()
    .len();
    finish(&rig, "a", Some(&luggage), 3000).await;
    let line = "the cleanup deleted from the state directory";
    assert!(logged(line).is_empty());
    rig.clock.advance(25 * HOUR_MS);
    for _ in 0..3 {
        rig.tick().await;
    }
    let lines = logged(line);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let bytes = staged + 3000 + "ran\n".len() as u64;
    assert!(
        lines[0].contains(&format!("results=1 luggage=1 bytes={bytes} ")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn purged_child_901() {
    let Ok(why) = std::env::var(CHILD) else {
        return;
    };
    let (ceiling, hours) = match why.as_str() {
        "ceiling" => ("1000B", 25),
        _ => ("50GiB", 8 * 24),
    };
    let rig = fleet(ceiling).await;
    let passenger = finish(&rig, "a", None, 4000).await;
    rig.clock.advance(hours * HOUR_MS);
    rig.tick().await;
    assert!(!is_kept(&rig, passenger).await);
    let read = Action::Logs {
        passenger,
        follow: false,
        cursor: 0,
    };
    let code = run_with(
        read,
        &DepotConfig::default(),
        &rig.client(),
        false,
        rig.dir.path(),
    )
    .await;
    assert_eq!(code, 0);
}

fn what_logs_printed(why: &str) -> String {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "purged_child_901", "--nocapture"])
        .env(CHILD, why)
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{printed}");
    assert!(!printed.contains("log limit"), "{printed}");
    assert!(!printed.contains("more may follow"), "{printed}");
    printed
}

#[test]
fn a_result_the_ceiling_took_says_so_901() {
    let printed = what_logs_printed("ceiling");
    assert!(
        printed.contains("purged by the cleanup, limit cleanup.state_dir_ceiling = 1000B"),
        "{printed}"
    );
}

#[test]
fn a_result_past_its_retention_says_so_901() {
    let printed = what_logs_printed("age");
    assert!(
        printed.contains("purged by the cleanup, limit limits.retention_days = 7"),
        "{printed}"
    );
}
