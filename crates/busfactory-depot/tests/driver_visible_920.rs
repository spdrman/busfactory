use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_conformance::chaos::Chaos;
use busfactory_depot_conformance::IDS;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Driver, TaskState, CONTRACT};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Availability, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};
use serde_json::Value;

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn fleet(slow: bool) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    if slow {
        config.limits.pass_budget_ms = 1;
    }
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let driver: Arc<dyn Driver> = if slow {
        let chaos = Chaos::new(backend.clone());
        chaos.slow(Some(Duration::from_millis(5)));
        Arc::new(chaos)
    } else {
        backend.clone()
    };
    let coordinator = Coordinator::open(config, None, driver, clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 4_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn rows(&self, kind: &str, subject: &str) -> Vec<Value> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == kind && e.subject == subject)
            .map(|e| e.detail)
            .collect()
    }
}

#[tokio::test]
async fn buses_json_names_the_driver_920() {
    let fleet = fleet(false);
    fleet.tick().await;
    let reply = serde_json::to_value(fleet.coordinator.buses().await).unwrap();
    assert_eq!(reply["buses"][0]["driver"], "fake", "{reply}");
}

#[tokio::test]
async fn status_json_names_the_driver_of_each_bus_920() {
    let fleet = fleet(false);
    fleet.tick().await;
    let status = serde_json::to_value(fleet.coordinator.fleet_status().await).unwrap();
    assert_eq!(status["buses"][0]["driver"], "fake", "{status}");
}

#[tokio::test]
async fn the_buses_text_names_the_driver_and_an_answer_without_one_reads_as_swarm_920() {
    let fleet = fleet(false);
    fleet.tick().await;
    let reply = fleet.coordinator.buses().await;
    let text = bus_lines(&reply).join("\n");
    assert!(text.contains("driver fake"), "{text}");
    let mut old = serde_json::to_value(&reply).unwrap();
    old["buses"][0].as_object_mut().unwrap().remove("driver");
    let old: BusesResponse = serde_json::from_value(old).unwrap();
    let text = bus_lines(&old).join("\n");
    assert!(text.contains("driver swarm"), "{text}");
}

#[tokio::test]
async fn the_launch_audit_row_names_the_driver_920() {
    let fleet = fleet(false);
    let passenger = fleet.submit("a");
    fleet.tick().await;
    let rows = fleet.rows("job_launch", &passenger.to_string());
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["driver"], "fake");
    assert_eq!(rows[0]["bus"], "w1");
}

#[tokio::test]
async fn the_stop_audit_row_names_the_driver_and_the_answer_920() {
    let fleet = fleet(false);
    let passenger = fleet.submit("a");
    fleet.tick().await;
    fleet.coordinator.cancel(&alice(), passenger).unwrap();
    fleet.tick().await;
    let rows = fleet.rows("job_stop", &service_name("local", passenger, 1));
    assert!(!rows.is_empty(), "no stop row");
    assert_eq!(rows[0]["driver"], "fake");
    assert_eq!(rows[0]["answer"], "ok");
}

#[tokio::test]
async fn the_forced_settle_audit_row_names_the_driver_920() {
    let fleet = fleet(false);
    let passenger = fleet.submit("a");
    fleet.tick().await;
    let name = service_name("local", passenger, 1);
    fleet.backend.stick_removal(&name);
    fleet.backend.set_task(&name, TaskState::Orphaned, None);
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.tick().await;
    fleet
        .coordinator
        .cancel_force(&alice(), passenger)
        .await
        .unwrap();
    let rows = fleet.rows("cancel_force", &passenger.to_string());
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["driver"], "fake");
}

#[tokio::test]
async fn the_slow_pass_keeps_the_call_count_and_the_slowest_call_of_its_driver_920() {
    let fleet = fleet(true);
    fleet.submit("a");
    fleet.tick().await;
    fleet.clock.advance(301_000);
    fleet.tick().await;
    let queue = serde_json::to_value(fleet.coordinator.queue().await.unwrap()).unwrap();
    let slow = &queue["slow_pass"];
    assert_eq!(slow["driver"], "fake", "{queue}");
    assert!(slow["backend_calls"].as_u64().unwrap() > 0, "{queue}");
}

#[tokio::test]
async fn a_quarantined_launch_says_how_to_get_out_920() {
    let fleet = fleet(false);
    fleet.backend.lose_next_launch_request();
    let passenger = fleet.submit("a");
    for _ in 0..3 {
        fleet.tick().await;
    }
    let status = fleet.coordinator.status(&alice(), passenger).unwrap();
    assert_eq!(status.state, PassengerState::OutcomeUnknown);
    let reason = status.reason.unwrap_or_default();
    assert!(reason.contains("cancel --force"), "{reason}");
    assert!(reason.contains("retry --acknowledge-unknown"), "{reason}");
    assert!(reason.contains("adopted"), "{reason}");
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn doc(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn ids_of(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split(',').next())
        .filter(|id| {
            id.len() == 3 && id.starts_with('W') && id[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_parity_id_has_one_owner_and_a_suite_case_or_capability_when_the_driver_is_involved_920() {
    let ry17 = ids_of(&doc("docs/rigyard/ry-17/parity.csv"));
    assert_eq!(ry17.len(), 28);
    let ours = doc("docs/depot/driver-parity.csv");
    let rows: Vec<Vec<&str>> = ours
        .lines()
        .skip(1)
        .filter(|l| !l.is_empty())
        .map(|l| l.split(',').collect())
        .collect();
    assert_eq!(ours.lines().next(), Some("id,owner,covered_by"));
    let listed: Vec<String> = rows.iter().map(|r| r[0].to_owned()).collect();
    assert_eq!(
        listed, ry17,
        "the ids, once each, in the order of the RY-17 file"
    );
    let debug = format!(
        "{:?}",
        FakeDriver::new(Arc::new(FakeClock::at(0))).capabilities()
    );
    let capabilities: BTreeSet<&str> = debug
        .trim_end_matches(" }")
        .split(" { ")
        .nth(1)
        .unwrap()
        .split(", ")
        .filter_map(|field| field.split(": ").next())
        .collect();
    for row in rows {
        assert_eq!(row.len(), 3, "{row:?}");
        assert!(
            ["scheduler", "driver", "both", "neither"].contains(&row[1]),
            "{row:?}"
        );
        let covers: Vec<&str> = row[2].split(' ').filter(|c| !c.is_empty()).collect();
        if matches!(row[1], "driver" | "both") {
            assert!(!covers.is_empty(), "{row:?} names nothing in the suite");
        } else {
            assert!(covers.is_empty(), "{row:?} is not the driver's");
        }
        for cover in covers {
            assert!(
                IDS.contains(&cover) || capabilities.contains(cover),
                "{row:?}: {cover} is neither a suite case nor a capability"
            );
        }
    }
}

#[test]
fn the_contract_page_and_the_way_back_exist_920() {
    let contract = doc("docs/depot/DRIVER-CONTRACT.md");
    for needle in [
        "C15",
        "named caches",
        "quarantine:launch",
        "cancel --force",
        "retry --acknowledge-unknown",
        "sidecars",
        "Unavailable",
        "Ambiguous",
        "How to add a driver",
    ] {
        assert!(
            contract.contains(needle),
            "DRIVER-CONTRACT.md lacks {needle}"
        );
    }
    let operations = doc("docs/depot/OPERATIONS.md");
    assert!(operations.contains("## Going back to the previous build"));
}

#[test]
fn doctor_prints_the_capabilities_the_contract_version_and_the_health_of_a_driver_920() {
    let caps = FakeDriver::new(Arc::new(FakeClock::at(0))).capabilities();
    let healthy = busfactory_depot::doctor::driver_detail(&caps, &Ok("manager answers".into()));
    assert!(
        healthy.contains(&format!("contract {CONTRACT}")),
        "{healthy}"
    );
    assert!(healthy.contains("manager answers"), "{healthy}");
    let part = |prefix: &str| {
        healthy
            .split("; ")
            .find(|p| p.starts_with(prefix))
            .unwrap_or_default()
            .to_string()
    };
    assert!(part("can ").contains("gpus"), "{healthy}");
    assert!(part("cannot ").contains("sidecars"), "{healthy}");
    let down = busfactory_depot::doctor::driver_detail(&caps, &Err("no route".into()));
    assert!(down.contains("no route"), "{down}");
}
