use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::audit;
use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Member, RoleChange, Standing};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::driver::{
    Capabilities, Driver, DriverError, FleetObservation, Launch, LogPage, Observation,
};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{Arch, Availability, BusInfo, Platform, ResourceRequest};

const NO_LABEL: &str = "no bus label depot.enabled=true";
const GRACE_S: u64 = 600;

fn names(members: &[Member], standing: Standing) -> Vec<String> {
    members
        .iter()
        .filter(|m| m.standing == standing)
        .map(|m| m.hostname.clone())
        .collect()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn operator() -> Principal {
    Principal {
        name: "rom".into(),
        operator: true,
    }
}

#[test]
fn bus_check_in_and_yard_maintain_are_depot_actions_with_a_name_and_a_reason() {
    use busfactory_depot::cli::{Action, BusAction, DepotCli, YardAction};
    use clap::Parser;
    let cli = DepotCli::try_parse_from(["depot", "yard", "maintain", "MARS", "--why", "disk swap"])
        .unwrap();
    match cli.action {
        Some(Action::Yard(YardAction::Maintain { name, why, now })) => {
            assert_eq!(
                (name.as_str(), why.as_str(), now),
                ("MARS", "disk swap", false)
            )
        }
        other => panic!("{other:?}"),
    }
    let cli = DepotCli::try_parse_from(["depot", "bus", "check-in", "MARS"]).unwrap();
    match cli.action {
        Some(Action::Bus(BusAction::CheckIn { name, why })) => {
            assert_eq!((name.as_str(), why.as_str()), ("MARS", "by hand"))
        }
        other => panic!("{other:?}"),
    }
}

struct Scripted {
    inner: Arc<FakeDriver>,
    buses: Mutex<Vec<BusInfo>>,
    restored: Mutex<Vec<String>>,
    dropped: Mutex<Vec<String>>,
    roles: Mutex<Vec<(String, Role)>>,
    buses_fail: Mutex<bool>,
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
        tokio::task::yield_now().await;
        if *self.buses_fail.lock().unwrap() {
            return Err(DriverError::new(
                busfactory_depot_core::driver::DriverErrorKind::Unavailable,
                "the manager cannot be asked",
            ));
        }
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
    async fn gate_bus(&self, hostname: &str, open: bool) -> Result<(), DriverError> {
        let seen = if open { &self.restored } else { &self.dropped };
        seen.lock().unwrap().push(hostname.to_owned());
        Ok(())
    }
    fn set_bus_roles(&self, roles: Vec<(String, Role)>) {
        *self.roles.lock().unwrap() = roles;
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
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<Scripted>,
    coordinator: Arc<Coordinator>,
}

impl Rig {
    fn set_buses(&self, buses: Vec<BusInfo>) {
        *self.backend.buses.lock().unwrap() = buses;
    }

    fn drift_entries(&self) -> Vec<audit::Entry> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "label_drift")
            .collect()
    }
}

fn rig(expected: &[&str], grace_s: u64, buses: Vec<BusInfo>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(Scripted {
        inner: Arc::new(FakeDriver::new(clock.clone())),
        buses: Mutex::new(buses),
        restored: Mutex::default(),
        dropped: Mutex::default(),
        roles: Mutex::default(),
        buses_fail: Mutex::default(),
    });
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.fleet.expected_buses = strings(expected);
    config.fleet.restore_label = true;
    config.fleet.label_drift_grace_seconds = grace_s;
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Rig {
        _dir: dir,
        clock,
        backend,
        coordinator,
    }
}

fn standing_of(rig: &Rig, host: &str) -> Standing {
    rig.coordinator
        .roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname.eq_ignore_ascii_case(host))
        .unwrap()
        .standing
}

async fn put(rig: &Rig, host: &str, standing: Standing) {
    rig.coordinator
        .set_bus(
            &operator(),
            host,
            &BusChange {
                standing,
                why: "test".into(),
                now: false,
            },
        )
        .await
        .unwrap();
    rig.backend.restored.lock().unwrap().clear();
    rig.backend.dropped.lock().unwrap().clear();
}

#[tokio::test]
async fn the_first_start_seeds_the_roster_from_expected_buses() {
    let rig = rig(&["HIGARA", "MARS"], GRACE_S, Vec::new());
    assert_eq!(
        names(&rig.coordinator.roster().unwrap(), Standing::In),
        ["HIGARA", "MARS"]
    );
}

#[tokio::test]
async fn a_restart_with_a_different_config_list_does_not_change_the_roster() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let open = |expected: &[&str]| {
        let clock = Arc::new(FakeClock::at(1_000_000));
        let mut config = DepotConfig::default();
        config.server.state_dir = state.clone();
        config.fleet.expected_buses = strings(expected);
        Coordinator::open(
            config,
            None,
            Arc::new(FakeDriver::new(clock.clone())),
            clock,
        )
        .unwrap()
    };
    drop(open(&["HIGARA", "MARS"]));
    drop(open(&["MARS"]));
    let members = open(&["MARS"]).roster().unwrap();
    assert_eq!(names(&members, Standing::In), ["HIGARA", "MARS"]);
}

#[tokio::test]
async fn a_lost_label_on_a_wanted_bus_is_reported_at_once_but_only_put_back_after_the_grace() {
    let rig = rig(&["HIGARA"], GRACE_S, vec![bus("HIGARA", &[NO_LABEL])]);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
    let drift = rig.drift_entries();
    assert_eq!(drift.len(), 1);
    assert_eq!(drift[0].subject, "HIGARA");
    let command = drift[0].detail["command"].as_str().unwrap();
    assert!(
        command.contains("yard maintain HIGARA") && command.contains("bus check-in HIGARA"),
        "{command}"
    );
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
    let rig = rig(&["HIGARA"], GRACE_S, vec![bus("HIGARA", &[NO_LABEL])]);
    rig.coordinator.reconcile().await.unwrap();
    rig.set_buses(vec![bus("HIGARA", &[])]);
    rig.clock.advance(GRACE_S * 1000 * 2);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_bus_in_maintenance_is_not_restored_even_after_the_grace() {
    let rig = rig(
        &["HIGARA", "MARS"],
        0,
        vec![bus("HIGARA", &[NO_LABEL]), bus("MARS", &[])],
    );
    put(&rig, "HIGARA", Standing::Maintenance).await;
    rig.coordinator.reconcile().await.unwrap();
    rig.clock.advance(3_600_000);
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.restored.lock().unwrap().is_empty());
    assert!(rig.coordinator.buses().await.degraded.is_empty());
    assert_eq!(standing_of(&rig, "HIGARA"), Standing::Maintenance);
}

#[tokio::test]
async fn a_label_on_a_bus_the_roster_has_out_is_reported_and_dropped_only_after_the_grace() {
    let rig = rig(
        &["MARS"],
        GRACE_S,
        vec![bus("MARS", &[]), bus("HIGARA", &[])],
    );
    put(&rig, "HIGARA", Standing::Out).await;
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.backend.dropped.lock().unwrap().is_empty());
    let drift = rig.drift_entries();
    assert_eq!(drift.len(), 1);
    assert!(drift[0].detail["command"]
        .as_str()
        .unwrap()
        .contains("bus check-in HIGARA"));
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
        inner: Arc::new(FakeDriver::new(clock.clone())),
        buses: Mutex::new(vec![bus("HIGARA", &[NO_LABEL])]),
        restored: Mutex::default(),
        dropped: Mutex::default(),
        roles: Mutex::default(),
        buses_fail: Mutex::default(),
    });
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.fleet.expected_buses = strings(&["HIGARA"]);
    config.fleet.label_drift_grace_seconds = 0;
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    coordinator.reconcile().await.unwrap();
    clock.advance(3_600_000);
    coordinator.reconcile().await.unwrap();
    assert!(backend.restored.lock().unwrap().is_empty());
    assert!(coordinator
        .audit_since(0)
        .unwrap()
        .iter()
        .any(|e| e.kind == "label_drift"));
}

#[tokio::test]
async fn a_bus_change_writes_the_roster_the_audit_under_the_operator_and_the_label() {
    let rig = rig(
        &["MARS"],
        GRACE_S,
        vec![bus("MARS", &[]), bus("HIGARA", &[])],
    );
    let change = |standing| BusChange {
        standing,
        why: "disk swap".into(),
        now: false,
    };
    rig.coordinator
        .set_bus(&operator(), "HIGARA", &change(Standing::Maintenance))
        .await
        .unwrap();
    assert_eq!(*rig.backend.dropped.lock().unwrap(), ["HIGARA"]);
    let member = rig
        .coordinator
        .roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname == "HIGARA")
        .unwrap();
    assert_eq!(
        (member.standing, member.why.as_str(), member.actor.as_str()),
        (Standing::Maintenance, "disk swap", "rom")
    );
    rig.coordinator
        .set_bus(&operator(), "HIGARA", &change(Standing::In))
        .await
        .unwrap();
    assert_eq!(*rig.backend.restored.lock().unwrap(), ["HIGARA"]);
    let trail: Vec<String> = rig
        .coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind.starts_with("bus_a") || e.kind.starts_with("bus_m"))
        .map(|e| format!("{} {} {}", e.actor, e.kind, e.subject))
        .collect();
    assert_eq!(trail, ["rom bus_maintain HIGARA", "rom bus_add HIGARA"]);
}

#[tokio::test]
async fn only_an_operator_changes_a_bus_and_the_name_must_be_a_host_name() {
    let rig = rig(&["MARS"], GRACE_S, vec![bus("MARS", &[])]);
    let change = BusChange {
        standing: Standing::Out,
        why: "x".into(),
        now: false,
    };
    let guest = Principal {
        name: "alice".into(),
        operator: false,
    };
    assert!(rig
        .coordinator
        .set_bus(&guest, "MARS", &change)
        .await
        .is_err());
    assert!(rig
        .coordinator
        .set_bus(&operator(), "MARS; rm", &change)
        .await
        .is_err());
    assert_eq!(standing_of(&rig, "MARS"), Standing::In);
    assert!(rig.backend.dropped.lock().unwrap().is_empty());
}

fn role_of(rig: &Rig, host: &str) -> Option<Role> {
    rig.coordinator
        .roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname.eq_ignore_ascii_case(host))
        .and_then(|m| m.role)
}

fn role_change(role: Role) -> RoleChange {
    RoleChange {
        role,
        why: "runs the registry".into(),
    }
}

#[test]
fn bus_role_is_a_depot_action_with_a_name_a_role_and_a_reason() {
    use busfactory_depot::cli::{Action, BusAction, DepotCli};
    use clap::Parser;
    let cli = DepotCli::try_parse_from([
        "depot", "bus", "role", "HIGARA", "control", "--why", "registry",
    ])
    .unwrap();
    match cli.action {
        Some(Action::Bus(BusAction::Role {
            name, role, why, ..
        })) => {
            assert_eq!(
                (name.as_str(), role, why.as_str()),
                ("HIGARA", Role::Control, "registry")
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(DepotCli::try_parse_from(["depot", "bus", "role", "HIGARA", "boss"]).is_err());
}

#[tokio::test]
async fn a_bus_has_no_role_in_the_roster_until_one_is_set() {
    let rig = rig(&["HIGARA", "MARS"], GRACE_S, Vec::new());
    assert_eq!(role_of(&rig, "HIGARA"), None);
    assert_eq!(role_of(&rig, "MARS"), None);
}

#[tokio::test]
async fn setting_a_role_keeps_who_and_why_writes_the_audit_and_leaves_other_buses_alone() {
    let rig = rig(
        &["HIGARA", "MARS"],
        GRACE_S,
        vec![bus("HIGARA", &[]), bus("MARS", &[])],
    );
    rig.coordinator
        .set_role(&operator(), "MARS", &role_change(Role::Bus))
        .await
        .unwrap();
    assert_eq!(role_of(&rig, "MARS"), Some(Role::Bus));
    assert_eq!(role_of(&rig, "HIGARA"), None);
    let member = rig
        .coordinator
        .roster()
        .unwrap()
        .into_iter()
        .find(|m| m.hostname == "MARS")
        .unwrap();
    assert_eq!(
        (member.standing, member.actor.as_str()),
        (Standing::In, "coordinator")
    );
    let trail: Vec<String> = rig
        .coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "bus_role")
        .map(|e| format!("{} {} {}", e.actor, e.subject, e.detail["role"]))
        .collect();
    assert_eq!(trail, ["rom MARS \"bus\""]);
}

#[tokio::test]
async fn making_an_added_bus_a_control_bus_takes_it_out_of_the_roster_and_drops_its_label() {
    let rig = rig(
        &["HIGARA", "MARS"],
        GRACE_S,
        vec![bus("HIGARA", &[]), bus("MARS", &[])],
    );
    rig.coordinator
        .set_role(&operator(), "HIGARA", &role_change(Role::Control))
        .await
        .unwrap();
    assert_eq!(role_of(&rig, "HIGARA"), Some(Role::Control));
    assert_eq!(standing_of(&rig, "HIGARA"), Standing::Out);
    assert_eq!(*rig.backend.dropped.lock().unwrap(), ["HIGARA"]);
    assert!(rig
        .coordinator
        .config()
        .bus_roles()
        .any(|(name, role)| name == "HIGARA" && role == Role::Control));
}

#[tokio::test]
async fn a_control_bus_cannot_be_added_back_until_it_is_made_a_bus() {
    let rig = rig(
        &["MARS"],
        GRACE_S,
        vec![bus("MARS", &[]), bus("HIGARA", &[])],
    );
    rig.coordinator
        .set_role(&operator(), "HIGARA", &role_change(Role::Control))
        .await
        .unwrap();
    let add = BusChange {
        standing: Standing::In,
        why: "x".into(),
        now: false,
    };
    assert!(rig
        .coordinator
        .set_bus(&operator(), "HIGARA", &add)
        .await
        .is_err());
    rig.coordinator
        .set_role(&operator(), "HIGARA", &role_change(Role::Bus))
        .await
        .unwrap();
    rig.coordinator
        .set_bus(&operator(), "HIGARA", &add)
        .await
        .unwrap();
    assert_eq!(standing_of(&rig, "HIGARA"), Standing::In);
}

#[tokio::test]
async fn a_bus_role_on_the_bus_that_runs_the_coordinator_needs_a_reserve() {
    let mut host = bus("HIGARA", &[]);
    host.hosts_coordinator = true;
    let rig = rig(&["MARS"], GRACE_S, vec![bus("MARS", &[]), host]);
    let refused = rig
        .coordinator
        .set_role(&operator(), "HIGARA", &role_change(Role::Bus))
        .await
        .unwrap_err();
    assert!(
        refused.message.contains("server.reserve"),
        "{}",
        refused.message
    );
    assert_eq!(role_of(&rig, "HIGARA"), None);
}

#[tokio::test]
async fn only_an_operator_sets_a_role_and_the_name_must_be_a_host_name() {
    let rig = rig(&["MARS"], GRACE_S, vec![bus("MARS", &[])]);
    let guest = Principal {
        name: "alice".into(),
        operator: false,
    };
    assert!(rig
        .coordinator
        .set_role(&guest, "MARS", &role_change(Role::Control))
        .await
        .is_err());
    assert!(rig
        .coordinator
        .set_role(&operator(), "MARS; rm", &role_change(Role::Control))
        .await
        .is_err());
    assert_eq!(role_of(&rig, "MARS"), None);
    assert!(rig.backend.dropped.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_role_set_in_the_roster_survives_a_restart_and_wins_over_the_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let open = |role_in_file: Option<Role>| {
        let clock = Arc::new(FakeClock::at(1_000_000));
        let mut config = DepotConfig::default();
        config.server.state_dir = state.clone();
        config.fleet.expected_buses = strings(&["MARS"]);
        if let Some(role) = role_in_file {
            config.buses.entry("HIGARA".into()).or_default().role = Some(role);
        }
        let backend = Arc::new(FakeDriver::new(clock.clone()));
        Coordinator::open(config, None, backend, clock).unwrap()
    };
    let first = open(None);
    first
        .set_role(&operator(), "HIGARA", &role_change(Role::Control))
        .await
        .unwrap();
    drop(first);
    let second = open(Some(Role::Bus));
    assert!(second
        .config()
        .bus_roles()
        .any(|(name, role)| name == "HIGARA" && role == Role::Control));
    let members = second.roster().unwrap();
    assert_eq!(
        members
            .iter()
            .find(|m| m.hostname == "HIGARA")
            .unwrap()
            .role,
        Some(Role::Control)
    );
}

#[tokio::test]
async fn the_swarm_is_told_the_roles_on_the_next_pass() {
    let rig = rig(
        &["MARS"],
        GRACE_S,
        vec![bus("MARS", &[]), bus("HIGARA", &[])],
    );
    rig.coordinator
        .set_role(&operator(), "HIGARA", &role_change(Role::Control))
        .await
        .unwrap();
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(
        *rig.backend.roles.lock().unwrap(),
        [("HIGARA".to_owned(), Role::Control)]
    );
}

#[tokio::test]
async fn two_role_changes_at_once_both_land_in_the_running_config() {
    let rig = rig(
        &["MARS"],
        GRACE_S,
        vec![bus("MARS", &[]), bus("HIGARA", &[])],
    );
    let (who, bus_role, control_role) = (
        operator(),
        role_change(Role::Bus),
        role_change(Role::Control),
    );
    let (first, second) = tokio::join!(
        rig.coordinator.set_role(&who, "HIGARA", &bus_role),
        rig.coordinator.set_role(&who, "MARS", &control_role),
    );
    first.unwrap();
    second.unwrap();
    let config = rig.coordinator.config();
    let roles: Vec<(String, Role)> = config.bus_roles().collect();
    assert!(
        roles.contains(&("HIGARA".to_owned(), Role::Bus)),
        "{roles:?}"
    );
    assert!(
        roles.contains(&("MARS".to_owned(), Role::Control)),
        "{roles:?}"
    );
}

#[tokio::test]
async fn a_bus_role_is_refused_when_the_manager_cannot_say_which_bus_runs_the_coordinator() {
    let rig = rig(&["MARS"], GRACE_S, vec![bus("MARS", &[])]);
    *rig.backend.buses_fail.lock().unwrap() = true;
    let refused = rig
        .coordinator
        .set_role(&operator(), "HIGARA", &role_change(Role::Bus))
        .await
        .unwrap_err();
    assert!(refused.message.contains("manager"), "{}", refused.message);
    assert_eq!(role_of(&rig, "HIGARA"), None);
    let config = rig.coordinator.config();
    assert!(config.bus_roles().next().is_none());
}
