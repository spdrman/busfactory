use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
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
    clock: Arc<FakeClock>,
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
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        clock,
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

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.coordinator.status(&alice(), passenger).unwrap().state
    }

    async fn commits_in_a_pass(&self) -> u64 {
        let before = self.coordinator.journal_commits();
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.journal_commits() - before
    }
}

#[tokio::test]
async fn a_pass_that_moves_many_passengers_commits_once_666() {
    let fleet = fleet(32);
    let passengers: Vec<TicketId> = (0..8).map(|i| fleet.submit(&format!("j{i}"))).collect();
    fleet.commits_in_a_pass().await;
    let commits = fleet.commits_in_a_pass().await;
    assert!(passengers
        .iter()
        .all(|j| fleet.state(*j) == PassengerState::Running));
    assert!(commits <= 1, "{commits} commits to follow 8 passengers");
}

#[tokio::test]
async fn a_pass_that_changes_nothing_commits_nothing_666() {
    let fleet = fleet(32);
    for i in 0..8 {
        fleet.submit(&format!("j{i}"));
    }
    fleet.commits_in_a_pass().await;
    fleet.commits_in_a_pass().await;
    let commits = fleet.commits_in_a_pass().await;
    assert_eq!(
        commits, 0,
        "{commits} commits in a pass with nothing to record"
    );
}

#[tokio::test]
async fn passengers_that_waited_too_long_expire_in_one_commit_666() {
    let fleet = fleet(1);
    let passengers: Vec<TicketId> = (0..6).map(|i| fleet.submit(&format!("j{i}"))).collect();
    fleet.commits_in_a_pass().await;
    fleet.commits_in_a_pass().await;
    fleet.clock.advance(21_000);
    let commits = fleet.commits_in_a_pass().await;
    let expired = passengers
        .iter()
        .filter(|j| fleet.state(**j) == PassengerState::TimedOut)
        .count();
    assert_eq!(expired, 5);
    assert!(
        commits <= 1,
        "{commits} commits to expire {expired} passengers"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiters_woken_by_a_pass_read_the_committed_state_666() {
    let fleet = fleet(64);
    let passengers: Vec<TicketId> = (0..48).map(|i| fleet.submit(&format!("j{i}"))).collect();
    fleet.commits_in_a_pass().await;
    let seen: Vec<PassengerState> = passengers
        .iter()
        .map(|passenger| fleet.state(*passenger))
        .collect();
    let waiting: Vec<_> = passengers
        .iter()
        .map(|passenger| {
            let coordinator = fleet.coordinator.clone();
            let passenger = *passenger;
            tokio::spawn(async move { coordinator.wait_change(&alice(), passenger, 4_000).await })
        })
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    fleet.commits_in_a_pass().await;
    let mut slept_though_moved = 0;
    let mut woke = 0;
    for ((waiter, passenger), before) in waiting.into_iter().zip(&passengers).zip(&seen) {
        let moved = fleet.state(*passenger) != *before;
        match tokio::time::timeout(std::time::Duration::from_secs(3), waiter).await {
            Ok(done) => {
                assert_eq!(
                    done.unwrap().unwrap().passenger.state,
                    fleet.state(*passenger)
                );
                woke += 1;
            }
            Err(_) if moved => slept_though_moved += 1,
            Err(_) => {}
        }
    }
    assert_eq!(
        slept_though_moved, 0,
        "{slept_though_moved} waiters slept through a change"
    );
    assert!(woke >= 32, "only {woke} waiters woke");
}
