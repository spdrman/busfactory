use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::{service_name, ServiceSpec};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{Bus, DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{
    BusInfo, GpuProbe, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    clock: Arc<FakeClock>,
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(buses: &[(&str, u32, u32)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    for (id, declared, advertised) in buses {
        backend.add_bus(id, size(8, 16));
        backend.set_gpus(id, *advertised);
        config.buses.insert(
            (*id).into(),
            Bus {
                gpus: *declared,
                ..Bus::default()
            },
        );
    }
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        clock,
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, gpus: u32) -> PassengerRequest {
    let mut wanted = serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    if gpus > 0 {
        wanted["gpus"] = gpus.into();
    }
    serde_json::from_value(wanted).unwrap()
}

impl Fleet {
    fn submit(&self, key: &str, gpus: u32) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, gpus))
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    fn reason(&self, passenger: TicketId) -> String {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn handed_over(&self, passenger: TicketId) -> Option<ServiceSpec> {
        self.backend.spec(&service_name("local", passenger, 1))
    }

    async fn bus(&self, id: &str) -> BusInfo {
        let reply = self.coordinator.buses().await;
        reply.buses.into_iter().find(|w| w.id == id).unwrap()
    }
}

#[tokio::test]
async fn a_gpu_passenger_goes_to_the_bus_that_has_a_card_and_asks_swarm_for_it() {
    let fleet = fleet(&[("plain", 0, 0), ("mars", 1, 1)]);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    let spec = fleet.handed_over(passenger).unwrap();
    assert_eq!(spec.gpus, 1);
    assert!(spec.constraints.iter().any(|c| c == "node.id==mars"));
}

#[tokio::test]
async fn a_passenger_without_gpus_reserves_none_and_asks_for_none() {
    let fleet = fleet(&[("mars", 1, 1)]);
    let passenger = fleet.submit("a", 0);
    fleet.tick().await;
    assert_eq!(fleet.handed_over(passenger).unwrap().gpus, 0);
    assert_eq!(fleet.bus("mars").await.gpus.reserved, 0);
}

#[tokio::test]
async fn cards_run_out_like_cpu_and_memory() {
    let fleet = fleet(&[("mars", 2, 2)]);
    let first = fleet.submit("first", 1);
    let second = fleet.submit("second", 1);
    let third = fleet.submit("third", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(first), PassengerState::Running);
    assert_eq!(fleet.state(second), PassengerState::Running);
    assert_eq!(fleet.state(third), PassengerState::Queued);
    assert!(fleet.handed_over(third).is_none());
    let reason = fleet.reason(third);
    assert!(reason.contains("mars has 0 of 2 GPUs free"), "{reason}");

    fleet.backend.finish(&service_name("local", first, 1), 0);
    fleet.tick().await;
    assert_eq!(fleet.state(third), PassengerState::Running);
}

#[tokio::test]
async fn the_bus_observation_counts_cards_in_use() {
    let fleet = fleet(&[("mars", 2, 2)]);
    fleet.submit("a", 1);
    fleet.tick().await;
    let bus = fleet.bus("mars").await;
    assert_eq!((bus.gpus.total, bus.gpus.reserved), (2, 1));
    assert_eq!(bus.gpus.problem, None);
}

#[tokio::test]
async fn a_passenger_that_wants_more_cards_than_any_bus_has_is_unschedulable() {
    let fleet = fleet(&[("plain", 0, 0), ("mars", 1, 1)]);
    let passenger = fleet.submit("a", 2);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
    let reason = fleet.reason(passenger);
    assert!(reason.contains("2 GPUs"), "{reason}");
    assert!(fleet.handed_over(passenger).is_none());
}

#[tokio::test]
async fn a_fleet_with_no_cards_cannot_run_a_gpu_passenger() {
    let fleet = fleet(&[("plain", 0, 0)]);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Unschedulable);
}

#[tokio::test]
async fn a_bus_whose_cards_vanished_is_not_eligible_for_gpu_passengers() {
    let fleet = fleet(&[("mars", 1, 0)]);
    let bus = fleet.bus("mars").await;
    assert_eq!(bus.gpus.total, 0);
    let problem = bus.gpus.problem.unwrap();
    assert!(problem.contains("declared 1"), "{problem}");
    assert!(problem.contains("advertises 0"), "{problem}");

    let gpu_passenger = fleet.submit("gpu", 1);
    let cpu_passenger = fleet.submit("cpu", 0);
    fleet.tick().await;
    assert_eq!(fleet.state(gpu_passenger), PassengerState::Unschedulable);
    assert!(fleet.reason(gpu_passenger).contains("declared 1"));
    assert_eq!(fleet.state(cpu_passenger), PassengerState::Running);
}

#[tokio::test]
async fn a_card_swarm_advertises_is_used_even_when_the_config_does_not_declare_it() {
    let fleet = fleet(&[("mars", 0, 1)]);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn status_says_which_gpu_the_passenger_got() {
    let fleet = fleet(&[("mars", 1, 1)]);
    let passenger = fleet.submit("a", 1);
    fleet.tick().await;
    fleet
        .backend
        .assign_gpus(&service_name("local", passenger, 1), &["GPU-4f2a"]);
    fleet.tick().await;
    assert!(
        fleet.reason(passenger).contains("GPU-4f2a"),
        "{}",
        fleet.reason(passenger)
    );
}

fn failing(why: &str) -> GpuProbe {
    GpuProbe {
        cards: Vec::new(),
        error: Some(why.into()),
    }
}

fn healthy(cards: &[&str]) -> GpuProbe {
    GpuProbe {
        cards: cards.iter().map(|c| (*c).into()).collect(),
        error: None,
    }
}

#[tokio::test]
async fn a_failed_probe_stops_gpu_passengers_going_to_the_bus_and_says_why() {
    let fleet = fleet(&[("mars", 1, 1)]);
    let why = "the card query failed: Driver/library version mismatch";
    fleet.coordinator.report_gpu("mars", failing(why));
    let gpu_passenger = fleet.submit("gpu", 1);
    let cpu_passenger = fleet.submit("cpu", 0);
    fleet.tick().await;
    assert_eq!(fleet.state(gpu_passenger), PassengerState::Queued);
    assert!(fleet.handed_over(gpu_passenger).is_none());
    let reason = fleet.reason(gpu_passenger);
    assert!(
        reason.contains(&format!("mars gpu probe failed: {why}")),
        "{reason}"
    );
    assert_eq!(fleet.state(cpu_passenger), PassengerState::Running);
    assert_eq!(fleet.bus("mars").await.gpus.unhealthy.as_deref(), Some(why));
}

#[tokio::test]
async fn the_next_passing_probe_lets_the_waiting_passenger_go() {
    let fleet = fleet(&[("mars", 1, 1)]);
    fleet.coordinator.report_gpu("mars", failing("driver gone"));
    let passenger = fleet.submit("gpu", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    fleet.coordinator.report_gpu("mars", healthy(&["GPU-4f2a"]));
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
    assert_eq!(fleet.bus("mars").await.gpus.unhealthy, None);
}

#[tokio::test]
async fn a_failure_that_nobody_has_repeated_for_minutes_is_not_held_against_the_bus() {
    let fleet = fleet(&[("mars", 1, 1)]);
    fleet.coordinator.report_gpu("mars", failing("driver gone"));
    fleet.clock.advance(181_000);
    let passenger = fleet.submit("gpu", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn a_probe_that_sees_fewer_cards_than_the_bus_has_counts_as_failed() {
    let fleet = fleet(&[("mars", 2, 2)]);
    fleet.coordinator.report_gpu("mars", healthy(&["GPU-4f2a"]));
    let passenger = fleet.submit("gpu", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
    let unhealthy = fleet.bus("mars").await.gpus.unhealthy.unwrap();
    assert!(unhealthy.contains("1 of 2"), "{unhealthy}");
}

#[tokio::test]
async fn a_bus_nobody_probed_is_still_trusted() {
    let fleet = fleet(&[("mars", 1, 1)]);
    let passenger = fleet.submit("gpu", 1);
    fleet.tick().await;
    assert_eq!(fleet.state(passenger), PassengerState::Running);
}
