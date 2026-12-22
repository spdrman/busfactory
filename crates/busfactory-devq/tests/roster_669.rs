use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_devq::audit;
use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::roster::{Member, NodeChange, Standing};
use busfactory_devq_core::backend::{Backend, BackendError, ServiceObservation, ServiceSpec, Snapshot};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::report::LogChunk;
use busfactory_devq_core::{Arch, Availability, Platform, ResourceRequest, WorkerInfo};

const NO_LABEL: &str = "no node label devq.enabled=true";
const GRACE_S: u64 = 600;

fn names(members: &[Member], standing: Standing) -> Vec<String> {
    members.iter().filter(|m| m.standing == standing).map(|m| m.hostname.clone()).collect()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn operator() -> Principal {
    Principal { name: "rom".into(), operator: true }
}

#[test]
fn node_add_and_maintain_are_devq_actions_with_a_name_and_a_reason() {
    use busfactory_devq::cli::{Action, DevqCli, NodeAction};
    use clap::Parser;
    let cli = DevqCli::try_parse_from(["devq", "node", "maintain", "MARS", "--why", "disk swap"]).unwrap();
    match cli.action {
        Some(Action::Node(NodeAction::Maintain { name, why })) => assert_eq!((name.as_str(), why.as_str()), ("MARS", "disk swap")),
        other => panic!("{other:?}"),
    }
    let cli = DevqCli::try_parse_from(["devq", "node", "add", "MARS"]).unwrap();
    match cli.action {
        Some(Action::Node(NodeAction::Add { name, why })) => assert_eq!((name.as_str(), why.as_str()), ("MARS", "by hand")),
        other => panic!("{other:?}"),
    }
}

struct Scripted {
    inner: Arc<FakeBackend>,
    workers: Mutex<Vec<WorkerInfo>>,
    restored: Mutex<Vec<String>>,
    dropped: Mutex<Vec<String>>,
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
    async fn restore_node_label(&self, hostname: &str) -> Result<(), BackendError> {
        self.restored.lock().unwrap().push(hostname.to_owned());
        Ok(())
    }
    async fn drop_node_label(&self, hostname: &str) -> Result<(), BackendError> {
        self.dropped.lock().unwrap().push(hostname.to_owned());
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

struct Rig {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<Scripted>,
    coordinator: Arc<Coordinator>,
}

impl Rig {
    fn state(&self) -> std::path::PathBuf {
        self.dir.path().join("state")
    }

    fn set_workers(&self, workers: Vec<WorkerInfo>) {
        *self.backend.workers.lock().unwrap() = workers;
    }

    fn drift_entries(&self) -> Vec<audit::Entry> {
        self.coordinator.audit_since(0).unwrap().into_iter().filter(|e| e.kind == "label_drift").collect()
    }
}

fn rig(expected: &[&str], grace_s: u64, workers: Vec<WorkerInfo>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(Scripted {
        inner: Arc::new(FakeBackend::new(clock.clone())),
        workers: Mutex::new(workers),
        restored: Mutex::default(),
        dropped: Mutex::default(),
    });
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.pool.expected_workers = strings(expected);
    config.pool.restore_label = true;
    config.pool.label_drift_grace_seconds = grace_s;
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Rig { dir, clock, backend, coordinator }
}

fn standing_of(rig: &Rig, host: &str) -> Standing {
    rig.coordinator.roster().unwrap().into_iter().find(|m| m.hostname.eq_ignore_ascii_case(host)).unwrap().standing
}

async fn put(rig: &Rig, host: &str, standing: Standing) {
    rig.coordinator.set_node(&operator(), host, &NodeChange { standing, why: "test".into() }).await.unwrap();
    rig.backend.restored.lock().unwrap().clear();
    rig.backend.dropped.lock().unwrap().clear();
}

#[tokio::test]
async fn the_first_start_seeds_the_roster_from_expected_workers() {
    let rig = rig(&["HIGARA", "MARS"], GRACE_S, Vec::new());
    assert_eq!(names(&rig.coordinator.roster().unwrap(), Standing::In), ["HIGARA", "MARS"]);
}

#[tokio::test]
async fn a_restart_with_a_different_config_list_does_not_change_the_roster() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let open = |expected: &[&str]| {
        let clock = Arc::new(FakeClock::at(1_000_000));
        let mut config = DevqConfig::default();
        config.server.state_dir = state.clone();
        config.pool.expected_workers = strings(expected);
        Coordinator::open(config, None, Arc::new(FakeBackend::new(clock.clone())), clock).unwrap()
    };
    drop(open(&["HIGARA", "MARS"]));
    drop(open(&["MARS"]));
    let members = open(&["MARS"]).roster().unwrap();
    assert_eq!(names(&members, Standing::In), ["HIGARA", "MARS"]);
}

#[tokio::test]
async fn a_lost_label_on_a_wanted_node_is_reported_at_once_but_only_put_back_after_the_grace() {
    let rig = rig(&["HIGARA"], GRACE_S, vec![worker("HIGARA", &[NO_LABEL])]);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
    let drift = rig.drift_entries();
    assert_eq!(drift.len(), 1);
    assert_eq!(drift[0].subject, "HIGARA");
    let command = drift[0].detail["command"].as_str().unwrap();
    assert!(command.contains("node maintain HIGARA") && command.contains("node add HIGARA"), "{command}");
    rig.clock.advance(GRACE_S * 1000 - 1);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
    rig.clock.advance(2);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["HIGARA"]);
    assert_eq!(rig.drift_entries().len(), 1);
}

#[tokio::test]
async fn a_label_that_comes_back_by_hand_inside_the_grace_ends_the_drift() {
    let rig = rig(&["HIGARA"], GRACE_S, vec![worker("HIGARA", &[NO_LABEL])]);
    rig.coordinator.reconcile().await.unwrap();
    rig.set_workers(vec![worker("HIGARA", &[])]);
    rig.clock.advance(GRACE_S * 1000 * 2);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_node_in_maintenance_is_not_restored_even_after_the_grace() {
    let rig = rig(&["HIGARA", "MARS"], 0, vec![worker("HIGARA", &[NO_LABEL]), worker("MARS", &[])]);
    put(&rig, "HIGARA", Standing::Maintenance).await;
    rig.coordinator.reconcile().await.unwrap();
    rig.clock.advance(3_600_000);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
    assert!(rig.coordinator.workers().await.degraded.is_empty());
    assert_eq!(standing_of(&rig, "HIGARA"), Standing::Maintenance);
}

#[tokio::test]
async fn a_label_on_a_node_the_roster_has_out_is_reported_and_dropped_only_after_the_grace() {
    let rig = rig(&["MARS"], GRACE_S, vec![worker("MARS", &[]), worker("HIGARA", &[])]);
    put(&rig, "HIGARA", Standing::Out).await;
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.dropped.lock().unwrap().is_empty());
    let drift = rig.drift_entries();
    assert_eq!(drift.len(), 1);
    assert!(drift[0].detail["command"].as_str().unwrap().contains("node add HIGARA"));
    rig.clock.advance(GRACE_S * 1000 + 1);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.backend.dropped.lock().unwrap(), ["HIGARA"]);
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn with_restore_off_a_drift_is_reported_but_never_applied() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(Scripted {
        inner: Arc::new(FakeBackend::new(clock.clone())),
        workers: Mutex::new(vec![worker("HIGARA", &[NO_LABEL])]),
        restored: Mutex::default(),
        dropped: Mutex::default(),
    });
    let mut config = DevqConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.pool.expected_workers = strings(&["HIGARA"]);
    config.pool.label_drift_grace_seconds = 0;
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    coordinator.reconcile().await.unwrap();
    clock.advance(3_600_000);
    coordinator.reconcile().await.unwrap();
    assert!(backend.restored.lock().unwrap().is_empty());
    assert!(coordinator.audit_since(0).unwrap().iter().any(|e| e.kind == "label_drift"));
}

#[tokio::test]
async fn a_node_change_writes_the_roster_the_audit_under_the_operator_and_the_label() {
    let rig = rig(&["MARS"], GRACE_S, vec![worker("MARS", &[]), worker("HIGARA", &[])]);
    let change = |standing| NodeChange { standing, why: "disk swap".into() };
    rig.coordinator.set_node(&operator(), "HIGARA", &change(Standing::Maintenance)).await.unwrap();
    assert_eq!(*rig.backend.dropped.lock().unwrap(), ["HIGARA"]);
    let member = rig.coordinator.roster().unwrap().into_iter().find(|m| m.hostname == "HIGARA").unwrap();
    assert_eq!((member.standing, member.why.as_str(), member.actor.as_str()), (Standing::Maintenance, "disk swap", "rom"));
    rig.coordinator.set_node(&operator(), "HIGARA", &change(Standing::In)).await.unwrap();
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["HIGARA"]);
    let trail: Vec<String> = rig.coordinator.audit_since(0).unwrap().into_iter().filter(|e| e.kind.starts_with("node_a") || e.kind.starts_with("node_m")).map(|e| format!("{} {} {}", e.actor, e.kind, e.subject)).collect();
    assert_eq!(trail, ["rom node_maintain HIGARA", "rom node_add HIGARA"]);
}

#[tokio::test]
async fn only_an_operator_changes_a_node_and_the_name_must_be_a_host_name() {
    let rig = rig(&["MARS"], GRACE_S, vec![worker("MARS", &[])]);
    let change = NodeChange { standing: Standing::Out, why: "x".into() };
    let guest = Principal { name: "alice".into(), operator: false };
    assert!(rig.coordinator.set_node(&guest, "MARS", &change).await.is_err());
    assert!(rig.coordinator.set_node(&operator(), "MARS; rm", &change).await.is_err());
    assert_eq!(standing_of(&rig, "MARS"), Standing::In);
    assert!(rig.backend.dropped.lock().unwrap().is_empty());
}
