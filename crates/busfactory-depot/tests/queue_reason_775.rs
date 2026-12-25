use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

struct Rig {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in ["colima", "big"] {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 * GIB,
            },
        );
    }
    let state = dir.path().join("state");
    let text = format!(
        "[server]\nstate_dir = {state:?}\n\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n\n[buses.colima]\ndisk_slots = 1\n\n[buses.big]\nlabels = [\"big-disk\"]\n",
        "a".repeat(64)
    );
    let coordinator = Coordinator::open(
        DepotConfig::parse(&text).unwrap(),
        None,
        backend.clone(),
        clock,
    )
    .unwrap();
    Rig {
        _dir: dir,
        backend,
        coordinator,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

impl Rig {
    fn submit(&self, key: &str, cpus: u64, requires: &[&str]) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
            "requires": requires,
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn reason(&self, passenger: TicketId) -> String {
        let status = self.coordinator.status(&alice(), passenger).unwrap();
        assert_eq!(status.state, PassengerState::Queued);
        status.reason.unwrap_or_default()
    }
}

async fn queued_for_the_labelled_bus() -> (Rig, TicketId) {
    let rig = rig();
    rig.submit("fills-big", 4, &["big-disk"]);
    rig.tick().await;
    rig.submit("fills-colima", 1, &[]);
    rig.tick().await;
    assert_eq!(rig.backend.creates(), 2);
    let waiting = rig.submit("waits-for-big", 3, &["big-disk"]);
    rig.tick().await;
    (rig, waiting)
}

#[tokio::test]
async fn a_bus_that_lacks_the_label_gets_only_that_remark_and_no_waits_775() {
    let (rig, waiting) = queued_for_the_labelled_bus().await;
    let reason = rig.reason(waiting);
    assert!(reason.contains("colima lacks big-disk"), "{reason}");
    assert!(!reason.contains("waits for disk on colima"), "{reason}");
}

#[tokio::test]
async fn the_reason_names_what_is_short_on_the_bus_that_could_take_the_passenger_775() {
    let (rig, waiting) = queued_for_the_labelled_bus().await;
    let reason = rig.reason(waiting);
    assert!(reason.contains("big: cpu (wants 3, free 0)"), "{reason}");
}

#[tokio::test]
async fn the_placement_of_a_bus_that_lacks_the_label_has_no_score_775() {
    let (rig, waiting) = queued_for_the_labelled_bus().await;
    let status = rig.coordinator.status(&alice(), waiting).unwrap();
    let placement = serde_json::to_value(status.placement.unwrap()).unwrap();
    let colima = placement["buses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bus| bus["bus"] == "colima")
        .unwrap();
    assert_eq!(
        colima["remarks"],
        serde_json::json!(["colima lacks big-disk"])
    );
    assert!(colima.get("score").is_none(), "{colima}");
}

#[tokio::test]
async fn describe_does_not_say_a_bus_without_the_label_has_room_775() {
    let (rig, waiting) = queued_for_the_labelled_bus().await;
    let status = rig.coordinator.status(&alice(), waiting).unwrap();
    let lines = busfactory_depot::commands::describe_lines(&status).join("\n");
    let colima = lines
        .lines()
        .find(|l| l.starts_with("bus     colima"))
        .unwrap();
    assert!(!colima.contains("has room now"), "{lines}");
    assert!(colima.contains("colima lacks big-disk"), "{lines}");
}
