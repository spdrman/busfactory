use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::Pull;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{Arch, PassengerRequest, PassengerState, Platform, ResourceRequest};

const GIB: u64 = 1 << 30;

fn reference(name: &str) -> String {
    format!("registry.local/{name}@sha256:{}", "a".repeat(64))
}

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn fleet(buses: &[&str], images: &[(&str, Arch)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for id in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 * GIB,
            },
        );
    }
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    for (name, arch) in images {
        config.images.insert(
            (*name).into(),
            Image {
                reference: reference(name),
                platform: Platform { arch: *arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Fleet {
        _dir: dir,
        backend,
        coordinator,
    }
}

impl Fleet {
    async fn ticks(&self, n: usize) {
        for _ in 0..n {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn pulled(&self, image: &str, bus: &str) -> Option<Pull> {
        self.backend
            .pulls()
            .into_iter()
            .find(|((i, w), _)| *i == reference(image) && w == bus)
            .map(|(_, p)| p)
    }
}

#[tokio::test]
async fn every_approved_image_ends_up_on_every_ready_bus() {
    let fleet = fleet(
        &["w1", "w2"],
        &[("rust", Arch::Amd64), ("bus", Arch::Amd64)],
    );
    fleet.ticks(6).await;
    for image in ["rust", "bus"] {
        for bus in ["w1", "w2"] {
            assert_eq!(
                fleet.pulled(image, bus),
                Some(Pull::Pulled),
                "{image} on {bus}"
            );
        }
    }
}

#[tokio::test]
async fn a_bus_pulls_one_image_at_a_time() {
    let fleet = fleet(&["w1"], &[("rust", Arch::Amd64), ("bus", Arch::Amd64)]);
    fleet.ticks(1).await;
    assert_eq!(
        fleet.backend.pulls().len(),
        1,
        "{:?}",
        fleet.backend.pulls()
    );
    fleet.ticks(1).await;
    assert_eq!(
        fleet.backend.pulls().len(),
        2,
        "{:?}",
        fleet.backend.pulls()
    );
}

#[tokio::test]
async fn an_image_for_another_architecture_is_not_pulled() {
    let fleet = fleet(&["w1"], &[("rust", Arch::Amd64), ("arm", Arch::Arm64)]);
    fleet.ticks(6).await;
    assert_eq!(fleet.pulled("rust", "w1"), Some(Pull::Pulled));
    assert_eq!(fleet.pulled("arm", "w1"), None);
}

#[tokio::test]
async fn a_failed_pull_is_not_retried_and_does_not_stop_passengers() {
    let fleet = fleet(&["w1"], &[("rust", Arch::Amd64)]);
    fleet.backend.fail_pulls();
    fleet.ticks(8).await;
    assert!(matches!(fleet.pulled("rust", "w1"), Some(Pull::Failed(_))));
    assert_eq!(fleet.backend.pull_calls(), 2);
    let request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 3600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let alice = Principal {
        name: "alice".into(),
        operator: false,
    };
    let passenger = fleet
        .coordinator
        .submit(&alice, &request)
        .unwrap()
        .ticket_id;
    fleet.ticks(2).await;
    assert_eq!(
        fleet.coordinator.status(&alice, passenger).unwrap().state,
        PassengerState::Running
    );
}
