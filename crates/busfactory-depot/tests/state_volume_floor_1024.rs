#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::commands::disk_figures;
use busfactory_depot::doctor::examine;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::luggage::{pack, PackOptions};
use rig::{request, rig_with, Rig};

const HOUR_MS: u64 = 3_600_000;
const GIB: u64 = 1 << 30;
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

async fn volume_with_floor(floor_bytes: impl FnOnce(u64) -> u64) -> Rig {
    rig_with(|config, dir| {
        let (free, _) = disk_figures(dir).expect("the scratch volume reports its space");
        config.cleanup.state_dir_ceiling = "1GiB".into();
        config.limits.disk_floor_percent = 0;
        config.limits.disk_floor_bytes = Some(format!("{}B", floor_bytes(free)));
    })
    .await
}

async fn floor_above_the_free_space() -> Rig {
    volume_with_floor(|free| free + 4 * GIB).await
}

async fn floor_far_below_the_free_space() -> Rig {
    volume_with_floor(|_| 1).await
}

fn stage(rig: &Rig, name: &str) -> String {
    let source = rig.dir.path().join(format!("source-{name}"));
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("f"), name.repeat(200)).unwrap();
    let upload = rig.coordinator.staging_dir().join("upload");
    let packed = pack(&source, &upload, &PackOptions::default()).unwrap();
    let id = packed.manifest.digest();
    let bytes = std::fs::metadata(&upload).unwrap().len();
    rig.coordinator
        .stage(&id, &packed.manifest, &upload, bytes)
        .unwrap();
    id
}

fn luggage_left(rig: &Rig) -> i64 {
    rusqlite::Connection::open(rig.dir.path().join("state/journal.sqlite"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM luggage", [], |r| r.get(0))
        .unwrap()
}

async fn status(rig: &Rig) -> serde_json::Value {
    serde_json::to_value(rig.coordinator.fleet_status().await).unwrap()
}

async fn state_volume_checks(rig: &Rig) -> Vec<serde_json::Value> {
    let mut config = DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    let report = serde_json::to_value(examine(&config).await).unwrap();
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["id"] == "state-volume")
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_floor_above_the_free_space_sweeps_idle_luggage_though_the_ceiling_is_far_off_1024() {
    let rig = floor_above_the_free_space().await;
    for n in 0..4 {
        stage(&rig, &format!("idle{n}"));
    }
    assert_eq!(luggage_left(&rig), 4);
    rig.clock.advance(2 * HOUR_MS);
    rig.tick().await;
    assert_eq!(luggage_left(&rig), 0);
}

#[tokio::test]
async fn a_floor_far_below_the_free_space_sweeps_nothing_1024() {
    let rig = floor_far_below_the_free_space().await;
    for n in 0..4 {
        stage(&rig, &format!("idle{n}"));
    }
    rig.clock.advance(2 * HOUR_MS);
    rig.tick().await;
    assert_eq!(luggage_left(&rig), 4);
}

#[tokio::test]
async fn luggage_a_queued_passenger_names_survives_the_floor_1024() {
    let rig = floor_above_the_free_space().await;
    let luggage = stage(&rig, "wanted");
    let mut hog = request("hog", &[]);
    hog.resources.memory_bytes = 12 * rig::GIB;
    hog.execution_timeout_seconds = 80_000;
    rig.start(hog).await;
    let mut waiting = request("waiting", &[]);
    waiting.resources.memory_bytes = 12 * rig::GIB;
    waiting.luggage = Some(luggage.clone());
    rig.coordinator.submit(&rig::operator(), &waiting).unwrap();
    rig.tick().await;
    rig.clock.advance(3 * HOUR_MS);
    rig.tick().await;
    assert!(rig.coordinator.has_luggage(&luggage).unwrap());
}

#[tokio::test]
async fn the_status_carries_free_total_floor_and_the_ceiling_in_force_1024() {
    let rig = floor_above_the_free_space().await;
    stage(&rig, "some");
    rig.tick().await;
    let volume = &status(&rig).await["state_volume"];
    assert!(
        volume.is_object(),
        "no state_volume in the status: {volume}"
    );
    assert_eq!(volume["below_floor"], true);
    assert!(volume["free_bytes"].as_u64().unwrap() > 0);
    assert!(volume["total_bytes"].as_u64().unwrap() >= volume["free_bytes"].as_u64().unwrap());
    assert!(volume["floor_bytes"].as_u64().unwrap() > volume["free_bytes"].as_u64().unwrap());
    assert!(volume["ceiling_bytes"].as_u64().unwrap() < GIB);
}

#[tokio::test]
async fn the_status_says_the_volume_is_fine_when_the_floor_is_far_off_1024() {
    let rig = floor_far_below_the_free_space().await;
    rig.tick().await;
    let volume = &status(&rig).await["state_volume"];
    assert!(
        volume.is_object(),
        "no state_volume in the status: {volume}"
    );
    assert_eq!(volume["below_floor"], false);
    assert_eq!(volume["ceiling_bytes"].as_u64().unwrap(), GIB);
}

#[tokio::test]
async fn the_log_warns_once_an_hour_with_both_numbers_1024() {
    capture_log();
    let rig = floor_above_the_free_space().await;
    for _ in 0..4 {
        rig.clock.advance(60_000);
        rig.tick().await;
    }
    let lines = logged("state volume");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("free"), "{lines:?}");
    assert!(lines[0].contains("floor"), "{lines:?}");
    rig.clock.advance(HOUR_MS);
    rig.tick().await;
    assert_eq!(logged("state volume").len(), 2);
}

#[tokio::test]
async fn doctor_fails_a_state_volume_under_its_floor_and_passes_one_above_it_1024() {
    let low = floor_above_the_free_space().await;
    low.tick().await;
    let rows = state_volume_checks(&low).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["verdict"], "fail");
    for word in ["free", "floor"] {
        assert!(
            rows[0]["detail"].as_str().unwrap().contains(word),
            "{rows:?}"
        );
    }
    let roomy = floor_far_below_the_free_space().await;
    roomy.tick().await;
    let rows = state_volume_checks(&roomy).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["verdict"], "ok");
}

#[tokio::test]
async fn a_low_state_volume_does_not_lower_the_sweep_ceiling_when_the_blobs_are_on_a_roomy_volume_1024(
) {
    let Ok(roomy) = tempfile::Builder::new()
        .prefix("bf1024")
        .tempdir_in("/dev/shm")
    else {
        eprintln!("no second volume at /dev/shm here, so nothing is proven");
        return;
    };
    let (roomy_free, roomy_total) = disk_figures(roomy.path()).unwrap();
    let (state_free, state_total) = disk_figures(&std::env::temp_dir()).unwrap();
    let percent = (u128::from(roomy_free) * 100 / u128::from(roomy_total)) as u8 - 1;
    if u128::from(state_free) * 100 >= u128::from(state_total) * u128::from(percent) {
        eprintln!("the scratch volume is roomier than /dev/shm here, so nothing is proven");
        return;
    }
    let blobs = roomy.path().join("blobs");
    std::fs::create_dir_all(&blobs).unwrap();
    let rig = rig_with(|config, _| {
        config.cleanup.state_dir_ceiling = "1GiB".into();
        config.limits.disk_floor_percent = percent;
        config.limits.disk_floor_bytes = Some("1B".into());
        config.server.blob_dir = Some(blobs.clone());
    })
    .await;
    for n in 0..4 {
        stage(&rig, &format!("idle{n}"));
    }
    for _ in 0..3 {
        rig.clock.advance(2 * HOUR_MS);
        rig.tick().await;
    }
    assert_eq!(luggage_left(&rig), 4);
    let volume = &status(&rig).await["state_volume"];
    assert_eq!(volume["below_floor"], true, "{volume}");
}

async fn doctor_row_with(
    ceiling: impl FnOnce(u64) -> u64,
    floor: impl FnOnce(u64) -> u64,
) -> serde_json::Value {
    let rig = rig_with(|config, dir| {
        let (free, _) = disk_figures(dir).expect("the scratch volume reports its space");
        config.cleanup.state_dir_ceiling = format!("{}B", ceiling(free));
        config.limits.disk_floor_percent = 0;
        config.limits.disk_floor_bytes = Some(format!("{}B", floor(free)));
    })
    .await;
    rig.tick().await;
    let mut rows = state_volume_checks(&rig).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows.remove(0)
}

#[tokio::test]
async fn doctor_warns_when_the_ceiling_is_bigger_than_the_free_space_1024() {
    let row = doctor_row_with(|free| free * 2 + GIB, |_| 1).await;
    assert_eq!(row["verdict"], "warn", "{row}");
    let detail = row["detail"].as_str().unwrap();
    assert!(
        detail.contains("cleanup.state_dir_ceiling is bigger than the free space"),
        "{detail}"
    );
}

#[tokio::test]
async fn doctor_warns_at_one_and_a_half_times_the_floor_1024() {
    let row = doctor_row_with(|_| 1 << 20, |free| free / 5 * 4).await;
    assert_eq!(row["verdict"], "warn", "{row}");
    let detail = row["detail"].as_str().unwrap();
    assert!(detail.contains("1.5 times the floor"), "{detail}");
}

#[tokio::test]
async fn doctor_is_quiet_with_a_small_ceiling_and_room_over_one_and_a_half_floors_1024() {
    let row = doctor_row_with(|_| 1 << 20, |free| free / 3).await;
    assert_eq!(row["verdict"], "ok", "{row}");
    let detail = row["detail"].as_str().unwrap();
    assert!(!detail.contains("1.5 times the floor"), "{detail}");
    assert!(!detail.contains("bigger than the free space"), "{detail}");
}

#[tokio::test]
async fn doctor_fails_under_the_floor_and_does_not_also_warn_at_one_and_a_half_1024() {
    let row = doctor_row_with(|_| 1 << 20, |free| free + 4 * GIB).await;
    assert_eq!(row["verdict"], "fail", "{row}");
    assert!(
        !row["detail"]
            .as_str()
            .unwrap()
            .contains("1.5 times the floor"),
        "{row}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_volume_that_reports_no_blocks_is_not_measured_1024() {
    if let Some((_, total)) = disk_figures(std::path::Path::new("/proc")) {
        assert!(total > 0);
    }
}
