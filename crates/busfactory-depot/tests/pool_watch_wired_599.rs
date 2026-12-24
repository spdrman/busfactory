use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::nodes::remove_from_config;
use busfactory_depot_core::backend::{Backend, BackendError, ServiceObservation, ServiceSpec, FleetObservation};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::report::LogChunk;
use busfactory_depot_core::{Arch, Availability, Platform, ResourceRequest, WorkerInfo};

const NO_LABEL: &str = "no node label depot.enabled=true";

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

    async fn snapshot(&self) -> Result<FleetObservation, BackendError> {
        let workers = self.workers.lock().unwrap().clone();
        Ok(FleetObservation { workers, services: self.inner.list_owned().await? })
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

fn worker(host: &str, availability: Availability, reasons: &[&str]) -> WorkerInfo {
    WorkerInfo {
        id: format!("id-{host}"),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: reasons.is_empty(),
        ineligible_reasons: reasons.iter().map(|r| (*r).to_owned()).collect(),
        availability,
        total: ResourceRequest { nano_cpus: 4_000_000_000, memory_bytes: 8 << 30 },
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
        hosts_coordinator: false,
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    scripted: Arc<Scripted>,
    coordinator: Arc<Coordinator>,
}

fn rig(expected: &[&str], restore: bool, workers: Vec<WorkerInfo>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let scripted = Arc::new(Scripted { inner: Arc::new(FakeBackend::new(clock.clone())), workers: Mutex::new(workers), restored: Mutex::default(), dropped: Mutex::default() });
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.pool.expected_workers = expected.iter().map(|s| (*s).to_owned()).collect();
    config.pool.restore_label = restore;
    config.pool.label_drift_grace_seconds = 0;
    let coordinator = Coordinator::open(config, None, scripted.clone(), clock).unwrap();
    Rig { _dir: dir, scripted, coordinator }
}

async fn take_out(rig: &Rig, host: &str) {
    let operator = busfactory_depot::auth::Principal { name: "rom".into(), operator: true };
    let change = busfactory_depot::roster::NodeChange { standing: busfactory_depot::roster::Standing::Out, why: "test".into() };
    rig.coordinator.set_node(&operator, host, &change).await.unwrap();
    rig.scripted.restored.lock().unwrap().clear();
}

#[tokio::test]
async fn adding_a_control_node_to_the_roster_is_refused_by_role_and_by_hosting_the_coordinator() {
    let operator = busfactory_depot::auth::Principal { name: "rom".into(), operator: true };
    let add = busfactory_depot::roster::NodeChange { standing: busfactory_depot::roster::Standing::In, why: "test".into() };
    let mut hosting = worker("HIGARA", Availability::Ready, &[]);
    hosting.hosts_coordinator = true;
    let rig = rig(&[], true, vec![hosting, worker("MARS", Availability::Ready, &[])]);
    let refused = rig.coordinator.set_node(&operator, "HIGARA", &add).await.unwrap_err();
    assert!(refused.message.contains("control node"), "{}", refused.message);
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
    rig.coordinator.set_node(&operator, "MARS", &add).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::parse("[nodes.NAS]\nrole = \"control\"\n").unwrap();
    config.server.state_dir = dir.path().join("state");
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let by_role = Coordinator::open(config, None, backend, clock).unwrap();
    assert!(by_role.set_node(&operator, "nas", &add).await.is_err());
}

#[tokio::test]
async fn the_workers_answer_says_which_expected_nodes_are_out_and_why() {
    let rig = rig(&["HIGARA", "MARS"], false, vec![worker("HIGARA", Availability::Ready, &[NO_LABEL]), worker("MARS", Availability::Ready, &[])]);
    let answer = rig.coordinator.workers().await;
    assert_eq!(answer.degraded.len(), 1);
    assert_eq!(answer.degraded[0].hostname, "HIGARA");
    assert_eq!(answer.degraded[0].why, [NO_LABEL]);
}

#[tokio::test]
async fn a_pool_with_every_expected_node_reports_nothing_degraded() {
    let rig = rig(&["MARS"], false, vec![worker("MARS", Availability::Ready, &[])]);
    assert!(rig.coordinator.workers().await.degraded.is_empty());
}

#[tokio::test]
async fn with_restore_on_a_lost_label_is_put_back_and_only_for_that_node() {
    let rig = rig(
        &["HIGARA", "MARS", "NAS"],
        true,
        vec![worker("HIGARA", Availability::Ready, &[NO_LABEL]), worker("MARS", Availability::Draining, &[NO_LABEL]), worker("NAS", Availability::Ready, &[]), worker("OTHER", Availability::Ready, &[NO_LABEL])],
    );
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.scripted.restored.lock().unwrap(), ["HIGARA"]);
}

#[tokio::test]
async fn the_label_is_never_put_back_on_the_coordinators_node_664() {
    let mut coordinator_node = worker("HIGARA", Availability::Ready, &[NO_LABEL]);
    coordinator_node.hosts_coordinator = true;
    let rig = rig(&["HIGARA", "MARS"], true, vec![coordinator_node, worker("MARS", Availability::Ready, &[NO_LABEL])]);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.scripted.restored.lock().unwrap(), ["MARS"]);
}

#[tokio::test]
async fn a_label_found_on_the_coordinators_node_is_taken_off_and_a_worker_keeps_its_own_664() {
    let mut coordinator_node = worker("HIGARA", Availability::Ready, &["pool.manager_takes_jobs is false and the coordinator runs here"]);
    coordinator_node.hosts_coordinator = true;
    let rig = rig(&["MARS"], true, vec![coordinator_node, worker("MARS", Availability::Ready, &[])]);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.scripted.dropped.lock().unwrap(), ["HIGARA"]);
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn with_restore_off_the_label_is_never_touched() {
    let rig = rig(&["HIGARA"], false, vec![worker("HIGARA", Availability::Ready, &[NO_LABEL])]);
    rig.coordinator.reconcile().await.unwrap();
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_node_taken_out_of_the_expected_list_is_not_restored() {
    let rig = rig(&["MARS"], true, vec![worker("HIGARA", Availability::Ready, &[NO_LABEL]), worker("MARS", Availability::Ready, &[])]);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_node_removed_on_purpose_stays_unrestored_and_is_not_reported_degraded_even_with_the_old_config() {
    let rig = rig(&["HIGARA", "MARS"], true, vec![worker("HIGARA", Availability::Ready, &[NO_LABEL]), worker("MARS", Availability::Ready, &[])]);
    take_out(&rig, "HIGARA").await;
    rig.coordinator.reconcile().await.unwrap();
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
    assert!(rig.coordinator.workers().await.degraded.is_empty());
}

#[tokio::test]
async fn a_removed_node_that_gets_its_label_back_by_hand_stays_out_in_the_roster() {
    let rig = rig(&["HIGARA"], true, vec![worker("HIGARA", Availability::Ready, &[])]);
    take_out(&rig, "HIGARA").await;
    rig.coordinator.reconcile().await.unwrap();
    let members = rig.coordinator.roster().unwrap();
    assert_eq!(members[0].standing, busfactory_depot::roster::Standing::Out);
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[test]
fn node_remove_keeps_the_comments_of_the_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "# the pool\n[pool]\nexpected_workers = [\"HIGARA\", \"MARS\"] # both\n\n# limits\n[limits]\nretention_days = 3\n").unwrap();
    assert!(remove_from_config(&path, "MARS").unwrap());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# the pool") && text.contains("# limits") && text.contains("# both"), "{text}");
    assert!(!text.contains("MARS"));
}

#[test]
fn node_remove_is_a_depot_action_with_a_name() {
    use busfactory_depot::cli::{Action, DepotCli, NodeAction};
    use clap::Parser;
    let cli = DepotCli::try_parse_from(["depot", "node", "remove", "MARS"]).unwrap();
    match cli.action {
        Some(Action::Node(NodeAction::Remove { name, .. })) => assert_eq!(name, "MARS"),
        other => panic!("{other:?}"),
    }
    assert!(DepotCli::try_parse_from(["depot", "node", "remove"]).is_err());
}

#[test]
fn node_remove_edits_the_config_file_and_says_whether_it_changed_anything() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[pool]\nexpected_workers = [\"HIGARA\", \"MARS\"]\n").unwrap();
    assert!(remove_from_config(&path, "MARS").unwrap());
    let parsed = DepotConfig::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(parsed.pool.expected_workers, ["HIGARA"]);
    assert!(!remove_from_config(&path, "MARS").unwrap());
}

#[test]
fn node_remove_on_a_missing_file_changes_nothing_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("none.toml");
    assert!(!remove_from_config(&path, "MARS").unwrap());
    assert!(!path.exists());
}
