use std::path::Path;
use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::RoleChange;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{
    Availability, BusInfo, PassengerRequest, PassengerState, Platform, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;
const HOSTNAME: &str = "swarm-host-1";
const DISPLAY_NAME: &str = "mercury";

struct Rig {
    dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn config_text(state: &Path, table: &str) -> String {
    format!(
        "[server]\nstate_dir = {state:?}\n\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n\n[buses.{HOSTNAME}]\n{table}\n",
        "a".repeat(64)
    )
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let bus: BusInfo = serde_json::from_value(serde_json::json!({
        "id": "bus-id-1",
        "hostname": HOSTNAME,
        "host": DISPLAY_NAME,
        "platform": Platform::default(),
        "eligible": true,
        "availability": Availability::Ready,
        "total": ResourceRequest { nano_cpus: 8_000_000_000, memory_bytes: 16 * GIB },
        "reserved": null,
        "observed_at_ms": 1_000_000,
    }))
    .unwrap();
    backend.add_bus_info(bus);
    let state = dir.path().join("state");
    let text = config_text(&state, "labels = [\"roomy\"]");
    let path = dir.path().join("config.toml");
    std::fs::write(&path, &text).unwrap();
    let coordinator = Coordinator::open(
        DepotConfig::parse(&text).unwrap(),
        None,
        backend.clone(),
        clock,
    )
    .unwrap();
    coordinator.set_config_path(Some(path));
    Rig {
        dir,
        backend,
        coordinator,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn operator() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

impl Rig {
    fn add_budget(&self, disk: &str) {
        let state = self.coordinator.config().server.state_dir.clone();
        let table = format!("labels = [\"roomy\"]\ndisk = \"{disk}\"");
        std::fs::write(
            self.dir.path().join("config.toml"),
            config_text(&state, &table),
        )
        .unwrap();
        self.coordinator.reload("op").unwrap();
    }

    fn add_budget_beside_a_role_only_table(&self, disk: &str) {
        let state = self.coordinator.config().server.state_dir.clone();
        let table = format!("labels = [\"roomy\"]\ndisk = \"{disk}\"");
        let text = format!(
            "{}\n[buses.{DISPLAY_NAME}]\nrole = \"bus\"\n",
            config_text(&state, &table)
        );
        std::fs::write(self.dir.path().join("config.toml"), text).unwrap();
        self.coordinator.reload("op").unwrap();
    }

    fn submit(&self, key: &str, disk_gib: u64) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
            "disk_bytes": disk_gib * GIB,
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    async fn budget(&self) -> Option<u64> {
        self.coordinator.buses().await.buses[0]
            .disk
            .and_then(|disk| disk.budget)
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }
}

#[tokio::test]
async fn a_budget_added_by_a_reload_reaches_a_bus_that_has_a_display_name_770() {
    let rig = rig();
    rig.tick().await;
    assert_eq!(rig.budget().await, None);
    rig.add_budget("4GiB");
    rig.tick().await;
    assert_eq!(rig.budget().await, Some(4 * GIB));
}

#[tokio::test]
async fn a_passenger_over_a_budget_added_by_a_reload_is_never_placed_770() {
    let rig = rig();
    rig.tick().await;
    rig.add_budget("4GiB");
    rig.tick().await;
    let passenger = rig.submit("twelve", 12);
    rig.tick().await;
    assert_eq!(rig.backend.creates(), 0);
    assert_eq!(rig.state(passenger), PassengerState::Unschedulable);
    let reason = rig
        .coordinator
        .status(&alice(), passenger)
        .unwrap()
        .reason
        .unwrap_or_default();
    assert!(reason.contains("disk"), "{reason}");
}

#[tokio::test]
async fn the_buses_answer_shows_the_budget_right_after_the_reload_770() {
    let rig = rig();
    rig.tick().await;
    assert_eq!(rig.budget().await, None);
    rig.add_budget("4GiB");
    assert_eq!(rig.budget().await, Some(4 * GIB));
}

#[tokio::test]
async fn a_role_given_under_the_display_name_is_kept_under_the_hostname_770() {
    let rig = rig();
    let change = RoleChange {
        role: Role::Bus,
        why: "named by the display name".into(),
    };
    rig.coordinator
        .set_role(&operator(), DISPLAY_NAME, &change)
        .await
        .unwrap();
    let config = rig.coordinator.config();
    assert!(config.buses.contains_key(HOSTNAME));
    assert!(!config.buses.contains_key(DISPLAY_NAME));
}

#[tokio::test]
async fn a_role_given_under_the_display_name_does_not_hide_the_budget_of_the_hostname_table_770() {
    let rig = rig();
    let change = RoleChange {
        role: Role::Bus,
        why: "named by the display name".into(),
    };
    rig.coordinator
        .set_role(&operator(), DISPLAY_NAME, &change)
        .await
        .unwrap();
    rig.tick().await;
    rig.add_budget("4GiB");
    rig.tick().await;
    assert_eq!(rig.budget().await, Some(4 * GIB));
    let passenger = rig.submit("twelve", 12);
    rig.tick().await;
    assert_eq!(rig.backend.creates(), 0);
    assert_eq!(rig.state(passenger), PassengerState::Unschedulable);
}

#[tokio::test]
async fn a_leftover_role_only_table_under_the_display_name_does_not_hide_the_budget_770() {
    let rig = rig();
    rig.tick().await;
    rig.add_budget_beside_a_role_only_table("4GiB");
    rig.tick().await;
    assert_eq!(rig.budget().await, Some(4 * GIB));
}

#[tokio::test]
async fn a_leftover_role_only_table_does_not_let_a_passenger_over_the_budget_in_770() {
    let rig = rig();
    rig.tick().await;
    rig.add_budget_beside_a_role_only_table("4GiB");
    rig.tick().await;
    let passenger = rig.submit("twelve", 12);
    rig.tick().await;
    assert_eq!(rig.backend.creates(), 0);
    assert_eq!(rig.state(passenger), PassengerState::Unschedulable);
}
