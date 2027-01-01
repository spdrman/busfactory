use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::audit::{Entry, Posted};
use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::driver::{
    Capabilities, Driver, DriverError, FleetObservation, Launch, LogPage, Observation,
};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{Arch, Availability, BusInfo, Platform, ResourceRequest};
use serde_json::json;

const NO_LABEL: &str = "no bus label depot.enabled=true";

fn kinds(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.kind.as_str()).collect()
}

fn operator() -> Principal {
    Principal {
        name: "rom".into(),
        operator: true,
    }
}

struct Scripted {
    inner: Arc<FakeDriver>,
    buses: Mutex<Vec<BusInfo>>,
}

#[async_trait]
impl Driver for Scripted {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    async fn health(&self) -> Result<String, DriverError> {
        self.inner.health().await
    }
    async fn buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        Ok(self.buses.lock().unwrap().clone())
    }
    async fn fleet(&self) -> Result<FleetObservation, DriverError> {
        let buses = self.buses.lock().unwrap().clone();
        Ok(FleetObservation {
            buses,
            services: self.inner.list_owned().await?,
        })
    }
    async fn launch(&self, spec: &Launch) -> Result<(), DriverError> {
        self.inner.launch(spec).await
    }
    async fn inspect(&self, name: &str) -> Result<Option<Observation>, DriverError> {
        self.inner.inspect(name).await
    }
    async fn list_owned(&self) -> Result<Vec<Observation>, DriverError> {
        self.inner.list_owned().await
    }
    async fn output(
        &self,
        name: &str,
        after_seq: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DriverError> {
        self.inner.output(name, after_seq, max_bytes).await
    }
    async fn stop(&self, name: &str) -> Result<(), DriverError> {
        self.inner.stop(name).await
    }
    async fn gate_bus(&self, _hostname: &str, _open: bool) -> Result<(), DriverError> {
        Ok(())
    }
}

fn bus(host: &str, reasons: &[&str]) -> BusInfo {
    BusInfo {
        id: format!("id-{host}"),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: reasons.is_empty(),
        ineligible_reasons: reasons.iter().map(|r| (*r).to_owned()).collect(),
        availability: Availability::Ready,
        total: ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 << 30,
        },
        reserved: None,
        observed_at_ms: 0,
        labels: Vec::new(),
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
        hosts_coordinator: host == "HIGARA",
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
    }
}

fn open(state: &std::path::Path, expected: &[&str], buses: Vec<BusInfo>) -> Arc<Coordinator> {
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(Scripted {
        inner: Arc::new(FakeDriver::new(clock.clone())),
        buses: Mutex::new(buses),
    });
    let mut config = DepotConfig::default();
    config.server.state_dir = state.to_path_buf();
    config.fleet.expected_buses = expected.iter().map(|s| (*s).to_owned()).collect();
    config.fleet.restore_label = true;
    config.fleet.label_drift_grace_seconds = 0;
    Coordinator::open(config, None, backend, clock).unwrap()
}

fn entries(coordinator: &Coordinator) -> Vec<Entry> {
    coordinator.audit_since(0).unwrap()
}

#[tokio::test]
async fn opening_the_coordinator_records_a_start_and_a_stop_is_recorded_with_its_signal() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let first = open(&state, &[], Vec::new());
    first.record_stop("SIGTERM");
    drop(first);
    let second = open(&state, &[], Vec::new());
    let all = entries(&second);
    assert_eq!(kinds(&all), ["start", "stop", "start"]);
    assert_eq!(all[1].detail["signal"], "SIGTERM");
    assert_eq!(all[2].detail["previous_stop"], "clean");
    assert_eq!(all[2].detail["fleet"], DepotConfig::default().fleet.name);
}

#[tokio::test]
async fn the_start_names_the_bus_the_coordinator_runs_on_not_the_container() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = open(
        &dir.path().join("state"),
        &[],
        vec![bus("MARS", &[]), bus("HIGARA", &[])],
    );
    assert!(entries(&coordinator)[0].detail["host"].is_null());
    coordinator.reconcile().await.unwrap();
    assert_eq!(entries(&coordinator)[0].detail["host"], "HIGARA");
}

#[tokio::test]
async fn a_label_the_coordinator_puts_back_is_in_the_audit_with_the_bus_and_the_label() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = open(
        &dir.path().join("state"),
        &["MARS"],
        vec![bus("MARS", &[NO_LABEL])],
    );
    coordinator.reconcile().await.unwrap();
    let restored: Vec<Entry> = entries(&coordinator)
        .into_iter()
        .filter(|e| e.kind == "label_restore")
        .collect();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].actor, "coordinator");
    assert_eq!(restored[0].subject, "MARS");
    assert_eq!(
        restored[0].detail["label"],
        DepotConfig::default().fleet.node_label
    );
}

#[tokio::test]
async fn a_bus_leaving_and_coming_back_are_both_in_the_audit() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(Scripted {
        inner: Arc::new(FakeDriver::new(clock.clone())),
        buses: Mutex::new(vec![bus("MARS", &[])]),
    });
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    coordinator.reconcile().await.unwrap();
    *backend.buses.lock().unwrap() = vec![bus("MARS", &[NO_LABEL])];
    coordinator.reconcile().await.unwrap();
    *backend.buses.lock().unwrap() = vec![bus("MARS", &[])];
    coordinator.reconcile().await.unwrap();
    let moves: Vec<String> = entries(&coordinator)
        .into_iter()
        .filter(|e| e.kind.starts_with("bus_"))
        .map(|e| format!("{} {}", e.kind, e.subject))
        .collect();
    assert_eq!(moves, ["bus_out MARS", "bus_back MARS"]);
}

#[test]
fn an_operator_can_post_a_bus_change_and_it_is_recorded_under_their_name() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = open(&dir.path().join("state"), &[], Vec::new());
    let posted = Posted {
        kind: "bus_remove".into(),
        subject: "MARS".into(),
        detail: json!({"dropped_from_expected": true}),
    };
    coordinator.post_audit(&operator(), &posted).unwrap();
    let all = entries(&coordinator);
    let last = all.last().unwrap();
    assert_eq!(
        (
            last.kind.as_str(),
            last.subject.as_str(),
            last.actor.as_str()
        ),
        ("bus_remove", "MARS", "rom")
    );
    assert_eq!(last.detail["dropped_from_expected"], true);
}

#[test]
fn only_an_operator_can_post_and_only_bus_changes_and_restart_intents() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = open(&dir.path().join("state"), &[], Vec::new());
    let posted = |kind: &str| Posted {
        kind: kind.into(),
        subject: "x".into(),
        detail: json!({}),
    };
    let guest = Principal {
        name: "alice".into(),
        operator: false,
    };
    assert!(coordinator
        .post_audit(&guest, &posted("bus_remove"))
        .is_err());
    assert!(coordinator
        .post_audit(&operator(), &posted("start"))
        .is_err());
    assert!(coordinator
        .post_audit(&operator(), &posted("restart_intent"))
        .is_ok());
    assert!(coordinator
        .post_audit(&operator(), &posted("bus_maintain"))
        .is_ok());
}

#[test]
fn a_restart_intent_posted_before_a_stop_is_carried_by_the_next_start_and_doctor_stays_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let first = open(&state, &[], Vec::new());
    first
        .post_audit(
            &operator(),
            &Posted {
                kind: "restart_intent".into(),
                subject: "coordinator".into(),
                detail: json!({"reason": "image step"}),
            },
        )
        .unwrap();
    first.record_stop("SIGTERM");
    drop(first);
    let second = open(&state, &[], Vec::new());
    let start = entries(&second)
        .into_iter()
        .rfind(|e| e.kind == "start")
        .unwrap();
    assert_eq!(start.detail["intent"]["reason"], "image step");
    assert_eq!(start.detail["intent"]["actor"], "rom");
}

#[test]
fn audit_is_a_depot_action_with_since_and_json() {
    use busfactory_depot::cli::{Action, DepotCli};
    use clap::Parser;
    let cli = DepotCli::try_parse_from(["depot", "audit", "--since", "1h"]).unwrap();
    match cli.action {
        Some(Action::Audit { since, .. }) => assert_eq!(since, "1h"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn audit_since_turns_a_duration_into_a_floor_in_milliseconds() {
    assert_eq!(
        busfactory_depot::commands::audit_floor_ms("1h", 10_000_000).unwrap(),
        10_000_000 - 3_600_000
    );
    assert_eq!(
        busfactory_depot::commands::audit_floor_ms("30m", 10_000_000).unwrap(),
        10_000_000 - 1_800_000
    );
    assert_eq!(
        busfactory_depot::commands::audit_floor_ms("2h", 100).unwrap(),
        0
    );
    assert!(busfactory_depot::commands::audit_floor_ms("soon", 10).is_err());
}

#[test]
fn the_audit_lines_name_time_actor_kind_subject_and_detail() {
    let entry = Entry {
        at_ms: 1_766_430_653_000,
        actor: "coordinator".into(),
        kind: "label_restore".into(),
        subject: "HIGARA".into(),
        detail: json!({"label": "depot.enabled"}),
    };
    assert_eq!(
        busfactory_depot::commands::audit_line(&entry),
        "2025-12-22T19:10:53Z  coordinator  label_restore  HIGARA  {\"label\":\"depot.enabled\"}"
    );
}
