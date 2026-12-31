use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::driver::{service_name, Capabilities, Driver};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};
use rusqlite::Connection;

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn named(clock: &Arc<FakeClock>, name: &'static str) -> Arc<FakeDriver> {
    let plain = FakeDriver::new(clock.clone());
    let caps = Capabilities {
        name,
        ..plain.capabilities()
    };
    Arc::new(plain.with_capabilities(caps))
}

fn config_text(state: &Path, buses: &str) -> String {
    format!(
        "[server]\nstate_dir = {state:?}\n[fleet]\ndriver = \"a\"\n{buses}\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n",
        "a".repeat(64)
    )
}

const SPLIT: &str = "[buses.b1]\ndriver = \"b\"\n";

struct Rig {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    a: Arc<FakeDriver>,
    b: Arc<FakeDriver>,
    path: PathBuf,
    coordinator: Arc<Coordinator>,
}

fn open(
    dir: &Path,
    clock: &Arc<FakeClock>,
    a: &Arc<FakeDriver>,
    b: &Arc<FakeDriver>,
) -> Arc<Coordinator> {
    let text = config_text(&dir.join("state"), SPLIT);
    let drivers: Vec<Arc<dyn Driver>> = vec![a.clone(), b.clone()];
    let coordinator = Coordinator::open_drivers(
        DepotConfig::parse(&text).unwrap(),
        None,
        drivers,
        clock.clone(),
    )
    .unwrap();
    coordinator.set_config_path(Some(dir.join("config.toml")));
    coordinator
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let (a, b) = (named(&clock, "a"), named(&clock, "b"));
    let size = ResourceRequest {
        nano_cpus: 4_000_000_000,
        memory_bytes: 8 * GIB,
    };
    a.add_bus("a1", size);
    b.add_bus("b1", size);
    let path = dir.path().join("config.toml");
    let text = config_text(&dir.path().join("state"), SPLIT);
    std::fs::write(&path, &text).unwrap();
    let coordinator = open(dir.path(), &clock, &a, &b);
    Rig {
        dir,
        clock,
        a,
        b,
        path,
        coordinator,
    }
}

impl Rig {
    fn restarted(self) -> Rig {
        let Rig {
            dir,
            clock,
            a,
            b,
            path,
            coordinator,
        } = self;
        drop(coordinator);
        let coordinator = open(dir.path(), &clock, &a, &b);
        Rig {
            dir,
            clock,
            a,
            b,
            path,
            coordinator,
        }
    }

    fn submit(&self, key: &str, requires: &[&str]) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
            "requires": requires,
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

    fn status(&self, passenger: TicketId) -> busfactory_depot_core::PassengerStatus {
        self.coordinator.status(&alice(), passenger).unwrap()
    }

    fn journal(&self) -> Connection {
        Connection::open(self.dir.path().join("state").join("journal.sqlite")).unwrap()
    }

    fn version(&self) -> u32 {
        self.journal()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }
}

fn name(passenger: TicketId) -> String {
    service_name("local", passenger, 1)
}

#[tokio::test]
async fn each_launch_reaches_the_driver_of_its_bus_and_only_that_one_920() {
    let rig = rig();
    let on_a = rig.submit("x", &["driver:a"]);
    let on_b = rig.submit("y", &["driver:b"]);
    rig.tick().await;
    assert!(rig.a.spec(&name(on_a)).is_some());
    assert!(rig.a.spec(&name(on_b)).is_none());
    assert!(rig.b.spec(&name(on_b)).is_some());
    assert!(rig.b.spec(&name(on_a)).is_none());
    assert_eq!((rig.a.creates(), rig.b.creates()), (1, 1));
    assert_eq!(rig.version(), 100);
}

#[tokio::test]
async fn require_driver_b_lands_on_a_bus_of_b_and_the_audit_names_b_920() {
    let rig = rig();
    let passenger = rig.submit("x", &["driver:b"]);
    rig.tick().await;
    let status = rig.status(passenger);
    assert_eq!(status.state, PassengerState::Running);
    assert_eq!(status.trip.bus_id.as_deref(), Some("b1"));
    let rows: Vec<_> = rig
        .coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "job_launch")
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].detail["driver"], "b");
}

#[tokio::test]
async fn with_driver_a_unreachable_the_jobs_for_b_still_start_920() {
    let rig = rig();
    rig.tick().await;
    rig.a.set_unavailable(true);
    let on_b = rig.submit("y", &["driver:b"]);
    rig.tick().await;
    assert_eq!(rig.status(on_b).state, PassengerState::Running);
    assert!(rig.b.spec(&name(on_b)).is_some());
}

#[tokio::test]
async fn with_driver_a_unreachable_the_queue_reason_names_it_920() {
    let rig = rig();
    rig.tick().await;
    rig.a.set_unavailable(true);
    let on_a = rig.submit("x", &["driver:a"]);
    rig.tick().await;
    let status = rig.status(on_a);
    assert_eq!(status.state, PassengerState::Queued);
    let reason = status.reason.unwrap_or_default();
    assert!(reason.contains("driver a"), "{reason}");
    assert_eq!(rig.a.creates(), 0);
    rig.a.set_unavailable(false);
    rig.tick().await;
    assert_eq!(rig.status(on_a).state, PassengerState::Running);
}

#[tokio::test]
async fn a_restart_with_one_running_job_on_each_driver_adopts_both_and_launches_nothing_920() {
    let rig = rig();
    let on_a = rig.submit("x", &["driver:a"]);
    let on_b = rig.submit("y", &["driver:b"]);
    rig.tick().await;
    let rig = rig.restarted();
    rig.tick().await;
    assert_eq!((rig.a.creates(), rig.b.creates()), (1, 1));
    assert_eq!(rig.status(on_a).state, PassengerState::Running);
    assert_eq!(rig.status(on_b).state, PassengerState::Running);
    assert_eq!(rig.status(on_a).trip.number, 1);
    assert_eq!(rig.version(), 100);
}

#[tokio::test]
async fn a_reload_that_moves_a_busy_bus_is_refused_with_the_trip_ids_920() {
    let rig = rig();
    let busy = rig.submit("y", &["driver:b"]);
    rig.tick().await;
    let trip = rig.status(busy).trip.id.to_string();
    let moved = config_text(
        &rig.dir.path().join("state"),
        "[buses.b1]\ndriver = \"a\"\n",
    );
    std::fs::write(&rig.path, moved).unwrap();
    let refused = rig.coordinator.reload("op").unwrap_err();
    assert!(refused.message.contains(&trip), "{}", refused.message);
    assert!(refused.message.contains("b1"), "{}", refused.message);
    rig.b.finish(&name(busy), 0);
    rig.tick().await;
    let done = rig.coordinator.reload("op").unwrap();
    assert!(done.changed.contains(&"buses.b1.driver".to_string()));
}

#[tokio::test]
async fn a_fleet_without_a_driver_key_shows_its_buses_as_before_and_has_the_derived_label_920() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let text = format!(
        "[server]\nstate_dir = {:?}\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n",
        dir.path().join("state"),
        "a".repeat(64)
    );
    let coordinator = Coordinator::open(
        DepotConfig::parse(&text).unwrap(),
        None,
        backend.clone(),
        clock,
    )
    .unwrap();
    coordinator.reconcile().await.unwrap();
    let shown = serde_json::to_value(coordinator.buses().await).unwrap();
    let bus = shown["buses"][0].as_object().unwrap();
    assert!(!bus.contains_key("labels"), "{bus:?}");
    assert_eq!(bus["driver"], "fake");
    let request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
        "requires": ["driver:fake"],
    }))
    .unwrap();
    let passenger = coordinator.submit(&alice(), &request).unwrap().ticket_id;
    coordinator.reconcile().await.unwrap();
    coordinator.reconcile().await.unwrap();
    assert_eq!(
        coordinator.status(&alice(), passenger).unwrap().state,
        PassengerState::Running
    );
}

#[tokio::test]
async fn the_generation_is_bumped_on_every_start_and_the_journal_stays_at_100_920() {
    let rig = rig();
    let generation = |rig: &Rig| -> String {
        rig.journal()
            .query_row(
                "SELECT value FROM meta WHERE key = 'driver_generation'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(generation(&rig), "1");
    let rig = rig.restarted();
    assert_eq!(generation(&rig), "2");
    let rig = rig.restarted();
    assert_eq!(generation(&rig), "3");
    assert_eq!(rig.version(), 100);
}

#[test]
fn a_driver_nobody_compiled_in_is_a_config_error_naming_the_feature_920() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "[server]\nstate_dir = {:?}\n[buses.b1]\ndriver = \"offrig\"\n",
        dir.path().join("state")
    );
    let config = DepotConfig::parse(&text).unwrap();
    let refused = busfactory_depot::drivers::registry(&config)
        .err()
        .expect("a driver nobody compiled in is refused");
    assert!(refused.message.contains("offrig"), "{}", refused.message);
    assert!(
        refused.message.contains("driver-offrig"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn buses_are_merged_per_pass_with_the_driver_of_each_920() {
    let rig = rig();
    rig.tick().await;
    let shown = serde_json::to_value(rig.coordinator.buses().await).unwrap();
    let mut seen: Vec<(String, String)> = shown["buses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            (
                b["hostname"].as_str().unwrap().to_string(),
                b["driver"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("a1".to_string(), "a".to_string()),
            ("b1".to_string(), "b".to_string())
        ]
    );
}

fn op() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

fn reconcile_within(coordinator: &Arc<Coordinator>) {
    let coordinator = coordinator.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _ = tx.send(
            runtime
                .block_on(coordinator.reconcile())
                .map_err(|e| e.message),
        );
    });
    let done = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the pass did not finish within 10 s");
    done.unwrap();
}

#[tokio::test]
async fn a_restart_with_driver_a_down_and_a_job_running_on_it_does_not_block_the_pass_920() {
    let rig = rig();
    let on_a = rig.submit("x", &["driver:a"]);
    rig.tick().await;
    rig.a.set_unavailable(true);
    let rig = rig.restarted();
    reconcile_within(&rig.coordinator);
    assert_eq!(rig.status(on_a).state, PassengerState::Running);
    assert_eq!(rig.a.creates(), 1);
}

#[tokio::test]
async fn a_job_on_b_that_loses_its_service_while_a_is_down_does_not_block_the_pass_920() {
    let rig = rig();
    let on_b = rig.submit("y", &["driver:b"]);
    rig.tick().await;
    rig.a.set_unavailable(true);
    rig.b.lose_service(&name(on_b));
    reconcile_within(&rig.coordinator);
}

#[tokio::test]
async fn a_bus_of_a_healthy_driver_can_be_changed_while_another_driver_is_down_920() {
    let rig = rig();
    rig.tick().await;
    rig.a.set_unavailable(true);
    rig.tick().await;
    let change = BusChange {
        standing: Standing::Maintenance,
        why: "test".into(),
        now: false,
    };
    rig.coordinator.set_bus(&op(), "b1", &change).await.unwrap();
    assert_eq!(rig.b.labels_dropped(), ["b1"]);
    assert!(rig.a.labels_dropped().is_empty());
}

#[tokio::test]
async fn a_runner_launch_on_a_healthy_bus_keeps_its_work_volume_while_another_driver_is_down_920() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let (a, b) = (named(&clock, "a"), named(&clock, "b"));
    let size = ResourceRequest {
        nano_cpus: 4_000_000_000,
        memory_bytes: 8 * GIB,
    };
    a.add_bus("a1", size);
    b.add_bus("b1", size);
    let text = format!(
        "[server]\nstate_dir = {:?}\nbus_url = \"https://coordinator.local:8787\"\n[fleet]\ndriver = \"a\"\nbus_engines = {{ b1 = \"tcp://127.0.0.1:1\" }}\n[buses.b1]\ndriver = \"b\"\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n",
        dir.path().join("state"),
        "a".repeat(64)
    );
    let drivers: Vec<Arc<dyn Driver>> = vec![a.clone(), b.clone()];
    let coordinator =
        Coordinator::open_drivers(DepotConfig::parse(&text).unwrap(), None, drivers, clock)
            .unwrap();
    coordinator.reconcile().await.unwrap();
    a.set_unavailable(true);
    let request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
        "requires": ["driver:b"],
    }))
    .unwrap();
    let passenger = coordinator.submit(&alice(), &request).unwrap().ticket_id;
    coordinator.reconcile().await.unwrap();
    coordinator.reconcile().await.unwrap();
    let spec = b.spec(&name(passenger)).expect("launched on b");
    assert!(
        spec.caches.iter().any(|m| m.target == "/work"),
        "{:?}",
        spec.caches
    );
}

#[test]
fn a_profile_requiring_a_driver_no_bus_has_is_a_config_error_920() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{}\n[profiles.p]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 600\nrequires = [\"driver:offrig\"]\n",
        config_text(&dir.path().join("state"), SPLIT)
    );
    let refused = DepotConfig::parse(&text)
        .and_then(|config| config.validate())
        .unwrap_err();
    assert!(
        refused.message.contains("driver:offrig"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn a_bus_that_moved_is_gated_through_its_new_driver_before_the_next_pass_920() {
    let rig = rig();
    rig.a.add_bus(
        "b1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    rig.tick().await;
    let moved = config_text(
        &rig.dir.path().join("state"),
        "[buses.b1]\ndriver = \"a\"\n",
    );
    std::fs::write(&rig.path, moved).unwrap();
    rig.coordinator.reload("op").unwrap();
    let change = BusChange {
        standing: Standing::Maintenance,
        why: "test".into(),
        now: false,
    };
    rig.coordinator.set_bus(&op(), "b1", &change).await.unwrap();
    assert_eq!(rig.a.labels_dropped(), ["b1"]);
    assert!(rig.b.labels_dropped().is_empty());
}
