#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use busfactory_depot::auth::{Principal, Tokens};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{TicketId, PassengerRequest, PassengerState, ResourceRequest};

pub const GIB: u64 = 1 << 30;
pub const START: u64 = 1_000_000;

pub fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

pub fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

pub struct Fleet {
    pub dir: tempfile::TempDir,
    pub clock: Arc<FakeClock>,
    pub backend: Arc<FakeBackend>,
    pub coordinator: Arc<Coordinator>,
}

pub fn fleet(buses: &[(&str, ResourceRequest)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(START));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    for (id, total) in buses {
        backend.add_bus(id, *total);
    }
    let mut config = DepotConfig::default();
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
        dir,
        clock,
        backend,
        coordinator,
    }
}

pub fn request(key: &str, cpus: u64) -> PassengerRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    }))
    .unwrap()
}

impl Fleet {
    pub fn submit(&self, key: &str, cpus: u64) -> TicketId {
        self.coordinator
            .submit(&alice(), &request(key, cpus))
            .unwrap()
            .ticket_id
    }

    pub fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    pub async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    pub async fn finish(&self, passenger: TicketId) {
        self.backend.finish(&service_name("local", passenger, 1), 0);
        self.tick().await;
    }

    pub async fn serve(&self) -> SocketAddr {
        let tokens = self.dir.path().join("tokens.json");
        let entries: Vec<_> = ["alice", "op"]
            .iter()
            .map(|who| {
                serde_json::json!({"principal": who, "token": token(who), "operator": *who == "op"})
            })
            .collect();
        std::fs::write(
            &tokens,
            serde_json::json!({ "tokens": entries }).to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&tokens, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let tokens = Tokens::load(&tokens).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(server::serve(
            self.coordinator.clone(),
            tokens,
            listener,
            std::future::pending(),
        ));
        address
    }
}

pub fn token(who: &str) -> String {
    format!("{who}-token-0123456789abcdef")
}
