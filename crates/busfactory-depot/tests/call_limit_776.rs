#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;
#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::api::FleetStatus;
use busfactory_depot_core::backend::{Backend, BackendError};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;

const LIMIT_MS: u64 = 100;

async fn engine(delays: &[(&'static str, u64)]) -> SwarmBackend {
    let api: docker_api::Shared = Arc::new(Mutex::new(docker_api::Api {
        swarm_active: true,
        buses: vec![docker_api::bus("n1", 4, 8)],
        delays: delays
            .iter()
            .map(|(call, ms)| (*call, Duration::from_millis(*ms)))
            .collect(),
        ..Default::default()
    }));
    let address = docker_api::serve(api).await;
    SwarmBackend::new(Some(address), "local", "depot.enabled=true")
        .with_call_timeout(Duration::from_millis(LIMIT_MS))
        .with_stale_limit(Duration::from_millis(LIMIT_MS * 2))
}

fn says_which_call_and_how_long(e: &BackendError, call: &str) {
    assert!(e.message.contains(call), "{}", e.message);
    assert!(e.message.contains("100 ms"), "{}", e.message);
}

#[tokio::test]
async fn a_slow_health_call_ends_at_the_limit_and_names_the_call_776() {
    let backend = engine(&[("GET /info", 3_000)]).await;
    let began = std::time::Instant::now();
    let e = backend.health().await.unwrap_err();
    assert!(
        began.elapsed() < Duration::from_millis(1_500),
        "{:?}",
        began.elapsed()
    );
    says_which_call_and_how_long(&e, "docker info");
}

#[tokio::test]
async fn every_call_of_the_fleet_observation_has_the_limit_776() {
    for (path, name) in [
        ("GET /info", "docker info"),
        ("GET /nodes", "list buses"),
        ("GET /services", "list services"),
        ("GET /tasks", "list tasks"),
    ] {
        let backend = engine(&[(path, 3_000)]).await;
        let began = std::time::Instant::now();
        let e = backend.fleet_observation().await.unwrap_err();
        assert!(began.elapsed() < Duration::from_millis(1_500), "{name}");
        says_which_call_and_how_long(&e, name);
    }
}

#[tokio::test]
async fn the_label_calls_and_the_leftover_scan_have_the_limit_too_776() {
    let backend = engine(&[("GET /nodes", 3_000)]).await;
    let began = std::time::Instant::now();
    let e = backend.drop_label("n1").await.unwrap_err();
    says_which_call_and_how_long(&e, "list buses");
    let e = backend.leftovers().await.unwrap_err();
    says_which_call_and_how_long(&e, "list buses");
    assert!(
        began.elapsed() < Duration::from_millis(2_500),
        "{:?}",
        began.elapsed()
    );
}

#[tokio::test]
async fn a_call_inside_the_limit_still_answers_776() {
    let backend = engine(&[("GET /info", 20)]).await;
    backend.health().await.unwrap();
}

#[test]
fn the_call_limit_defaults_to_five_seconds_and_cannot_be_zero_776() {
    assert_eq!(DepotConfig::default().limits.docker_call_timeout_ms, 5_000);
    let set = DepotConfig::parse("[limits]\ndocker_call_timeout_ms = 800\n").unwrap();
    assert_eq!(set.limits.docker_call_timeout_ms, 800);
    assert!(DepotConfig::parse("[limits]\ndocker_call_timeout_ms = 0\n").is_err());
}

struct Bus {
    wait: Duration,
    asked: Mutex<Vec<&'static str>>,
}

impl Bus {
    async fn answer(&self, call: &'static str) {
        self.asked.lock().unwrap().push(call);
        tokio::time::sleep(self.wait).await;
    }
}

#[async_trait]
impl BusDocker for Bus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        self.answer("images").await;
        Ok(Vec::new())
    }

    async fn remove_image(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        self.answer("stopped containers").await;
        Ok(Vec::new())
    }

    async fn remove_container(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
}

fn coordinator_with(buses: Vec<(&str, Arc<Bus>)>) -> (tempfile::TempDir, Arc<Coordinator>) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.docker_call_timeout_ms = LIMIT_MS;
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    let mut janitor: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    for (name, bus) in buses {
        janitor.insert(name.to_owned(), bus);
    }
    coordinator.set_janitor(Janitor {
        buses: janitor,
        policy: Policy {
            approved: vec!["a".repeat(64)],
            keep_last: 5,
            fleet_repos: Vec::new(),
        },
    });
    (dir, coordinator)
}

#[tokio::test(start_paused = true)]
async fn one_slow_bus_does_not_hold_the_pass_or_the_buses_after_it_776() {
    let slow = Arc::new(Bus {
        wait: Duration::from_secs(3_600),
        asked: Mutex::default(),
    });
    let quick = Arc::new(Bus {
        wait: Duration::ZERO,
        asked: Mutex::default(),
    });
    let (_dir, coordinator) =
        coordinator_with(vec![("a-slow", slow.clone()), ("b-quick", quick.clone())]);
    let began = tokio::time::Instant::now();
    coordinator.reconcile().await.unwrap();
    let took = began.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
    let cleaning = tokio::time::timeout(Duration::from_secs(10), coordinator.cleanup_pass()).await;
    assert!(cleaning.is_err());
    assert!(!slow.asked.lock().unwrap().is_empty());
    assert!(
        quick.asked.lock().unwrap().contains(&"stopped containers"),
        "{:?}",
        quick.asked.lock().unwrap()
    );
}

#[tokio::test]
async fn the_status_shows_p50_and_p95_of_the_pass_duration_776() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(4, 8))]);
    assert_eq!(
        fleet.coordinator.fleet_status().await.pass_duration_ms_p50,
        None
    );
    fleet.backend.delay("health", Duration::from_millis(40));
    for _ in 0..5 {
        fleet.coordinator.reconcile().await.unwrap();
    }
    let status = fleet.coordinator.fleet_status().await;
    let (p50, p95) = (
        status.pass_duration_ms_p50.unwrap(),
        status.pass_duration_ms_p95.unwrap(),
    );
    assert!(p50 >= 40, "{p50}");
    assert!(p95 >= p50, "{p50} {p95}");
    let line = status.render();
    assert!(line.contains("p50") && line.contains("p95"), "{line}");
    assert!(
        status
            .prometheus()
            .contains("depot_pass_duration_seconds{quantile=\"0.95\"}"),
        "{}",
        status.prometheus()
    );
}

#[test]
fn a_status_from_an_older_coordinator_has_no_pass_percentiles_776() {
    let old = serde_json::json!({
        "observed_at_ms": 1, "queue": {}, "oldest_pending_age_ms": null,
        "queue_wait_ms_hour": {"count": 0, "p50": 0, "p95": 0},
        "queue_wait_ms_day": {"count": 0, "p50": 0, "p95": 0},
        "run_time_ms_hour": {"count": 0, "p50": 0, "p95": 0},
        "run_time_ms_day": {"count": 0, "p50": 0, "p95": 0},
        "cancelled_before_start_day": 0, "stuck_removals": 0, "pass_duration_ms": 12,
        "memory_peak_percent_of_reserved_day": {"count": 0, "p50": 0, "p95": 0},
        "buses": []
    });
    let status: FleetStatus = serde_json::from_value(old).unwrap();
    assert_eq!(
        (status.pass_duration_ms, status.pass_duration_ms_p50),
        (Some(12), None)
    );
    assert!(status.render().contains("last pass 12ms"));
}
