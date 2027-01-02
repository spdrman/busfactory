#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::luggage::{pack, PackOptions};
use busfactory_depot_core::{PassengerState, TicketId};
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
    let mut noise = name.bytes().fold(7u64, |seed, b| {
        seed.wrapping_mul(31).wrapping_add(u64::from(b))
    });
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

fn held(rig: &Rig) -> (u64, u64) {
    let db = rusqlite::Connection::open(rig.dir.path().join("state/journal.sqlite")).unwrap();
    let luggage: i64 = db
        .query_row("SELECT COALESCE(SUM(bytes), 0) FROM luggage", [], |r| {
            r.get(0)
        })
        .unwrap();
    let logs: i64 = db
        .query_row("SELECT COALESCE(SUM(log_bytes), 0) FROM trips", [], |r| {
            r.get(0)
        })
        .unwrap();
    fn dir_bytes(dir: &std::path::Path) -> u64 {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| match e.metadata() {
                Ok(m) if m.is_dir() => dir_bytes(&e.path()),
                Ok(m) => m.len(),
                Err(_) => 0,
            })
            .sum()
    }
    let parcels = dir_bytes(&rig.dir.path().join("state/parcels"));
    (luggage as u64, logs as u64 + parcels)
}

fn luggage_left(rig: &Rig) -> i64 {
    rusqlite::Connection::open(rig.dir.path().join("state/journal.sqlite"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM luggage", [], |r| r.get(0))
        .unwrap()
}

async fn queued_behind_a_full_bus(rig: &Rig, luggage: &str) {
    let mut hog = request("hog", &[]);
    hog.resources.memory_bytes = 12 * rig::GIB;
    hog.execution_timeout_seconds = 80_000;
    rig.start(hog).await;
    let mut waiting = request("waiting", &[]);
    waiting.resources.memory_bytes = 12 * rig::GIB;
    waiting.luggage = Some(luggage.to_owned());
    let passenger = rig
        .coordinator
        .submit(&rig::operator(), &waiting)
        .unwrap()
        .ticket_id;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
}

#[tokio::test]
async fn one_pass_over_the_ceiling_ends_under_ninety_percent_and_the_next_deletes_nothing_954() {
    capture_log();
    let ceiling = 9400;
    let rig = fleet("9400B").await;
    for n in 0..12 {
        stage(&rig, &format!("idle{n}"), 300);
    }
    finish(&rig, "young", None, 5000).await;
    let (luggage, results) = held(&rig);
    assert!(luggage + results > ceiling, "{luggage} {results}");
    rig.clock.advance(2 * HOUR_MS);
    rig.tick().await;
    let (luggage, results) = held(&rig);
    assert!(
        luggage + results <= ceiling / 10 * 9,
        "{luggage} + {results} is over 90% of the ceiling"
    );
    let left = luggage_left(&rig);
    stage(&rig, "uploaded-again", 300);
    for _ in 0..3 {
        rig.clock.advance(60_000);
        rig.tick().await;
    }
    assert_eq!(luggage_left(&rig), left + 1, "the next pass deleted again");
    let lines = logged("the cleanup deleted from the state directory");
    assert_eq!(lines.len(), 1, "{lines:?}");
}

#[tokio::test]
async fn luggage_a_queued_passenger_names_is_never_deleted_954() {
    let rig = fleet("1000B").await;
    let luggage = stage(&rig, "source", 5000);
    queued_behind_a_full_bus(&rig, &luggage).await;
    rig.clock.advance(3 * HOUR_MS);
    for _ in 0..3 {
        rig.tick().await;
    }
    assert!(rig.coordinator.has_luggage("local", &luggage).unwrap());
}

#[tokio::test]
async fn the_over_ceiling_text_names_luggage_parcels_and_what_can_be_freed_954() {
    let rig = fleet("1000B").await;
    let luggage = stage(&rig, "source", 5000);
    queued_behind_a_full_bus(&rig, &luggage).await;
    finish(&rig, "young", None, 4000).await;
    rig.tick().await;
    let (luggage_bytes, result_bytes) = held(&rig);
    let text = rig
        .coordinator
        .fleet_status()
        .await
        .state_over_ceiling
        .expect("over the ceiling");
    for part in [
        format!("luggage {luggage_bytes} bytes"),
        format!("parcels and logs {result_bytes} bytes"),
        format!("{result_bytes} bytes of that can be freed as it ages"),
    ] {
        assert!(text.contains(&part), "{part:?} is not in {text:?}");
    }
}

#[tokio::test]
async fn the_cannot_free_more_breakdown_is_logged_once_an_hour_954() {
    capture_log();
    let rig = fleet("1000B").await;
    let luggage = stage(&rig, "source", 5000);
    queued_behind_a_full_bus(&rig, &luggage).await;
    finish(&rig, "young", None, 4000).await;
    for _ in 0..50 {
        rig.clock.advance(60_000);
        rig.tick().await;
    }
    let lines = logged("parcels and logs");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("WARN"), "{lines:?}");
    rig.clock.advance(HOUR_MS + 60_000);
    rig.tick().await;
    let lines = logged("parcels and logs");
    assert_eq!(lines.len(), 2, "{lines:?}");
}
