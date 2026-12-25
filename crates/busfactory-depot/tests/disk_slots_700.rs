#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::{PassengerState, ResourceRequest, TicketId};
use rig::{operator, request, rig, rig_with, Rig, GIB};

const BUSY: BusLoad = BusLoad {
    cpu_pct: 3,
    io_pct: 52,
    memory_pct: 1,
    load1_x100: 4900,
    cpu_busy_pct: None,
};
const CALM: BusLoad = BusLoad {
    cpu_pct: 3,
    io_pct: 2,
    memory_pct: 1,
    load1_x100: 100,
    cpu_busy_pct: None,
};
const PROFILES: &str = r#"
[profiles.build]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
disk_use = "heavy"

[profiles.docs]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
disk_use = "light"
"#;

async fn rig_from(toml: &str) -> Rig {
    let text = format!("{toml}\n{PROFILES}");
    rig_with(|config, _| {
        let mut parsed = DepotConfig::parse(&text).unwrap();
        parsed.server = config.server.clone();
        parsed.images = config.images.clone();
        *config = parsed;
    })
    .await
}

fn submit(rig: &Rig, key: &str, profile: Option<&str>) -> TicketId {
    let mut wanted = request(key, &[]);
    wanted.profile = profile.map(str::to_owned);
    rig.coordinator
        .submit(&operator(), &wanted)
        .unwrap()
        .ticket_id
}

#[tokio::test]
async fn issue_700_io_pressure_reads_as_waiting_for_disk_on_the_bus() {
    let rig = rig().await;
    rig.coordinator.report_load("w1", BUSY);
    let passenger = submit(&rig, "busy-700", None);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    let reason = rig.status(passenger).reason.unwrap_or_default();
    assert!(reason.contains("waits for disk on w1"), "{reason}");
    let held = rig.coordinator.buses().await.buses[0]
        .held_back
        .clone()
        .unwrap_or_default();
    assert!(held.contains("waits for disk"), "{held}");
}

#[tokio::test]
async fn issue_700_a_heavy_passenger_waits_for_a_reading_newer_than_the_last_placement() {
    let rig = rig().await;
    rig.coordinator.report_load("w1", CALM);
    let first = submit(&rig, "first-700", None);
    let second = submit(&rig, "second-700", None);
    rig.tick().await;
    rig.tick().await;
    let running = [first, second]
        .into_iter()
        .filter(|passenger| rig.state(*passenger) == PassengerState::Running)
        .count();
    assert_eq!(
        running, 1,
        "two heavy passengers went out on one load reading taken before either of them ran"
    );
    let waiting = if rig.state(first) == PassengerState::Queued {
        first
    } else {
        second
    };
    let reason = rig.status(waiting).reason.unwrap_or_default();
    assert!(reason.contains("waits for disk on w1"), "{reason}");
    rig.clock.advance(30_000);
    rig.coordinator.report_load("w1", CALM);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(waiting), PassengerState::Running);
}

#[tokio::test]
async fn issue_700_a_bus_at_its_disk_slots_queues_the_next_heavy_passenger_until_one_ends() {
    let rig = rig_from("[buses.w1]\ndisk_slots = 1\n").await;
    let first = submit(&rig, "slot-a-700", Some("build"));
    rig.tick().await;
    rig.tick().await;
    let second = submit(&rig, "slot-b-700", Some("build"));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), PassengerState::Running);
    assert_eq!(rig.state(second), PassengerState::Queued);
    let reason = rig.status(second).reason.unwrap_or_default();
    assert!(reason.contains("waits for disk on w1"), "{reason}");
    let held = rig.coordinator.buses().await.buses[0]
        .held_back
        .clone()
        .unwrap_or_default();
    assert!(held.contains("waits for disk"), "{held}");
    let a = rig.trip(first);
    rig.report(&a, &a.exited(&rig, 0)).await;
    rig.finish(&a, 0).await;
    rig.tick().await;
    assert_eq!(rig.state(second), PassengerState::Running);
}

#[tokio::test]
async fn issue_700_a_light_passenger_is_not_held_by_the_disk_slots() {
    let rig = rig_from("[buses.w1]\ndisk_slots = 1\n").await;
    let heavy = submit(&rig, "heavy-700", Some("build"));
    rig.tick().await;
    rig.tick().await;
    let light = submit(&rig, "light-700", Some("docs"));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(heavy), PassengerState::Running);
    assert_eq!(rig.state(light), PassengerState::Running);
}

#[tokio::test]
async fn issue_700_buses_sharing_a_disk_group_share_its_slots() {
    let rig = rig_from(
        "[buses.w1]\ndisk_group = \"nas\"\n\n[buses.w2]\ndisk_group = \"nas\"\n\n[disk_groups.nas]\ndisk_slots = 1\n",
    )
    .await;
    rig.backend.add_bus(
        "w2",
        ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 * GIB,
        },
    );
    let first = submit(&rig, "group-a-700", Some("build"));
    let second = submit(&rig, "group-b-700", Some("build"));
    rig.tick().await;
    rig.tick().await;
    let running = [first, second]
        .into_iter()
        .filter(|passenger| rig.state(*passenger) == PassengerState::Running)
        .count();
    assert_eq!(
        running, 1,
        "two heavy passengers went out together onto one shared disk group with one slot"
    );
    let waiting = if rig.state(first) == PassengerState::Queued {
        first
    } else {
        second
    };
    let reason = rig.status(waiting).reason.unwrap_or_default();
    assert!(
        reason.contains("waits for disk on") && reason.contains("nas"),
        "{reason}"
    );
}
