use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, ResourceRequest};

const GIB: u64 = 1 << 30;

fn rig(
    change: impl FnOnce(&mut DepotConfig),
) -> (tempfile::TempDir, Arc<FakeBackend>, Arc<Coordinator>) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.server.bus_url = Some("https://coordinator:8787".into());
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    change(&mut config);
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    (dir, backend, coordinator)
}

fn request() -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap()
}

#[tokio::test]
async fn every_runner_gets_only_its_own_subdirectory_of_the_spool() {
    use std::os::unix::fs::PermissionsExt;
    let spool = tempfile::tempdir().unwrap();
    let parent = spool.path().to_path_buf();
    let (_dir, backend, coordinator) = rig(|c| c.server.spool_dir = Some(parent.clone()));
    let who = Principal {
        name: "alice".into(),
        operator: false,
    };
    let mut seen = Vec::new();
    for key in ["k1", "k2"] {
        let mut wanted = request();
        wanted.idempotency_key = key.into();
        let passenger = coordinator.submit(&who, &wanted).unwrap().ticket_id;
        coordinator.reconcile().await.unwrap();
        let spec = backend.spec(&service_name("local", passenger, 1)).unwrap();
        let trip = spec.trip_id.to_string();
        let source = parent.join(&trip);
        assert_eq!(
            spec.binds,
            [(source.display().to_string(), "/spool".to_string())]
        );
        assert_eq!(spec.env["DEPOT_SPOOL_DIR"], "/spool");
        assert!(
            source.is_dir(),
            "the passenger's own directory is made before it starts"
        );
        assert_eq!(
            std::fs::metadata(&source).unwrap().permissions().mode() & 0o777,
            0o777
        );
        seen.push(source);
    }
    assert_ne!(seen[0], seen[1]);
}

#[tokio::test]
async fn without_one_nothing_is_mounted() {
    let (_dir, backend, coordinator) = rig(|_| {});
    let who = Principal {
        name: "alice".into(),
        operator: false,
    };
    let passenger = coordinator.submit(&who, &request()).unwrap().ticket_id;
    coordinator.reconcile().await.unwrap();
    let spec = backend.spec(&service_name("local", passenger, 1)).unwrap();
    assert!(spec.binds.is_empty());
    assert!(!spec.env.contains_key("DEPOT_SPOOL_DIR"));
}
