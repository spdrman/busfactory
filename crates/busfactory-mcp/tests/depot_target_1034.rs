mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerRequest, Platform, ResourceRequest,
};
use busfactory_mcp::{Depot, Server};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

fn bus(id: &str, arch: Arch, labels: &[&str]) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: Availability::Ready,
        total: ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 16 * GIB,
        },
        reserved: None,
        observed_at_ms: 1,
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

fn rig() -> (Server, Arc<FakeClient>, busfactory_testkit::Xdg) {
    let (server, home) = common::server(common::caps(), Redactor::new());
    let mut config = DepotConfig::default();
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
    let fleet = Arc::new(FakeClient::new(config.clone()));
    fleet.set_buses(vec![
        bus("colima", Arch::Arm64, &["bench"]),
        bus("mars", Arch::Amd64, &[]),
        bus("docker-desktop", Arch::Arm64, &[]),
    ]);
    let staging = fleet.clone();
    let server = server.with_depot(Depot {
        client: fleet.clone(),
        config,
        stage: Box::new(move |_root: PathBuf| {
            let fleet = staging.clone();
            Box::pin(async move {
                fleet
                    .stage(&LuggageManifest::new(Vec::new()), Path::new("unused"))
                    .await
                    .map(|s| s.digest)
            })
        }),
    });
    (server, fleet, home)
}

fn listed(server: &Server) -> Value {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(server.call_async(None, None, "depot_passengers", None, Instant::now()))
        .unwrap()
        .structured_content
        .unwrap()
}

#[test]
fn the_passenger_list_carries_the_target_text_core_computed_1034() {
    let (server, fleet, _home) = rig();
    let wants: PassengerRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust-arm64",
        "platform": {"arch": "arm64"},
        "requires": ["bench"],
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "pw",
    }))
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(fleet.submit(&wants)).unwrap();
    let page = listed(&server);
    assert_eq!(
        page["passengers"][0]["target"], "label bench, arm64 (1 bus)",
        "{page}"
    );
}
