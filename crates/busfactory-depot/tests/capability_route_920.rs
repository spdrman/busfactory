use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{Bus, DepotConfig, Image};
use busfactory_depot_core::driver::{service_name, Capabilities, Driver, Launch};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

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

fn fleet(buses: &[(&str, bool)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    let mut config = DepotConfig::default();
    for (id, _) in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: 8_000_000_000,
                memory_bytes: 16 * GIB,
            },
        );
        backend.set_gpus(id, 1);
        config.buses.insert(
            (*id).into(),
            Bus {
                gpus: 1,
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
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    for (id, gpus) in buses {
        let caps = Capabilities {
            gpus: *gpus,
            ..backend.capabilities()
        };
        coordinator.set_bus_capabilities(id, caps);
    }
    Fleet {
        _dir: dir,
        backend,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str, gpus: u32, cpus: u64) -> TicketId {
        let mut wanted = serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        });
        if gpus > 0 {
            wanted["gpus"] = gpus.into();
        }
        let request: PassengerRequest = serde_json::from_value(wanted).unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator.status(&alice(), passenger).unwrap()
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    fn handed_over(&self, passenger: TicketId) -> Option<Launch> {
        self.backend.spec(&service_name("local", passenger, 1))
    }
}

#[tokio::test]
async fn a_gpu_job_with_only_a_driver_without_gpus_ends_unschedulable_naming_gpus_920() {
    let fleet = fleet(&[("plain", false)]);
    let passenger = fleet.submit("a", 1, 1);
    fleet.tick().await;
    let status = fleet.status(passenger);
    assert_eq!(status.state, PassengerState::Unschedulable);
    let reason = status.reason.unwrap_or_default();
    assert!(
        reason.contains("plain lacks the gpus capability"),
        "{reason}"
    );
    assert_eq!(fleet.backend.creates(), 0);
}

#[tokio::test]
async fn with_one_bus_of_each_kind_the_gpu_job_runs_on_the_bus_that_can_920() {
    let fleet = fleet(&[("plain", false), ("mars", true)]);
    let passenger = fleet.submit("a", 1, 1);
    fleet.tick().await;
    assert_eq!(fleet.status(passenger).state, PassengerState::Running);
    let spec = fleet.handed_over(passenger).unwrap();
    assert_eq!(spec.bus.as_deref(), Some("mars"));
    assert_eq!(fleet.backend.creates(), 1);
}

#[tokio::test]
async fn a_job_that_needs_nothing_special_may_take_either_bus_920() {
    let fleet = fleet(&[("plain", false), ("mars", true)]);
    let first = fleet.submit("a", 0, 1);
    let second = fleet.submit("b", 0, 1);
    fleet.tick().await;
    for passenger in [first, second] {
        assert_eq!(fleet.status(passenger).state, PassengerState::Running);
        let bus = fleet.handed_over(passenger).unwrap().bus.unwrap();
        assert!(["plain", "mars"].contains(&bus.as_str()), "{bus}");
    }
    assert_eq!(fleet.backend.creates(), 2);
}

#[tokio::test]
async fn a_gpu_job_waiting_for_the_capable_bus_names_the_bus_that_cannot_920() {
    let fleet = fleet(&[("plain", false), ("mars", true)]);
    let filling = fleet.submit("a", 1, 8);
    fleet.tick().await;
    assert_eq!(fleet.status(filling).state, PassengerState::Running);
    let waiting = fleet.submit("b", 1, 1);
    fleet.tick().await;
    let status = fleet.status(waiting);
    assert_eq!(status.state, PassengerState::Queued);
    let reason = status.reason.unwrap_or_default();
    assert!(
        reason.contains("plain lacks the gpus capability"),
        "{reason}"
    );
    let placement = serde_json::to_value(status.placement.unwrap()).unwrap();
    let fits = placement["buses"].as_array().unwrap();
    let plain = fits.iter().find(|f| f["bus"] == "plain").unwrap();
    assert!(
        plain["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["kind"] == "capability" && b["missing"] == "gpus"),
        "{plain}"
    );
    assert_eq!(fleet.backend.creates(), 1);
}
