use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_devq::audit::{self, Entry};
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::store;
use busfactory_devq_core::backend::{Backend, BackendError, ServiceObservation, ServiceSpec, Snapshot};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::report::LogChunk;
use busfactory_devq_core::{Arch, Availability, Platform, ResourceRequest, WorkerInfo};
use serde_json::json;

const NO_LABEL: &str = "no node label devq.enabled=true";

fn journal() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let db = store::open(&dir.path().join("journal.sqlite"), "p").unwrap();
    (dir, db)
}

fn kinds(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.kind.as_str()).collect()
}

#[test]
fn an_audit_entry_keeps_who_what_which_and_its_detail() {
    let (_dir, db) = journal();
    audit::record(&db, 5_000, "rom", "node_remove", "HIGARA", json!({"label_removed": true})).unwrap();
    let all = audit::since(&db, 0).unwrap();
    assert_eq!(
        all,
        [Entry { at_ms: 5_000, actor: "rom".into(), kind: "node_remove".into(), subject: "HIGARA".into(), detail: json!({"label_removed": true}) }]
    );
}

#[test]
fn since_returns_only_newer_entries_oldest_first() {
    let (_dir, db) = journal();
    audit::record(&db, 3_000, "a", "third", "s", json!({})).unwrap();
    audit::record(&db, 1_000, "a", "first", "s", json!({})).unwrap();
    audit::record(&db, 2_000, "a", "second", "s", json!({})).unwrap();
    assert_eq!(kinds(&audit::since(&db, 0).unwrap()), ["first", "second", "third"]);
    assert_eq!(kinds(&audit::since(&db, 2_000).unwrap()), ["second", "third"]);
    assert!(audit::since(&db, 9_000).unwrap().is_empty());
}

#[test]
fn a_start_records_version_config_hash_pool_host_and_how_the_last_run_ended() {
    let (_dir, db) = journal();
    let first = audit::record_start(&db, 1_000, "0.9.1", "abc123", "devq", "HIGARA").unwrap();
    assert_eq!(first.kind, "start");
    assert_eq!(first.actor, "coordinator");
    assert_eq!(first.detail["version"], "0.9.1");
    assert_eq!(first.detail["config_hash"], "abc123");
    assert_eq!(first.detail["pool"], "devq");
    assert_eq!(first.detail["host"], "HIGARA");
    assert_eq!(first.detail["previous_stop"], "none");
}

#[test]
fn a_start_after_a_recorded_stop_says_the_last_run_stopped_cleanly_and_with_which_signal() {
    let (_dir, db) = journal();
    audit::record_start(&db, 1_000, "v", "h", "p", "n").unwrap();
    audit::record_stop(&db, 2_000, "SIGTERM").unwrap();
    let again = audit::record_start(&db, 3_000, "v", "h", "p", "n").unwrap();
    assert_eq!(again.detail["previous_stop"], "clean");
    let all = audit::since(&db, 0).unwrap();
    assert_eq!(kinds(&all), ["start", "stop", "start"]);
    assert_eq!(all[1].detail["signal"], "SIGTERM");
}

#[test]
fn a_start_with_no_stop_before_it_is_marked_unclean_and_doctor_warns_about_it() {
    let (_dir, db) = journal();
    audit::record_start(&db, 1_000, "v", "h", "p", "n").unwrap();
    assert_eq!(audit::last_start_warning(&db).unwrap(), None);
    let again = audit::record_start(&db, 9_000, "v", "h", "p", "n").unwrap();
    assert_eq!(again.detail["previous_stop"], "unclean");
    let warning = audit::last_start_warning(&db).unwrap().expect("a warning");
    assert!(warning.contains("no known cause"), "{warning}");
}

#[test]
fn a_clean_start_gives_doctor_nothing_to_warn_about() {
    let (_dir, db) = journal();
    audit::record_start(&db, 1_000, "v", "h", "p", "n").unwrap();
    audit::record_stop(&db, 2_000, "SIGINT").unwrap();
    audit::record_start(&db, 3_000, "v", "h", "p", "n").unwrap();
    assert_eq!(audit::last_start_warning(&db).unwrap(), None);
}

struct Scripted {
    inner: Arc<FakeBackend>,
    workers: Mutex<Vec<WorkerInfo>>,
}

#[async_trait]
impl Backend for Scripted {
    async fn health(&self) -> Result<String, BackendError> {
        self.inner.health().await
    }
    async fn workers(&self) -> Result<Vec<WorkerInfo>, BackendError> {
        Ok(self.workers.lock().unwrap().clone())
    }
    async fn snapshot(&self) -> Result<Snapshot, BackendError> {
        let workers = self.workers.lock().unwrap().clone();
        Ok(Snapshot { workers, services: self.inner.list_owned().await? })
    }
    async fn create(&self, spec: &ServiceSpec) -> Result<(), BackendError> {
        self.inner.create(spec).await
    }
    async fn inspect(&self, name: &str) -> Result<Option<ServiceObservation>, BackendError> {
        self.inner.inspect(name).await
    }
    async fn list_owned(&self) -> Result<Vec<ServiceObservation>, BackendError> {
        self.inner.list_owned().await
    }
    async fn logs(&self, name: &str, max_bytes: u32) -> Result<Vec<LogChunk>, BackendError> {
        self.inner.logs(name, max_bytes).await
    }
    async fn remove(&self, name: &str) -> Result<(), BackendError> {
        self.inner.remove(name).await
    }
    async fn restore_node_label(&self, _hostname: &str) -> Result<(), BackendError> {
        Ok(())
    }
}

fn worker(host: &str, reasons: &[&str]) -> WorkerInfo {
    WorkerInfo {
        id: format!("id-{host}"),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: reasons.is_empty(),
        ineligible_reasons: reasons.iter().map(|r| (*r).to_owned()).collect(),
        availability: Availability::Ready,
        total: ResourceRequest { nano_cpus: 4_000_000_000, memory_bytes: 8 << 30 },
        reserved: None,
        observed_at_ms: 0,
        labels: Vec::new(),
        gpus: Default::default(),
        host: None,
        availability_reason: None,
        disk: None,
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
    }
}

fn open(state: &std::path::Path, expected: &[&str], workers: Vec<WorkerInfo>) -> Arc<Coordinator> {
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(Scripted { inner: Arc::new(FakeBackend::new(clock.clone())), workers: Mutex::new(workers) });
    let mut config = DevqConfig::default();
    config.server.state_dir = state.to_path_buf();
    config.pool.expected_workers = expected.iter().map(|s| (*s).to_owned()).collect();
    config.pool.restore_label = true;
    config.pool.label_drift_grace_seconds = 0;
    Coordinator::open(config, None, backend, clock).unwrap()
}

fn entries(state: &std::path::Path) -> Vec<Entry> {
    audit::since(&store::open_reader(&state.join("journal.sqlite")).unwrap(), 0).unwrap()
}

#[tokio::test]
async fn opening_the_coordinator_records_a_start_and_a_stop_is_recorded_with_its_signal() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let first = open(&state, &[], Vec::new());
    first.record_stop("SIGTERM");
    drop(first);
    let second = open(&state, &[], Vec::new());
    let all = entries(&state);
    assert_eq!(kinds(&all), ["start", "stop", "start"]);
    assert_eq!(all[1].detail["signal"], "SIGTERM");
    assert_eq!(all[2].detail["previous_stop"], "clean");
    assert_eq!(all[2].detail["pool"], DevqConfig::default().pool.name);
    drop(second);
}

#[tokio::test]
async fn a_label_the_coordinator_puts_back_is_in_the_audit_with_the_node_and_the_label() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let coordinator = open(&state, &["HIGARA"], vec![worker("HIGARA", &[NO_LABEL])]);
    coordinator.reconcile().await.unwrap();
    let restored: Vec<Entry> = entries(&state).into_iter().filter(|e| e.kind == "label_restore").collect();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].actor, "coordinator");
    assert_eq!(restored[0].subject, "HIGARA");
    assert_eq!(restored[0].detail["label"], DevqConfig::default().pool.node_label);
}

#[tokio::test]
async fn a_node_leaving_and_coming_back_are_both_in_the_audit() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(Scripted { inner: Arc::new(FakeBackend::new(clock.clone())), workers: Mutex::new(vec![worker("MARS", &[])]) });
    let mut config = DevqConfig::default();
    config.server.state_dir = state.clone();
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    coordinator.reconcile().await.unwrap();
    *backend.workers.lock().unwrap() = vec![worker("MARS", &[NO_LABEL])];
    coordinator.reconcile().await.unwrap();
    *backend.workers.lock().unwrap() = vec![worker("MARS", &[])];
    coordinator.reconcile().await.unwrap();
    let moves: Vec<String> = entries(&state).into_iter().filter(|e| e.kind.starts_with("node_")).map(|e| format!("{} {}", e.kind, e.subject)).collect();
    assert_eq!(moves, ["node_out MARS", "node_back MARS"]);
}

#[test]
fn a_node_remove_by_hand_is_in_the_audit_with_who_ran_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    std::fs::create_dir_all(&config.server.state_dir).unwrap();
    let db = store::open(&config.server.state_dir.join("journal.sqlite"), &config.pool.name).unwrap();
    busfactory_devq::roster::set(&db, 42_000, "MARS", busfactory_devq::roster::Standing::Out, "retired", "rom").unwrap();
    let all = entries(&config.server.state_dir);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].kind, "node_remove");
    assert_eq!(all[0].subject, "MARS");
    assert_eq!(all[0].at_ms, 42_000);
    assert_eq!(all[0].actor, "rom");
    assert_eq!(all[0].detail["why"], "retired");
}

#[test]
fn audit_is_a_devq_action_with_since_and_json() {
    use busfactory_devq::cli::{Action, DevqCli};
    use clap::Parser;
    let cli = DevqCli::try_parse_from(["devq", "audit", "--since", "1h"]).unwrap();
    match cli.action {
        Some(Action::Audit { since }) => assert_eq!(since, "1h"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn audit_since_turns_a_duration_into_a_floor_in_milliseconds() {
    assert_eq!(busfactory_devq::commands::audit_floor_ms("1h", 10_000_000).unwrap(), 10_000_000 - 3_600_000);
    assert_eq!(busfactory_devq::commands::audit_floor_ms("30m", 10_000_000).unwrap(), 10_000_000 - 1_800_000);
    assert_eq!(busfactory_devq::commands::audit_floor_ms("2h", 100).unwrap(), 0);
    assert!(busfactory_devq::commands::audit_floor_ms("soon", 10).is_err());
}

#[test]
fn the_audit_lines_name_time_actor_kind_subject_and_detail() {
    let entry = Entry { at_ms: 1_766_430_653_000, actor: "coordinator".into(), kind: "label_restore".into(), subject: "HIGARA".into(), detail: json!({"label": "devq.enabled"}) };
    assert_eq!(
        busfactory_devq::commands::audit_line(&entry),
        "2025-12-22T19:10:53Z  coordinator  label_restore  HIGARA  {\"label\":\"devq.enabled\"}"
    );
}
