use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;
const MINUTE: u64 = 60_000;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn load(busy: u32) -> BusLoad {
    BusLoad {
        cpu_pct: 0,
        io_pct: 0,
        memory_pct: 1,
        load1_x100: 100,
        cpu_busy_pct: Some(busy),
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    coordinator: Arc<Coordinator>,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "macbook",
        ResourceRequest {
            nano_cpus: 6_000_000_000,
            memory_bytes: 19 * GIB,
        },
    );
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
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
        coordinator,
    }
}

impl Fleet {
    fn submit(
        &self,
        key: &str,
        cpus: u64,
        driver: Option<&str>,
        project: Option<&str>,
        cache: Option<&str>,
    ) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 7200,
            "idempotency_key": key,
            "driver": driver,
            "project": project,
            "cache_key": cache,
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn minute_of_readings(&self, busy: &[u32]) {
        for value in busy {
            self.clock.advance(10_000);
            self.coordinator.report_load("macbook", load(*value));
        }
        self.coordinator.reconcile().await.unwrap();
    }

    async fn text(&self) -> String {
        bus_lines(&self.coordinator.buses().await).join("\n")
    }

    async fn seats(&self) -> serde_json::Value {
        let reply = self.coordinator.buses().await;
        serde_json::to_value(&reply).unwrap()["seats"]["macbook"].clone()
    }
}

#[tokio::test]
async fn buses_name_every_passenger_that_holds_a_seat_with_its_driver_project_and_cache_key_767() {
    let fleet = fleet();
    let build = fleet.submit(
        "a",
        4,
        Some("depot-fixes"),
        Some("busfactory"),
        Some("issue-767"),
    );
    let test = fleet.submit("b", 2, None, Some("planviewer"), None);
    fleet.tick().await;
    let text = fleet.text().await;
    for needle in [
        build.to_string(),
        test.to_string(),
        "depot-fixes".into(),
        "busfactory".into(),
        "issue-767".into(),
        "planviewer".into(),
    ] {
        assert!(text.contains(&needle), "{needle} missing from {text}");
    }
    let holders = fleet.seats().await["holders"].clone();
    assert_eq!(holders.as_array().map(Vec::len), Some(2), "{holders}");
    let first = holders
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == build.to_string())
        .unwrap();
    assert_eq!(first["driver"], "depot-fixes");
    assert_eq!(first["project"], "busfactory");
    assert_eq!(first["cache_key"], "issue-767");
    assert_eq!(first["reserved"]["nano_cpus"], 4_000_000_000u64);
}

#[tokio::test]
async fn the_reserved_share_sits_next_to_the_p95_of_the_last_fifteen_minutes_767() {
    let fleet = fleet();
    fleet.submit("a", 4, None, None, None);
    fleet.submit("b", 2, None, None, None);
    fleet.tick().await;
    fleet.minute_of_readings(&[90, 90, 90]).await;
    fleet.clock.advance(16 * MINUTE);
    fleet
        .minute_of_readings(&[1, 2, 2, 2, 2, 2, 2, 2, 2, 3])
        .await;
    let text = fleet.text().await;
    assert!(text.contains("reserved cpu 100% (6 of 6)"), "{text}");
    assert!(text.contains("measured p95 3% over 15m"), "{text}");
    let measured = fleet.seats().await["measured"].clone();
    assert_eq!(measured["cpu_busy_p95_pct"], 3, "{measured}");
    assert_eq!(measured["window_seconds"], 900, "{measured}");
    assert_eq!(measured["samples"], 10, "{measured}");
}

#[tokio::test]
async fn readings_older_than_the_window_leave_no_measure_767() {
    let fleet = fleet();
    fleet.submit("a", 1, None, None, None);
    fleet.tick().await;
    fleet.minute_of_readings(&[50]).await;
    fleet.clock.advance(16 * MINUTE);
    fleet.coordinator.reconcile().await.unwrap();
    let seats = fleet.seats().await;
    assert!(seats["measured"].is_null(), "{seats}");
    assert!(fleet.text().await.contains("reserved cpu 17% (1 of 6)"));
}

#[tokio::test]
async fn a_bus_with_nobody_aboard_shows_no_seat_line_767() {
    let fleet = fleet();
    fleet.minute_of_readings(&[2, 3]).await;
    assert!(fleet.seats().await["holders"].is_null());
    assert!(!fleet.text().await.contains("reserved cpu"));
}

#[test]
fn a_reply_from_an_older_coordinator_without_seats_still_parses_767() {
    let reply: BusesResponse = serde_json::from_value(serde_json::json!({
        "buses": [], "observed_at_ms": 1, "backend_healthy": true, "backend_error": null
    }))
    .unwrap();
    assert!(serde_json::to_value(&reply).unwrap().get("seats").is_none());
}
