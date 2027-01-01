use async_trait::async_trait;
use busfactory_depot::buses::remove_from_config;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::driver::{
    Capabilities, Driver, DriverError, FleetObservation, Launch, LogPage, Observation,
};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{Arch, Availability, BusInfo, Platform, ResourceRequest};
use std::sync::{Arc, Mutex};

const NO_LABEL: &str = "no bus label depot.enabled=true";

struct Scripted {
    inner: Arc<FakeDriver>,
    buses: Mutex<Vec<BusInfo>>,
    restored: Mutex<Vec<String>>,
    dropped: Mutex<Vec<String>>,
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

    async fn gate_bus(&self, hostname: &str, open: bool) -> Result<(), DriverError> {
        let seen = if open { &self.restored } else { &self.dropped };
        seen.lock().unwrap().push(hostname.to_owned());
        Ok(())
    }
}

fn bus(host: &str, availability: Availability, reasons: &[&str]) -> BusInfo {
    BusInfo {
        id: format!("id-{host}"),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: reasons.is_empty(),
        ineligible_reasons: reasons.iter().map(|r| (*r).to_owned()).collect(),
        availability,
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

thread_local! {
    static CAPTURED: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Captured;

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with(|log| log.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_log() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(|| Captured)
            .init();
    });
    CAPTURED.with(|log| log.borrow_mut().clear());
}

fn logged(text: &str) -> Vec<String> {
    CAPTURED.with(|log| {
        String::from_utf8_lossy(&log.borrow())
            .lines()
            .filter(|line| line.contains(text))
            .map(str::to_owned)
            .collect()
    })
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    scripted: Arc<Scripted>,
    coordinator: Arc<Coordinator>,
}

fn rig(expected: &[&str], restore: bool, buses: Vec<BusInfo>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let scripted = Arc::new(Scripted {
        inner: Arc::new(FakeDriver::new(clock.clone())),
        buses: Mutex::new(buses),
        restored: Mutex::default(),
        dropped: Mutex::default(),
    });
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.fleet.expected_buses = expected.iter().map(|s| (*s).to_owned()).collect();
    config.fleet.restore_label = restore;
    config.fleet.label_drift_grace_seconds = 0;
    let coordinator = Coordinator::open(config, None, scripted.clone(), clock.clone()).unwrap();
    Rig {
        _dir: dir,
        clock,
        scripted,
        coordinator,
    }
}

async fn take_out(rig: &Rig, host: &str) {
    let operator = busfactory_depot::auth::Principal {
        name: "rom".into(),
        operator: true,
    };
    let change = busfactory_depot::roster::BusChange {
        standing: busfactory_depot::roster::Standing::Out,
        why: "test".into(),
        now: false,
    };
    rig.coordinator
        .set_bus(&operator, host, &change)
        .await
        .unwrap();
    rig.scripted.restored.lock().unwrap().clear();
}

#[tokio::test]
async fn adding_a_control_bus_to_the_roster_is_refused_by_role_and_by_hosting_the_coordinator() {
    let operator = busfactory_depot::auth::Principal {
        name: "rom".into(),
        operator: true,
    };
    let add = busfactory_depot::roster::BusChange {
        standing: busfactory_depot::roster::Standing::In,
        why: "test".into(),
        now: false,
    };
    let mut hosting = bus("HIGARA", Availability::Ready, &[]);
    hosting.hosts_coordinator = true;
    let rig = rig(
        &[],
        true,
        vec![hosting, bus("MARS", Availability::Ready, &[])],
    );
    let refused = rig
        .coordinator
        .set_bus(&operator, "HIGARA", &add)
        .await
        .unwrap_err();
    assert!(
        refused.message.contains("control bus"),
        "{}",
        refused.message
    );
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
    rig.coordinator
        .set_bus(&operator, "MARS", &add)
        .await
        .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::parse("[buses.NAS]\nrole = \"control\"\n").unwrap();
    config.server.state_dir = dir.path().join("state");
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    let by_role = Coordinator::open(config, None, backend, clock).unwrap();
    assert!(by_role.set_bus(&operator, "nas", &add).await.is_err());
}

#[tokio::test]
async fn the_coordinators_bus_kept_out_on_purpose_logs_one_info_line_and_no_warning_957() {
    capture_log();
    let mut host = bus(
        "HIGARA",
        Availability::Ready,
        &[
            NO_LABEL,
            "fleet.manager_takes_passengers is false and the coordinator runs here",
        ],
    );
    host.hosts_coordinator = true;
    let rig = rig(
        &["MARS"],
        false,
        vec![host, bus("MARS", Availability::Ready, &[])],
    );
    for _ in 0..10 {
        rig.coordinator.reconcile().await.unwrap();
        rig.clock.advance(1_800_000);
    }
    let lines: Vec<String> = logged("fleet_watch")
        .into_iter()
        .filter(|line| line.contains("HIGARA"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("INFO"), "{}", lines[0]);
}

#[tokio::test]
async fn the_buses_answer_says_which_expected_buses_are_out_and_why() {
    let rig = rig(
        &["HIGARA", "MARS"],
        false,
        vec![
            bus("HIGARA", Availability::Ready, &[NO_LABEL]),
            bus("MARS", Availability::Ready, &[]),
        ],
    );
    let answer = rig.coordinator.buses().await;
    assert_eq!(answer.degraded.len(), 1);
    assert_eq!(answer.degraded[0].hostname, "HIGARA");
    assert_eq!(answer.degraded[0].why, [NO_LABEL]);
}

#[tokio::test]
async fn a_fleet_with_every_expected_bus_reports_nothing_degraded() {
    let rig = rig(
        &["MARS"],
        false,
        vec![bus("MARS", Availability::Ready, &[])],
    );
    assert!(rig.coordinator.buses().await.degraded.is_empty());
}

#[tokio::test]
async fn with_restore_on_a_lost_label_is_put_back_and_only_for_that_bus() {
    let rig = rig(
        &["HIGARA", "MARS", "NAS"],
        true,
        vec![
            bus("HIGARA", Availability::Ready, &[NO_LABEL]),
            bus("MARS", Availability::Draining, &[NO_LABEL]),
            bus("NAS", Availability::Ready, &[]),
            bus("OTHER", Availability::Ready, &[NO_LABEL]),
        ],
    );
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.scripted.restored.lock().unwrap(), ["HIGARA"]);
}

#[tokio::test]
async fn the_label_is_never_put_back_on_the_coordinators_bus_664() {
    let mut coordinator_bus = bus("HIGARA", Availability::Ready, &[NO_LABEL]);
    coordinator_bus.hosts_coordinator = true;
    let rig = rig(
        &["HIGARA", "MARS"],
        true,
        vec![
            coordinator_bus,
            bus("MARS", Availability::Ready, &[NO_LABEL]),
        ],
    );
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.scripted.restored.lock().unwrap(), ["MARS"]);
}

#[tokio::test]
async fn a_label_found_on_the_coordinators_bus_is_taken_off_and_a_bus_keeps_its_own_664() {
    let mut coordinator_bus = bus(
        "HIGARA",
        Availability::Ready,
        &["fleet.manager_takes_passengers is false and the coordinator runs here"],
    );
    coordinator_bus.hosts_coordinator = true;
    let rig = rig(
        &["MARS"],
        true,
        vec![coordinator_bus, bus("MARS", Availability::Ready, &[])],
    );
    rig.coordinator.reconcile().await.unwrap();
    assert_eq!(*rig.scripted.dropped.lock().unwrap(), ["HIGARA"]);
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn with_restore_off_the_label_is_never_touched() {
    let rig = rig(
        &["HIGARA"],
        false,
        vec![bus("HIGARA", Availability::Ready, &[NO_LABEL])],
    );
    rig.coordinator.reconcile().await.unwrap();
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_bus_taken_out_of_the_expected_list_is_not_restored() {
    let rig = rig(
        &["MARS"],
        true,
        vec![
            bus("HIGARA", Availability::Ready, &[NO_LABEL]),
            bus("MARS", Availability::Ready, &[]),
        ],
    );
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_bus_removed_on_purpose_stays_unrestored_and_is_not_reported_degraded_even_with_the_old_config(
) {
    let rig = rig(
        &["HIGARA", "MARS"],
        true,
        vec![
            bus("HIGARA", Availability::Ready, &[NO_LABEL]),
            bus("MARS", Availability::Ready, &[]),
        ],
    );
    take_out(&rig, "HIGARA").await;
    rig.coordinator.reconcile().await.unwrap();
    rig.coordinator.reconcile().await.unwrap();
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
    assert!(rig.coordinator.buses().await.degraded.is_empty());
}

#[tokio::test]
async fn a_removed_bus_that_gets_its_label_back_by_hand_stays_out_in_the_roster() {
    let rig = rig(
        &["HIGARA"],
        true,
        vec![bus("HIGARA", Availability::Ready, &[])],
    );
    take_out(&rig, "HIGARA").await;
    rig.coordinator.reconcile().await.unwrap();
    let members = rig.coordinator.roster().unwrap();
    assert_eq!(members[0].standing, busfactory_depot::roster::Standing::Out);
    assert!(rig.scripted.restored.lock().unwrap().is_empty());
}

#[test]
fn bus_remove_keeps_the_comments_of_the_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "# the fleet\n[fleet]\nexpected_buses = [\"HIGARA\", \"MARS\"] # both\n\n# limits\n[limits]\nretention_days = 3\n").unwrap();
    assert!(remove_from_config(&path, "MARS").unwrap());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("# the fleet") && text.contains("# limits") && text.contains("# both"),
        "{text}"
    );
    assert!(!text.contains("MARS"));
}

#[test]
fn bus_check_out_is_a_depot_action_with_a_name() {
    use busfactory_depot::cli::{Action, BusAction, DepotCli};
    use clap::Parser;
    let cli = DepotCli::try_parse_from(["depot", "bus", "check-out", "MARS"]).unwrap();
    match cli.action {
        Some(Action::Bus(BusAction::CheckOut { name, .. })) => assert_eq!(name, "MARS"),
        other => panic!("{other:?}"),
    }
    assert!(DepotCli::try_parse_from(["depot", "bus", "check-out"]).is_err());
}

#[test]
fn bus_remove_edits_the_config_file_and_says_whether_it_changed_anything() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[fleet]\nexpected_buses = [\"HIGARA\", \"MARS\"]\n").unwrap();
    assert!(remove_from_config(&path, "MARS").unwrap());
    let parsed = DepotConfig::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(parsed.fleet.expected_buses, ["HIGARA"]);
    assert!(!remove_from_config(&path, "MARS").unwrap());
}

#[test]
fn bus_remove_on_a_missing_file_changes_nothing_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("none.toml");
    assert!(!remove_from_config(&path, "MARS").unwrap());
    assert!(!path.exists());
}
