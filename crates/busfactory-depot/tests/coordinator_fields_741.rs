use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::REPORT_FIELDS;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{Arch, PassengerRequest, Platform, ResourceRequest};
use serde_json::json;

const GIB: u64 = 1 << 30;

struct Fleet {
    _dir: tempfile::TempDir,
    coordinator: Arc<Coordinator>,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 16 * GIB,
        },
    );
    backend.add_bus_info(
        serde_json::from_value(json!({
            "id": "w2",
            "hostname": "w2",
            "platform": {"arch": "arm64"},
            "eligible": true,
            "availability": "ready",
            "total": {"nano_cpus": 4_000_000_000u64, "memory_bytes": 16 * GIB},
            "reserved": null,
            "observed_at_ms": 0,
        }))
        .unwrap(),
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    Fleet {
        _dir: dir,
        coordinator,
    }
}

fn keyed(id: &str, key: &str) -> PassengerRequest {
    serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": id,
        "cache_key": key,
    }))
    .unwrap()
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

#[tokio::test]
async fn the_real_coordinators_wait_message_is_what_the_chain_count_reads_741() {
    let fleet = fleet();
    let first = fleet
        .coordinator
        .submit(&alice(), &keyed("a", "pr-7"))
        .unwrap()
        .ticket_id;
    let second = fleet
        .coordinator
        .submit(&alice(), &keyed("b", "pr-7"))
        .unwrap()
        .ticket_id;
    let third = fleet
        .coordinator
        .submit(&alice(), &keyed("c", "pr-7"))
        .unwrap()
        .ticket_id;
    for _ in 0..4 {
        fleet.coordinator.reconcile().await.unwrap();
    }
    for waiter in [second, third] {
        let reason = fleet
            .coordinator
            .status(&alice(), waiter)
            .unwrap()
            .reason
            .unwrap_or_default();
        assert!(
            reason.contains(&format!("waits for passenger {first} on cache key pr-7")),
            "{reason}"
        );
    }
    let queue = fleet.coordinator.queue().await.unwrap();
    assert_eq!(queue.cache_chains.len(), 1, "{:?}", queue.cache_chains);
    assert_eq!(queue.cache_chains[0].cache_key, "pr-7");
    assert_eq!(queue.cache_chains[0].waiting, 2);
}

#[tokio::test]
async fn the_coordinator_says_which_report_fields_it_sends_741() {
    let status = fleet().coordinator.fleet_status().await;
    for field in REPORT_FIELDS {
        assert!(
            status.report_fields.iter().any(|f| f == field),
            "{field}: {:?}",
            status.report_fields
        );
    }
}

#[tokio::test]
async fn the_real_coordinator_counts_portable_and_pinned_waiters_of_one_key_together_741() {
    let fleet = fleet();
    let portable = |id: &str| {
        let mut request = keyed(id, "pr-7");
        request.alternatives = serde_json::from_value(json!([
            {"image": "rust", "platform": {"arch": "amd64"}},
            {"image": "rust-arm64", "platform": {"arch": "arm64"}},
        ]))
        .unwrap();
        request
    };
    let mut arm = keyed("arm", "pr-7");
    arm.image = "rust-arm64".into();
    arm.platform = Platform { arch: Arch::Arm64 };
    fleet
        .coordinator
        .submit(&alice(), &portable("first"))
        .unwrap();
    for _ in 0..4 {
        fleet.coordinator.reconcile().await.unwrap();
    }
    for request in [keyed("amd", "pr-7"), arm, portable("second")] {
        fleet.coordinator.submit(&alice(), &request).unwrap();
    }
    for _ in 0..4 {
        fleet.coordinator.reconcile().await.unwrap();
    }
    let queue = fleet.coordinator.queue().await.unwrap();
    let waiting: Vec<u32> = queue.cache_chains.iter().map(|c| c.waiting).collect();
    assert_eq!(waiting, [3], "{:?}", queue.cache_chains);
}
