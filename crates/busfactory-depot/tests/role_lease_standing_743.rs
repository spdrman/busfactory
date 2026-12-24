use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::role_lease::RoleLeaseChange;
use busfactory_depot::roster::{NodeChange, RoleChange, Standing};
use busfactory_depot_core::backend::{
    Backend, BackendError, BackendErrorKind, ServiceObservation, ServiceSpec, FleetObservation,
};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::report::LogChunk;
use busfactory_depot_core::WorkerInfo;
use tokio::sync::Notify;

const START_MS: u64 = 1_000_000;
const TEN_MIN_MS: u64 = 600_000;

struct Labels {
    inner: Arc<FakeBackend>,
    restored: Mutex<Vec<String>>,
    dropped: Mutex<Vec<String>>,
    unreachable: Mutex<bool>,
    gate: Mutex<Option<Arc<Notify>>>,
}

impl Labels {
    async fn reach(&self) -> Result<(), BackendError> {
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        if *self.unreachable.lock().unwrap() {
            return Err(BackendError::new(
                BackendErrorKind::Unavailable,
                "the node cannot be reached",
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl Backend for Labels {
    async fn health(&self) -> Result<String, BackendError> {
        self.inner.health().await
    }
    async fn workers(&self) -> Result<Vec<WorkerInfo>, BackendError> {
        Ok(Vec::new())
    }
    async fn snapshot(&self) -> Result<FleetObservation, BackendError> {
        Ok(FleetObservation {
            workers: Vec::new(),
            services: self.inner.list_owned().await?,
        })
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
        self.reach().await?;
        self.restored.lock().unwrap().push(hostname.to_owned());
        Ok(())
    }
    async fn drop_node_label(&self, hostname: &str) -> Result<(), BackendError> {
        self.reach().await?;
        self.dropped.lock().unwrap().push(hostname.to_owned());
        Ok(())
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    state: std::path::PathBuf,
    clock: Arc<FakeClock>,
    backend: Arc<Labels>,
    coordinator: Arc<Coordinator>,
}

fn open(state: &std::path::Path, clock: &Arc<FakeClock>) -> (Arc<Labels>, Arc<Coordinator>) {
    let mut config = DepotConfig::default();
    config.server.state_dir = state.to_path_buf();
    config.pool.expected_workers = vec!["colima".into(), "MARS".into()];
    let backend = Arc::new(Labels {
        inner: Arc::new(FakeBackend::new(clock.clone())),
        restored: Mutex::default(),
        dropped: Mutex::default(),
        unreachable: Mutex::default(),
        gate: Mutex::default(),
    });
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    (backend, coordinator)
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let clock = Arc::new(FakeClock::at(START_MS));
    let (backend, coordinator) = open(&state, &clock);
    Rig {
        _dir: dir,
        state,
        clock,
        backend,
        coordinator,
    }
}

fn operator() -> Principal {
    Principal {
        name: "rom".into(),
        operator: true,
    }
}

fn lease(role: Role) -> RoleLeaseChange {
    RoleLeaseChange {
        role,
        why: "benchmark turn".into(),
        for_seconds: 600,
    }
}

fn standing(c: &Coordinator, host: &str) -> Standing {
    c.roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname.eq_ignore_ascii_case(host))
        .unwrap()
        .standing
}

fn role(c: &Coordinator, host: &str) -> Option<Role> {
    c.roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname.eq_ignore_ascii_case(host))
        .and_then(|m| m.role)
}

async fn put(c: &Coordinator, host: &str, standing: Standing) {
    c.set_node(
        &operator(),
        host,
        &NodeChange {
            standing,
            why: "by hand".into(),
        },
    )
    .await
    .unwrap();
}

async fn set_role(c: &Coordinator, host: &str, role: Role) {
    c.set_role(
        &operator(),
        host,
        &RoleChange {
            role,
            why: "by hand".into(),
        },
    )
    .await
    .unwrap();
}

async fn lease_it(c: &Coordinator, host: &str, role: Role) {
    c.lease_role(&operator(), host, &lease(role)).await.unwrap();
}

async fn run_out(rig: &Rig) {
    rig.clock.advance(TEN_MIN_MS);
    rig.coordinator.reconcile().await.unwrap();
}

fn forget_labels(rig: &Rig) {
    rig.backend.restored.lock().unwrap().clear();
    rig.backend.dropped.lock().unwrap().clear();
}

#[tokio::test]
async fn a_control_lease_on_a_node_in_the_pool_puts_it_back_in_with_its_label_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    forget_labels(&rig);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::In);
    assert_eq!(role(&rig.coordinator, "colima"), None);
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn a_renewal_keeps_the_first_remembered_standing_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    rig.clock.advance(300_000);
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    rig.clock.advance(TEN_MIN_MS);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::In);
}

#[tokio::test]
async fn a_node_that_was_out_before_the_lease_stays_out_after_it_743() {
    let rig = rig();
    put(&rig.coordinator, "colima", Standing::Out).await;
    lease_it(&rig.coordinator, "colima", Role::Worker).await;
    forget_labels(&rig);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_node_in_maintenance_before_a_control_lease_is_in_maintenance_after_it_743() {
    let rig = rig();
    put(&rig.coordinator, "colima", Standing::Maintenance).await;
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    forget_labels(&rig);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Maintenance);
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_node_remove_by_hand_during_the_lease_wins_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    put(&rig.coordinator, "colima", Standing::Out).await;
    forget_labels(&rig);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_pause_by_hand_during_the_lease_wins_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Worker).await;
    put(&rig.coordinator, "colima", Standing::Maintenance).await;
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Maintenance);
}

#[tokio::test]
async fn a_node_add_by_hand_after_a_role_change_during_the_lease_wins_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    set_role(&rig.coordinator, "colima", Role::Worker).await;
    put(&rig.coordinator, "colima", Standing::In).await;
    forget_labels(&rig);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::In);
    assert_eq!(role(&rig.coordinator, "colima"), Some(Role::Worker));
    assert!(rig.backend.dropped.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_role_set_by_hand_during_the_lease_keeps_the_node_where_the_person_left_it_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    set_role(&rig.coordinator, "colima", Role::Control).await;
    forget_labels(&rig);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    assert_eq!(role(&rig.coordinator, "colima"), Some(Role::Control));
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_worker_lease_on_a_control_node_puts_back_control_and_out_743() {
    let rig = rig();
    set_role(&rig.coordinator, "colima", Role::Control).await;
    lease_it(&rig.coordinator, "colima", Role::Worker).await;
    forget_labels(&rig);
    run_out(&rig).await;
    assert_eq!(role(&rig.coordinator, "colima"), Some(Role::Control));
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_remembered_standing_survives_a_restart_in_the_middle_of_the_lease_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    drop(rig.coordinator);
    rig.clock.advance(300_000);
    let (backend, second) = open(&rig.state, &rig.clock);
    assert_eq!(standing(&second, "colima"), Standing::Out);
    rig.clock.advance(300_000);
    second.reconcile().await.unwrap();
    assert_eq!(standing(&second, "colima"), Standing::In);
    assert_eq!(*backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn a_lease_that_ran_out_during_a_restart_puts_the_node_back_in_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    drop(rig.coordinator);
    rig.clock.advance(TEN_MIN_MS + 1);
    let (backend, second) = open(&rig.state, &rig.clock);
    assert_eq!(standing(&second, "colima"), Standing::In);
    second.reconcile().await.unwrap();
    assert_eq!(*backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn a_node_that_cannot_be_reached_when_the_lease_ends_is_retried_until_its_label_is_back_743()
{
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    forget_labels(&rig);
    *rig.backend.unreachable.lock().unwrap() = true;
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::In);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
    *rig.backend.unreachable.lock().unwrap() = false;
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["colima"]);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn the_retry_goes_on_after_a_restart_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    *rig.backend.unreachable.lock().unwrap() = true;
    run_out(&rig).await;
    drop(rig.coordinator);
    let (backend, second) = open(&rig.state, &rig.clock);
    *backend.unreachable.lock().unwrap() = true;
    second.reconcile().await.unwrap();
    assert!(backend.restored.lock().unwrap().is_empty());
    second.reconcile().await.unwrap();
    assert_eq!(standing(&second, "colima"), Standing::In);
    *backend.unreachable.lock().unwrap() = false;
    second.reconcile().await.unwrap();
    assert_eq!(*backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn a_node_added_by_hand_while_its_label_is_still_being_retried_wins_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    *rig.backend.unreachable.lock().unwrap() = true;
    run_out(&rig).await;
    *rig.backend.unreachable.lock().unwrap() = false;
    put(&rig.coordinator, "colima", Standing::Out).await;
    forget_labels(&rig);
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

async fn a_moment() {
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_coordinator_that_dies_while_it_sets_the_label_still_has_the_lease_743() {
    let rig = rig();
    *rig.backend.gate.lock().unwrap() = Some(Arc::new(Notify::new()));
    let coordinator = rig.coordinator.clone();
    let asking = tokio::spawn(async move {
        coordinator
            .lease_role(&operator(), "colima", &lease(Role::Control))
            .await
    });
    a_moment().await;
    asking.abort();
    let _ = asking.await;
    drop(rig.coordinator);
    let (backend, second) = open(&rig.state, &rig.clock);
    assert_eq!(standing(&second, "colima"), Standing::Out);
    rig.clock.advance(TEN_MIN_MS);
    second.reconcile().await.unwrap();
    assert_eq!(standing(&second, "colima"), Standing::In);
    assert_eq!(role(&second, "colima"), None);
    assert_eq!(*backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn an_end_that_breaks_off_half_way_is_done_whole_on_the_next_pass_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    forget_labels(&rig);
    let journal = rusqlite::Connection::open(rig.state.join("journal.sqlite")).unwrap();
    journal
        .execute_batch(
            "CREATE TRIGGER broken BEFORE INSERT ON audit WHEN NEW.kind = 'role_lease_end'
             BEGIN SELECT RAISE(ABORT, 'broken off'); END",
        )
        .unwrap();
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    journal.execute_batch("DROP TRIGGER broken").unwrap();
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::In);
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn a_second_lease_keeps_the_label_the_first_one_still_owes_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    *rig.backend.unreachable.lock().unwrap() = true;
    run_out(&rig).await;
    lease_it(&rig.coordinator, "colima", Role::Worker).await;
    *rig.backend.unreachable.lock().unwrap() = false;
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["colima"]);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::In);
    assert_eq!(role(&rig.coordinator, "colima"), None);
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["colima"]);
}

#[tokio::test]
async fn a_worker_role_by_hand_keeps_the_label_a_lease_still_owes_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    *rig.backend.unreachable.lock().unwrap() = true;
    run_out(&rig).await;
    set_role(&rig.coordinator, "colima", Role::Worker).await;
    *rig.backend.unreachable.lock().unwrap() = false;
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["colima"]);
    assert_eq!(role(&rig.coordinator, "colima"), Some(Role::Worker));
}

#[tokio::test]
async fn a_lease_taken_while_the_last_ones_label_is_being_set_is_not_lost_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    let gate = Arc::new(Notify::new());
    *rig.backend.gate.lock().unwrap() = Some(gate.clone());
    rig.clock.advance(TEN_MIN_MS);
    let first = rig.coordinator.clone();
    let pass = tokio::spawn(async move { first.reconcile().await });
    a_moment().await;
    *rig.backend.gate.lock().unwrap() = None;
    let second = rig.coordinator.clone();
    let asking = tokio::spawn(async move {
        second
            .lease_role(&operator(), "colima", &lease(Role::Control))
            .await
    });
    a_moment().await;
    gate.notify_one();
    pass.await.unwrap().unwrap();
    asking.await.unwrap().unwrap();
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::Out);
    run_out(&rig).await;
    assert_eq!(standing(&rig.coordinator, "colima"), Standing::In);
    assert_eq!(role(&rig.coordinator, "colima"), None);
}

#[tokio::test]
async fn a_clock_that_jumps_back_does_not_stretch_the_lease_743() {
    let rig = rig();
    lease_it(&rig.coordinator, "colima", Role::Control).await;
    drop(rig.coordinator);
    let early = Arc::new(FakeClock::at(START_MS - 900_000));
    let (_backend, second) = open(&rig.state, &early);
    early.advance(TEN_MIN_MS - 1);
    second.reconcile().await.unwrap();
    assert_eq!(standing(&second, "colima"), Standing::Out);
    early.advance(1);
    second.reconcile().await.unwrap();
    assert_eq!(standing(&second, "colima"), Standing::In);
}

#[tokio::test]
async fn a_role_that_came_from_the_config_file_is_not_written_into_the_roster_743() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(START_MS));
    let mut config = DepotConfig::parse("[nodes.colima]\nrole = \"control\"\n").unwrap();
    config.server.state_dir = dir.path().join("state");
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    lease_it(&coordinator, "colima", Role::Worker).await;
    clock.advance(TEN_MIN_MS);
    coordinator.reconcile().await.unwrap();
    assert_eq!(role(&coordinator, "colima"), None);
    let in_force = coordinator
        .config()
        .node_roles()
        .find(|(node, _)| *node == "colima")
        .map(|(_, role)| role);
    assert_eq!(in_force, Some(Role::Control));
}
