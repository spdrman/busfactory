use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerRequest, Platform, ResourceRequest, TicketId,
};
use serde_json::json;

const GIB: u64 = 1 << 30;
const LIVE: &str = "label bench, arm64 (1 bus)";

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn bus(id: &str, arch: Arch, labels: &[&str], cpus: u64, gib: u64) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: Availability::Ready,
        total: ResourceRequest {
            nano_cpus: cpus * 1_000_000_000,
            memory_bytes: gib * GIB,
        },
        reserved: None,
        observed_at_ms: 1_000_000,
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        host: None,
        availability_reason: None,
        disk: None,
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    coordinator: Arc<Coordinator>,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus_info(bus("colima", Arch::Arm64, &["bench"], 4, 10));
    backend.add_bus_info(bus("mars", Arch::Amd64, &[], 16, 64));
    backend.add_bus_info(bus("docker-desktop", Arch::Arm64, &[], 8, 16));
    let mut config = DepotConfig::parse("[buses.colima]\nlabels = [\"bench\"]\n").unwrap();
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

impl Fleet {
    fn submit(&self, key: &str, extra: serde_json::Value) -> TicketId {
        let mut body = json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let request: PassengerRequest = serde_json::from_value(body).unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }
}

#[tokio::test]
async fn the_list_and_the_status_carry_the_target_of_a_bench_arm64_passenger_1034() {
    let fleet = fleet();
    fleet.tick().await;
    let wants = fleet.submit(
        "pw",
        json!({"image": "rust-arm64", "platform": {"arch": "arm64"}, "requires": ["bench"]}),
    );
    let anywhere = fleet.submit(
        "plain",
        json!({"alternatives": [
            {"image": "rust", "platform": {"arch": "amd64"}},
            {"image": "rust-arm64", "platform": {"arch": "arm64"}}
        ]}),
    );
    let page = fleet
        .coordinator
        .list(&alice(), &ListQuery::default())
        .unwrap();
    let listed = |id: TicketId| {
        page.passengers
            .iter()
            .find(|p| p.id == id)
            .unwrap()
            .target
            .clone()
    };
    assert_eq!(listed(wants).as_deref(), Some(LIVE));
    assert_eq!(
        fleet
            .coordinator
            .status(&alice(), wants)
            .unwrap()
            .target
            .as_deref(),
        Some(LIVE)
    );
    assert_eq!(listed(anywhere).as_deref(), Some("any"));
}

#[tokio::test]
async fn the_queue_block_head_carries_the_target_of_the_head_1034() {
    let fleet = fleet();
    fleet.tick().await;
    fleet.submit(
        "pw",
        json!({"image": "rust-arm64", "platform": {"arch": "arm64"}, "requires": ["bench"]}),
    );
    let reply = fleet.coordinator.queue().await.unwrap();
    let head = reply.queues[0].head.as_ref().unwrap();
    assert_eq!(head.target.as_deref(), Some(LIVE));
}
