use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, TaskState};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Availability, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    coordinator: Arc<Coordinator>,
}

fn fleet() -> Fleet {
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
    let mut config = DepotConfig::parse(
        "[buses.w1]\ndisk_slots = 1\n[profiles.build]\ncpu = \"4\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 600\ndisk_use = \"heavy\"\n",
    )
    .unwrap();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Fleet {
        _dir: dir,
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
            "profile": "build",
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn name(&self, passenger: TicketId) -> String {
        service_name("local", passenger, 1)
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn reserved(&self) -> ResourceRequest {
        let reply = self.coordinator.buses().await;
        reply.buses[0].reserved.unwrap_or_default()
    }

    fn reason(&self, passenger: TicketId) -> String {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    }
}

#[tokio::test]
async fn a_forced_cancel_settles_an_unknown_trip_and_frees_its_seat_872() {
    let fleet = fleet();
    let first = fleet.submit("a");
    let second = fleet.submit("b");
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert!(fleet.reason(second).contains("waits for disk on w1"));
    let name = fleet.name(first);
    fleet.backend.stick_removal(&name);
    fleet.backend.set_task(&name, TaskState::Orphaned, None);
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::OutcomeUnknown);
    assert!(fleet.reserved().await.nano_cpus > 0);

    let reply = fleet
        .coordinator
        .cancel_force(&alice(), first)
        .await
        .unwrap();
    assert_eq!(reply.state, PassengerState::Cancelled);
    let freed = fleet.reserved().await;
    assert_eq!((freed.nano_cpus, freed.memory_bytes), (0, 0));

    fleet.backend.set_availability("w1", Availability::Ready);
    fleet.backend.unstick_removal(&name);
    fleet.tick().await;
    fleet.tick().await;
    assert_eq!(fleet.state(second), PassengerState::Running);
    assert!(!fleet.backend.has_service(&name));
}

#[tokio::test]
async fn the_forced_settle_leaves_an_audit_row_with_who_and_why_872() {
    let fleet = fleet();
    let first = fleet.submit("a");
    fleet.tick().await;
    let name = fleet.name(first);
    fleet.backend.stick_removal(&name);
    fleet.backend.set_task(&name, TaskState::Orphaned, None);
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::OutcomeUnknown);
    fleet
        .coordinator
        .cancel_force(&alice(), first)
        .await
        .unwrap();
    let rows = fleet.coordinator.audit_since(0).unwrap();
    let row = rows
        .iter()
        .find(|e| e.kind == "cancel_force" && e.subject == first.to_string())
        .unwrap();
    assert_eq!(row.actor, "alice");
    assert_eq!(row.detail["state"], "outcome_unknown");
    assert_eq!(row.detail["settled"], true);
    assert!(row.detail["why"].as_str().is_some_and(|w| !w.is_empty()));
}

#[tokio::test]
async fn a_bus_that_comes_back_with_the_job_still_running_keeps_its_seat_counted_872() {
    let fleet = fleet();
    let first = fleet.submit("a");
    let second = fleet.submit("b");
    fleet.tick().await;
    let name = fleet.name(first);
    fleet.backend.stick_removal(&name);
    fleet.backend.set_task(&name, TaskState::Orphaned, None);
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.tick().await;
    fleet
        .coordinator
        .cancel_force(&alice(), first)
        .await
        .unwrap();
    fleet.backend.set_task(&name, TaskState::Running, None);
    fleet.backend.set_availability("w1", Availability::Ready);
    fleet.tick().await;
    assert_eq!(fleet.reserved().await.nano_cpus, 4_000_000_000);
    assert_eq!(fleet.state(second), PassengerState::Queued);
    assert_eq!(fleet.backend.creates(), 1);
}

#[tokio::test]
async fn a_retry_after_a_forced_settle_does_not_bring_the_orphan_back_into_the_books_872() {
    let fleet = fleet();
    let first = fleet.submit("a");
    fleet.tick().await;
    let name = fleet.name(first);
    fleet.backend.stick_removal(&name);
    fleet.backend.set_task(&name, TaskState::Orphaned, None);
    fleet.backend.set_availability("w1", Availability::Down);
    fleet.tick().await;
    fleet
        .coordinator
        .cancel_force(&alice(), first)
        .await
        .unwrap();
    fleet.coordinator.retry(&alice(), first, false).unwrap();
    fleet.tick().await;
    assert_eq!(fleet.reserved().await.nano_cpus, 0);
}
