use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_devq::audit;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::roster::{self, Member, Standing};
use busfactory_devq::store;
use busfactory_devq_core::backend::{Backend, BackendError, ServiceObservation, ServiceSpec, Snapshot};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::report::LogChunk;
use busfactory_devq_core::{Arch, Availability, Platform, ResourceRequest, WorkerInfo};

const NO_LABEL: &str = "no node label devq.enabled=true";
const GRACE_S: u64 = 600;

fn journal() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let db = store::open(&dir.path().join("journal.sqlite"), "p").unwrap();
    (dir, db)
}

fn names(members: &[Member], standing: Standing) -> Vec<String> {
    members.iter().filter(|m| m.standing == standing).map(|m| m.hostname.clone()).collect()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn an_empty_roster_is_seeded_once_from_the_config_list() {
    let (_dir, db) = journal();
    assert!(roster::seed(&db, 1_000, &strings(&["HIGARA", "MARS"]), &[]).unwrap());
    let members = roster::all(&db).unwrap();
    assert_eq!(names(&members, Standing::In), ["HIGARA", "MARS"]);
    assert_eq!(members[0].at_ms, 1_000);
    assert!(!roster::seed(&db, 2_000, &strings(&["NAS"]), &[]).unwrap());
    assert_eq!(names(&roster::all(&db).unwrap(), Standing::In), ["HIGARA", "MARS"]);
}

#[test]
fn nodes_taken_out_before_the_roster_existed_are_seeded_as_out() {
    let (_dir, db) = journal();
    roster::seed(&db, 1_000, &strings(&["MARS"]), &strings(&["HIGARA"])).unwrap();
    let members = roster::all(&db).unwrap();
    assert_eq!(names(&members, Standing::Out), ["HIGARA"]);
    assert_eq!(names(&members, Standing::In), ["MARS"]);
}

#[test]
fn a_change_keeps_who_when_and_why_and_writes_an_audit_entry_of_the_matching_kind() {
    let (_dir, db) = journal();
    roster::seed(&db, 1_000, &strings(&["HIGARA", "MARS"]), &[]).unwrap();
    roster::set(&db, 5_000, "higara", Standing::Maintenance, "disk swap", "rom").unwrap();
    roster::set(&db, 6_000, "MARS", Standing::Out, "retired", "rom").unwrap();
    roster::set(&db, 7_000, "HIGARA", Standing::In, "back", "rom").unwrap();
    let members = roster::all(&db).unwrap();
    assert_eq!(members.len(), 2);
    let higara = members.iter().find(|m| m.hostname.eq_ignore_ascii_case("HIGARA")).unwrap();
    assert_eq!((higara.standing, higara.why.as_str(), higara.actor.as_str(), higara.at_ms), (Standing::In, "back", "rom", 7_000));
    let trail: Vec<(String, String, String)> = audit::since(&db, 0).unwrap().into_iter().map(|e| (e.kind, e.subject, e.actor)).collect();
    assert_eq!(
        trail,
        [
            ("node_maintain".to_owned(), "higara".to_owned(), "rom".to_owned()),
            ("node_remove".to_owned(), "MARS".to_owned(), "rom".to_owned()),
            ("node_add".to_owned(), "HIGARA".to_owned(), "rom".to_owned()),
        ]
    );
    let first = &audit::since(&db, 0).unwrap()[0];
    assert_eq!(first.detail["why"], "disk swap");
}

#[test]
fn the_config_list_after_the_first_start_is_only_reported_when_it_differs() {
    let (_dir, db) = journal();
    roster::seed(&db, 1_000, &strings(&["HIGARA", "MARS"]), &[]).unwrap();
    roster::set(&db, 2_000, "HIGARA", Standing::Out, "gone", "rom").unwrap();
    let members = roster::all(&db).unwrap();
    assert!(roster::config_differences(&members, &strings(&["MARS"])).is_empty());
    let differences = roster::config_differences(&members, &strings(&["HIGARA", "MARS"]));
    assert_eq!(differences.len(), 1);
    assert!(differences[0].contains("HIGARA") && differences[0].contains("out"), "{differences:?}");
    let added = roster::config_differences(&members, &strings(&["MARS", "NAS"]));
    assert_eq!(added.len(), 1);
    assert!(added[0].contains("NAS"), "{added:?}");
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

    fn journal(&self) -> rusqlite::Connection {
        store::open_reader(&self.state().join("journal.sqlite")).unwrap()
    }

    fn set_workers(&self, workers: Vec<WorkerInfo>) {
        *self.backend.workers.lock().unwrap() = workers;
    }

    fn drift_entries(&self) -> Vec<audit::Entry> {
        audit::since(&self.journal(), 0).unwrap().into_iter().filter(|e| e.kind == "label_drift").collect()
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
    roster::all(&rig.journal()).unwrap().into_iter().find(|m| m.hostname.eq_ignore_ascii_case(host)).unwrap().standing
}

#[tokio::test]
async fn the_first_start_seeds_the_roster_from_expected_workers() {
    let rig = rig(&["HIGARA", "MARS"], GRACE_S, Vec::new());
    assert_eq!(names(&roster::all(&rig.journal()).unwrap(), Standing::In), ["HIGARA", "MARS"]);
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
    let members = roster::all(&store::open_reader(&state.join("journal.sqlite")).unwrap()).unwrap();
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
    let db = store::open(&rig.state().join("journal.sqlite"), &DevqConfig::default().pool.name).unwrap();
    roster::set(&db, 1_000_000, "HIGARA", Standing::Maintenance, "disk swap", "rom").unwrap();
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
    let db = store::open(&rig.state().join("journal.sqlite"), &DevqConfig::default().pool.name).unwrap();
    roster::set(&db, 1_000_000, "HIGARA", Standing::Out, "retired", "rom").unwrap();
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
    let journal = store::open_reader(&dir.path().join("state").join("journal.sqlite")).unwrap();
    assert!(audit::since(&journal, 0).unwrap().iter().any(|e| e.kind == "label_drift"));
}
