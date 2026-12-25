use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerRequest, PassengerState, ResourceRequest, TicketId};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    coordinator: Arc<Coordinator>,
}

fn fleet(cpus: u64) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: cpus * 1_000_000_000,
            memory_bytes: 64 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    Fleet {
        _dir: dir,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 86_400,
            "queue_timeout_seconds": 20,
            "idempotency_key": key,
        }))
        .unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    async fn commits_in_a_pass(&self) -> u64 {
        let before = self.coordinator.journal_commits();
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.journal_commits() - before
    }
}

async fn commits_around_a_head_cancel(waiting: usize) -> (u64, u64, u64) {
    let fleet = fleet(1);
    let passengers: Vec<TicketId> = (0..=waiting)
        .map(|i| fleet.submit(&format!("j{i}")))
        .collect();
    let first = fleet.commits_in_a_pass().await;
    fleet.commits_in_a_pass().await;
    let steady = fleet.commits_in_a_pass().await;
    fleet.coordinator.cancel(&alice(), passengers[0]).unwrap();
    let mut after_cancel = 0;
    for _ in 0..3 {
        after_cancel += fleet.commits_in_a_pass().await;
    }
    (first, steady, after_cancel)
}

#[tokio::test]
async fn a_pass_costs_the_same_commits_however_many_passengers_wait_666() {
    let (first_few, steady_few, cancel_few) = commits_around_a_head_cancel(2).await;
    let (first_many, steady_many, cancel_many) = commits_around_a_head_cancel(9).await;
    assert!(
        first_many <= 3,
        "{first_many} commits in the first pass with 9 passengers waiting"
    );
    assert_eq!(
        first_many, first_few,
        "the first pass costs more with more passengers waiting"
    );
    assert_eq!(
        steady_many, 0,
        "{steady_many} commits in a pass where nothing changed"
    );
    assert_eq!(steady_few, 0);
    assert_eq!(
        cancel_many, cancel_few,
        "cancelling the head of the queue costs more with more passengers waiting"
    );
}

#[tokio::test]
async fn the_queue_position_stays_current_without_being_journalled_666() {
    let fleet = fleet(1);
    let passengers: Vec<TicketId> = (0..4).map(|i| fleet.submit(&format!("j{i}"))).collect();
    fleet.commits_in_a_pass().await;
    fleet.commits_in_a_pass().await;
    let reason = |passenger: TicketId| {
        fleet
            .coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    };
    assert!(
        reason(passengers[3]).contains("number 3 in the queue"),
        "{}",
        reason(passengers[3])
    );
    fleet.coordinator.cancel(&alice(), passengers[0]).unwrap();
    fleet.commits_in_a_pass().await;
    fleet.commits_in_a_pass().await;
    assert!(
        reason(passengers[3]).contains("number 2 in the queue"),
        "{}",
        reason(passengers[3])
    );
}

#[tokio::test]
async fn ten_placements_in_one_pass_cost_at_most_three_commits_666() {
    let fleet = fleet(32);
    for i in 0..10 {
        fleet.submit(&format!("j{i}"));
    }
    let commits = fleet.commits_in_a_pass().await;
    assert!(commits <= 3, "{commits} commits to place 10 passengers");
}

#[tokio::test]
async fn list_shows_the_live_queue_position_666() {
    let fleet = fleet(1);
    let passengers: Vec<TicketId> = (0..4).map(|i| fleet.submit(&format!("j{i}"))).collect();
    fleet.commits_in_a_pass().await;
    fleet.commits_in_a_pass().await;
    fleet.coordinator.cancel(&alice(), passengers[0]).unwrap();
    for _ in 0..3 {
        fleet.commits_in_a_pass().await;
    }
    let listed = fleet
        .coordinator
        .list(&alice(), &ListQuery::default())
        .unwrap()
        .passengers
        .into_iter()
        .find(|passenger| passenger.id == passengers[3])
        .unwrap();
    let status = fleet.coordinator.status(&alice(), passengers[3]).unwrap();
    assert_eq!(listed.reason, status.reason);
    assert!(
        listed
            .reason
            .unwrap_or_default()
            .contains("number 2 in the queue"),
        "list shows a stale position"
    );
}

#[tokio::test]
async fn a_passenger_whose_confirm_was_lost_is_not_created_twice_after_a_restart_666() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 8_000_000_000,
            memory_bytes: 64 * GIB,
        },
    );
    let state = dir.path().join("state");
    let open = || {
        let mut config = DepotConfig::default();
        config.server.state_dir = state.clone();
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap()
    };
    let coordinator = open();
    let request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 86_400,
        "idempotency_key": "lost",
    }))
    .unwrap();
    let passenger = coordinator.submit(&alice(), &request).unwrap().ticket_id;
    coordinator.reconcile().await.unwrap();
    drop(coordinator);
    let journal = rusqlite::Connection::open(state.join("journal.sqlite")).unwrap();
    journal
        .execute("UPDATE trips SET confirmed = 0", [])
        .unwrap();
    drop(journal);
    let coordinator = open();
    for _ in 0..3 {
        coordinator.reconcile().await.unwrap();
    }
    let status = coordinator.status(&alice(), passenger).unwrap();
    assert_eq!(status.state, PassengerState::Running, "{:?}", status.reason);
    assert_eq!(status.trip.number, 1);
    let journal = rusqlite::Connection::open(state.join("journal.sqlite")).unwrap();
    let confirmed: i64 = journal
        .query_row("SELECT confirmed FROM trips", [], |r| r.get(0))
        .unwrap();
    assert_eq!(confirmed, 1);
}
