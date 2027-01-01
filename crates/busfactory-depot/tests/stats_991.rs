#[path = "common/fleet_rig.rs"]
mod fleet_rig;
#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::fleet_report::build;
use busfactory_depot_core::api::{BusesResponse, FleetStatus, QueueResponse, Spread};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::resources::format_bytes;
use busfactory_depot_core::{
    Arch, BusInfo, PassengerRequest, PassengerState, PassengerStatus, Platform,
};
use fleet_rig::{fleet, size};
use rig::{operator, request, rig};
use serde_json::json;

const MINUTE: u64 = 60_000;
const NOW: u64 = 10_000_000;
const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

#[tokio::test]
async fn the_fleet_status_spread_keeps_its_nearest_rank_values_991() {
    let fleet = fleet(&[("w1", size(1, 8))]);
    let ids: Vec<_> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|key| fleet.submit(key, 1))
        .collect();
    fleet.tick().await;
    for (id, seconds) in ids.iter().zip([10u64, 20, 30, 40]) {
        fleet.clock.advance(seconds * 1000);
        fleet.finish(*id).await;
    }
    let status = fleet.coordinator.fleet_status().await;
    let wait = &status.queue_wait_spread_hour;
    assert_eq!((wait.count, wait.p50, wait.p95), (5, Some(30_000), None));
    let run = &status.run_time_ms_hour;
    assert_eq!((run.count, run.p50, run.p95), (4, 20_000, 40_000));
}

fn bus(host: &str) -> BusInfo {
    serde_json::from_value(json!({
        "id": format!("id-{host}"),
        "hostname": host,
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 4_000_000_000u64, "memory_bytes": 16 * GIB},
        "reserved": null,
        "observed_at_ms": NOW,
        "load": null,
    }))
    .unwrap()
}

async fn finished_with_anon_peak(host: &str, peak: u64) -> PassengerStatus {
    let client = FakeClient::default();
    let request: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": format!("k{peak}"),
    }))
    .unwrap();
    let id = client.submit(&request).await.unwrap().ticket_id;
    let mut status = client.status(id).await.unwrap();
    status.request.platform = Platform { arch: Arch::Amd64 };
    status.state = PassengerState::Succeeded;
    status.trip.state = PassengerState::Succeeded;
    status.trip.bus_id = Some(format!("id-{host}"));
    status.trip.created_at_ms = NOW - 9 * MINUTE;
    status.trip.started_at_ms = Some(NOW - 8 * MINUTE);
    status.trip.finished_at_ms = Some(NOW - 4 * MINUTE);
    status.trip.peak_anon_bytes = Some(peak);
    status
}

#[tokio::test]
async fn the_report_spread_keeps_its_nearest_rank_values_991() {
    let mut passengers = Vec::new();
    for sixteenth in [7u64, 1, 5, 3, 2, 6, 4] {
        passengers.push(finished_with_anon_peak("mars", GIB * sixteenth / 16).await);
    }
    let buses = BusesResponse {
        buses: vec![bus("mars")],
        observed_at_ms: NOW,
        backend_healthy: true,
        ..BusesResponse::default()
    };
    let report = build(
        NOW,
        &buses,
        &QueueResponse::default(),
        &FleetStatus::default(),
        None,
        &passengers,
    );
    assert_eq!(
        report.buses[0].anon_peak_percent_of_reserved_hour,
        Spread {
            count: 7,
            p50: 25,
            p95: 43
        }
    );
}

#[tokio::test]
async fn the_peak_hint_keeps_its_nearest_rank_value_991() {
    let rig = rig().await;
    for n in 1..=20u64 {
        let mut wanted = request(&n.to_string(), &[]);
        wanted.profile = Some("p".into());
        let a = rig.start(wanted).await;
        let mut report = a.exited(&rig, 0);
        report.peak_memory_bytes = Some(n * 100 * MIB);
        rig.report(&a, &report).await;
        rig.finish(&a, 0).await;
    }
    let mut next = request("21", &[]);
    next.profile = Some("p".into());
    let hint = rig
        .coordinator
        .submit(&operator(), &next)
        .unwrap()
        .hint
        .unwrap();
    assert!(
        hint.contains(&format!(
            "peaked at {} over the last 20 runs",
            format_bytes(1900 * MIB)
        )),
        "{hint}"
    );
}
