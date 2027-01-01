use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::api::{QueueResponse, Standing};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::{Clock, FakeClock};
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{
    Availability, PassengerRequest, PassengerState, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;
const ALIGNED_MS: u64 = 1_800_000_000_000;
const START: u64 = 1_000_000;

const LENDING: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
max_unfinished = 20
lend_to = ["default"]
reclaim_grace_seconds = 120
settle_seconds = 30
"#;

const NOT_LENDING: &str = r#"
[buses.plain]

[buses.colima]
labels = ["bench"]
exclusive = ["bench"]

[queues.bench]
buses = ["colima"]
requires = ["bench"]
priority = 100
max_running_per_bus = 1
"#;

const ONE_QUEUE: &str = "[buses.plain]\n";

#[derive(serde::Deserialize)]
struct OldQueue {
    queued: u32,
    outstanding: u32,
}

struct Fleet {
    _dir: tempfile::TempDir,
    backend: Arc<FakeDriver>,
    clock: Arc<FakeClock>,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn fleet(config: &str, buses: &[(&str, u64)]) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(START));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for (id, cpus) in buses {
        backend.add_bus(
            id,
            ResourceRequest {
                nano_cpus: cpus * 1_000_000_000,
                memory_bytes: 64 * GIB,
            },
        );
    }
    let state = dir.path().join("state");
    let mut config = DepotConfig::parse(config).unwrap();
    config.server.state_dir = state;
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    Fleet {
        _dir: dir,
        backend,
        clock,
        coordinator,
    }
}

impl Fleet {
    fn submit(&self, key: &str, queue: &str, cpus: u64) -> TicketId {
        let mut wanted = serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": cpus * 1_000_000_000, "memory_bytes": GIB},
            "execution_timeout_seconds": 3600,
            "idempotency_key": key,
        });
        if !queue.is_empty() {
            wanted["queue"] = serde_json::json!(queue);
        }
        let request: PassengerRequest = serde_json::from_value(wanted).unwrap();
        self.coordinator
            .submit(&alice(), &request)
            .unwrap()
            .ticket_id
    }

    fn reason(&self, passenger: TicketId) -> String {
        self.coordinator
            .status(&alice(), passenger)
            .unwrap()
            .reason
            .unwrap_or_default()
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    fn sample_next_minute(&self) {
        let now = self.clock.now_ms();
        self.clock.advance(60_000 - now % 60_000 + 1_000);
        self.coordinator.sample().unwrap();
    }
}

async fn borrowing_fleet() -> Fleet {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    fleet.clock.advance(ALIGNED_MS + 40_000 - START);
    fleet.submit("on-plain", "", 1);
    fleet.submit("borrower", "", 1);
    fleet.tick().await;
    fleet
}

#[tokio::test]
async fn an_old_reader_still_parses_a_reply_with_queues_964() {
    let fleet = borrowing_fleet().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    let json = serde_json::to_value(&reply).unwrap();
    assert!(
        json["queues"].as_array().is_some_and(|q| q.len() == 2),
        "{json}"
    );
    let old: OldQueue = serde_json::from_value(json).unwrap();
    assert_eq!(
        (old.queued, old.outstanding),
        (reply.queued, reply.outstanding)
    );
}

#[tokio::test]
async fn with_one_queue_the_fleet_totals_equal_todays_values_964() {
    let fleet = fleet(ONE_QUEUE, &[("plain", 1)]);
    fleet.submit("a", "", 1);
    fleet.submit("b", "", 1);
    fleet.tick().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    assert_eq!((reply.queued, reply.outstanding), (1, 1));
    assert_eq!(reply.profiles.len(), 1);
    assert_eq!(reply.queues.len(), 1);
    let only = &reply.queues[0];
    assert_eq!(only.name, "default");
    assert!(only.derived);
    assert_eq!(only.profiles, reply.profiles);
    assert_eq!(only.buses.len(), 1);
    assert_eq!(only.buses[0].standing, Standing::Member);
    assert_eq!(only.buses[0].running, 1);
}

#[tokio::test]
async fn a_lent_bus_shows_in_both_blocks_with_the_right_standing_964() {
    let fleet = borrowing_fleet().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    let block = |name: &str| reply.queues.iter().find(|q| q.name == name).unwrap();
    let row = |name: &str, host: &str| {
        block(name)
            .buses
            .iter()
            .find(|b| b.hostname == host)
            .cloned()
            .unwrap()
    };
    let owner = row("bench", "colima");
    assert_eq!(owner.standing, Standing::Member);
    assert_eq!(owner.lent_by, None);
    let borrowed = row("default", "colima");
    assert_eq!(borrowed.standing, Standing::Lent);
    assert_eq!(borrowed.lent_by.as_deref(), Some("bench"));
    assert_eq!(borrowed.running, 1);
    assert_eq!(row("default", "plain").standing, Standing::Member);
    assert!(block("bench").buses.iter().all(|b| b.hostname != "plain"));

    let buses = fleet.coordinator.buses().await.buses;
    let of = |host: &str| buses.iter().find(|b| b.hostname == host).unwrap();
    assert_eq!(of("colima").lent_to, ["default"]);
    assert!(of("plain").lent_to.is_empty());
}

#[tokio::test]
async fn the_head_is_the_first_queued_passenger_with_the_journalled_reason_964() {
    let fleet = borrowing_fleet().await;
    let bench = fleet.submit("bench", "bench", 1);
    fleet.clock.advance(5_000);
    let late = fleet.submit("late", "", 1);
    fleet.tick().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    let head = |name: &str| {
        reply
            .queues
            .iter()
            .find(|q| q.name == name)
            .and_then(|q| q.head.clone())
            .unwrap()
    };
    assert!(fleet.reason(bench).contains("waits for colima to clear"));
    let first = head("bench");
    assert_eq!(first.ticket_id, bench);
    assert_eq!(first.profile, "custom");
    assert!(first.waited_ms >= 5_000, "{}", first.waited_ms);
    assert_eq!(first.reason, Some(fleet.reason(bench)));
    let second = head("default");
    assert_eq!(second.ticket_id, late);
    assert_eq!(second.reason, Some(fleet.reason(late)));
}

#[tokio::test]
async fn status_per_queue_counts_match_the_journal_and_load_queues_for_the_same_tick_964() {
    let fleet = borrowing_fleet().await;
    fleet.submit("bench", "bench", 1);
    fleet.submit("late", "", 1);
    fleet.tick().await;
    fleet.sample_next_minute();
    let queue = fleet.coordinator.queue().await.unwrap();
    let status = fleet.coordinator.fleet_status().await;
    let load = queue.load.clone().unwrap();
    assert_eq!(status.queues, queue.queues);
    assert_eq!(queue.queues.len(), 2);
    for block in &queue.queues {
        let tick = &load.queues[&block.name];
        assert_eq!(block.queued, Some(tick.queued), "{}", block.name);
        assert_eq!(block.running, Some(tick.running), "{}", block.name);
        assert_eq!(
            block.oldest_wait_ms, tick.oldest_pending_age_ms,
            "{}",
            block.name
        );
    }
    let by = |name: &str| queue.queues.iter().find(|q| q.name == name).unwrap();
    assert_eq!(
        (by("bench").queued, by("bench").running),
        (Some(1), Some(0))
    );
    assert_eq!(
        (by("default").queued, by("default").running),
        (Some(1), Some(2))
    );
}

#[tokio::test]
async fn a_lent_buss_capacity_is_in_the_fleet_total_once_964() {
    let lending = borrowing_fleet().await;
    let reply = lending.coordinator.queue().await.unwrap();
    let rows: Vec<_> = reply.queues.iter().flat_map(|q| &q.buses).collect();
    assert_eq!(rows.len(), 3);
    let mut ids: Vec<&str> = rows.iter().map(|b| b.bus.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 2);
    let once: u64 = ids
        .iter()
        .map(|id| rows.iter().find(|b| b.bus == *id).unwrap().total.nano_cpus)
        .sum();
    let fleet_now = lending.coordinator.buses().await.fleet_now;
    assert_eq!(fleet_now.nano_cpus, once);

    let alone = fleet(NOT_LENDING, &[("plain", 1), ("colima", 4)]);
    alone.submit("on-plain", "", 1);
    alone.submit("borrower", "", 1);
    alone.tick().await;
    assert_eq!(alone.coordinator.buses().await.fleet_now, fleet_now);
}

#[tokio::test]
async fn an_old_reader_parses_a_bus_row_with_a_standing_it_does_not_know_964() {
    let fleet = borrowing_fleet().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    let mut json = serde_json::to_value(&reply).unwrap();
    json["queues"][0]["buses"][0]["standing"] = "borrowed".into();
    let read: QueueResponse = serde_json::from_value(json).unwrap();
    assert_eq!(read.queues[0].buses[0].standing, Standing::Unknown);
}

#[tokio::test]
async fn before_the_first_tick_a_queue_entry_has_its_config_side_and_no_counts_964() {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    let reply = fleet.coordinator.queue().await.unwrap();
    assert!(reply.load.is_none());
    let bench = reply.queues.iter().find(|q| q.name == "bench").unwrap();
    assert_eq!(bench.priority, 100);
    assert!(!bench.derived);
    assert_eq!(bench.limits.max_running_per_bus, 1);
    assert_eq!(bench.limits.max_unfinished, 20);
    assert_eq!(bench.lend_to, ["default"]);
    assert_eq!(bench.buses.len(), 1);
    assert_eq!(
        (bench.queued, bench.running, bench.oldest_wait_ms),
        (None, None, None)
    );
    let default = reply.queues.iter().find(|q| q.name == "default").unwrap();
    assert!(default.derived);
    assert_eq!((default.queued, default.running), (None, None));
}

fn standing_of(reply: &QueueResponse, queue: &str, host: &str) -> (Standing, Option<String>) {
    let row = reply
        .queues
        .iter()
        .find(|q| q.name == queue)
        .unwrap()
        .buses
        .iter()
        .find(|b| b.hostname == host)
        .unwrap();
    (row.standing, row.lent_by.clone())
}

#[tokio::test]
async fn an_idle_lender_lends_its_bus_and_keeps_the_member_row_964() {
    let fleet = borrowing_fleet().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    assert_eq!(
        standing_of(&reply, "bench", "colima"),
        (Standing::Member, None)
    );
    assert_eq!(
        standing_of(&reply, "default", "colima"),
        (Standing::Lent, Some("bench".into()))
    );
    assert_eq!(
        standing_of(&reply, "default", "plain"),
        (Standing::Member, None)
    );
}

#[tokio::test]
async fn a_busy_lender_keeps_its_bus_and_the_borrower_block_says_kept_for_it_964() {
    let fleet = borrowing_fleet().await;
    fleet.submit("bench", "bench", 1);
    fleet.tick().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    assert_eq!(
        standing_of(&reply, "bench", "colima"),
        (Standing::Member, None)
    );
    assert_eq!(
        standing_of(&reply, "default", "colima"),
        (Standing::Kept, Some("bench".into()))
    );
    let buses = fleet.coordinator.buses().await.buses;
    let colima = buses.iter().find(|b| b.hostname == "colima").unwrap();
    assert!(colima.lent_to.is_empty());
    let of_default = colima.queues.iter().find(|q| q.queue == "default").unwrap();
    assert_eq!(of_default.standing, Standing::Kept);
    assert_eq!(of_default.lent_by.as_deref(), Some("bench"));
}

#[tokio::test]
async fn a_paused_lent_bus_is_kept_for_its_lender_not_lent_964() {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    fleet
        .backend
        .set_availability("colima", Availability::Draining);
    fleet.tick().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    assert_eq!(
        standing_of(&reply, "default", "colima"),
        (Standing::Kept, Some("bench".into()))
    );
}

#[tokio::test]
async fn the_bus_list_carries_the_standing_per_queue_and_the_queues_it_is_lent_to_964() {
    let fleet = borrowing_fleet().await;
    let buses = fleet.coordinator.buses().await.buses;
    let of = |host: &str| buses.iter().find(|b| b.hostname == host).unwrap();
    let rows: Vec<_> = of("colima")
        .queues
        .iter()
        .map(|q| (q.queue.as_str(), q.standing, q.lent_by.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("default", Standing::Lent, Some("bench")),
            ("bench", Standing::Member, None)
        ]
    );
    assert_eq!(of("colima").lent_to, ["default"]);
    assert_eq!(of("plain").queues.len(), 1);
    assert_eq!(of("plain").queues[0].standing, Standing::Member);
    assert!(of("plain").lent_to.is_empty());
}

#[tokio::test]
async fn the_blocks_come_default_first_then_by_name_964() {
    let config = format!("{LENDING}\n[buses.extra]\n\n[queues.alpha]\nbuses = [\"extra\"]\n");
    let fleet = fleet(&config, &[("plain", 1), ("colima", 4), ("extra", 1)]);
    let reply = fleet.coordinator.queue().await.unwrap();
    let names: Vec<&str> = reply.queues.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(names, ["default", "alpha", "bench"]);
    let status = fleet.coordinator.fleet_status().await;
    let names: Vec<&str> = status.queues.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(names, ["default", "alpha", "bench"]);
}

#[tokio::test]
async fn the_fake_client_counts_a_starting_passenger_on_a_bus_row_like_the_coordinator_964() {
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let client = FakeClient::new(config);
    client.set_buses(vec![serde_json::from_value(serde_json::json!({
        "id": "id-mars",
        "hostname": "mars",
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 4_000_000_000u64, "memory_bytes": 16 * GIB},
        "reserved": null,
        "observed_at_ms": 1,
        "load": null,
    }))
    .unwrap()]);
    let request: PassengerRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let id = client.submit(&request).await.unwrap().ticket_id;
    client
        .set_state(id, PassengerState::Submitted, None)
        .unwrap();
    client
        .set_state(id, PassengerState::Starting, None)
        .unwrap();
    client.set_bus(id, "id-mars").unwrap();
    let reply = client.queue().await.unwrap();
    assert_eq!(reply.queues[0].buses[0].running, 1);
}

#[tokio::test]
async fn a_lender_whose_passenger_is_cancel_requested_on_the_bus_keeps_it_964() {
    let fleet = fleet(LENDING, &[("plain", 1), ("colima", 4)]);
    let bench = fleet.submit("bench", "bench", 1);
    fleet.tick().await;
    fleet.coordinator.cancel(&alice(), bench).unwrap();
    let state = fleet.coordinator.status(&alice(), bench).unwrap().state;
    assert_eq!(state, PassengerState::CancelRequested);
    let reply = fleet.coordinator.queue().await.unwrap();
    assert_eq!(
        standing_of(&reply, "default", "colima"),
        (Standing::Kept, Some("bench".into()))
    );
}

#[tokio::test]
async fn a_lender_with_any_outstanding_passenger_keeps_its_bus_like_dispatch_964() {
    for path in [
        vec![PassengerState::Submitted],
        vec![PassengerState::Submitted, PassengerState::PendingCapacity],
        vec![
            PassengerState::Submitted,
            PassengerState::Running,
            PassengerState::OutcomeUnknown,
        ],
        vec![PassengerState::Submitted, PassengerState::CancelRequested],
    ] {
        let mut config = DepotConfig::parse(LENDING).unwrap();
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        let client = FakeClient::new(config);
        client.set_buses(
            ["plain", "colima"]
                .iter()
                .map(|host| {
                    serde_json::from_value(serde_json::json!({
                        "id": host,
                        "hostname": host,
                        "platform": {"arch": "amd64"},
                        "eligible": true,
                        "availability": "ready",
                        "total": {"nano_cpus": 4_000_000_000u64, "memory_bytes": 16 * GIB},
                        "reserved": null,
                        "observed_at_ms": 1,
                        "load": null,
                    }))
                    .unwrap()
                })
                .collect(),
        );
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "bench"],
            "image": "rust",
            "queue": "bench",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        let id = client.submit(&request).await.unwrap().ticket_id;
        for step in &path {
            client.set_state(id, *step, None).unwrap();
        }
        let reply = client.queue().await.unwrap();
        assert_eq!(
            standing_of(&reply, "default", "colima"),
            (Standing::Kept, Some("bench".into())),
            "{path:?}"
        );
    }
}

const TWO_SPLIT: &str = "[buses.plain]\n[buses.colima]\n[queues.bench]\nbuses = [\"colima\"]\nmax_running_per_bus = 1\n";

#[tokio::test]
async fn each_block_counts_what_its_own_buses_can_start_974() {
    let fleet = fleet(TWO_SPLIT, &[("plain", 1), ("colima", 4)]);
    for key in ["d1", "d2"] {
        fleet.submit(key, "", 1);
    }
    for key in ["b1", "b2"] {
        fleet.submit(key, "bench", 1);
    }
    fleet.tick().await;
    let reply = fleet.coordinator.queue().await.unwrap();
    let startable = |name: &str| {
        reply
            .queues
            .iter()
            .find(|q| q.name == name)
            .unwrap()
            .startable_within_timeout
    };
    assert!(startable("default") > 0, "{reply:?}");
    assert_eq!(startable("bench"), 4 * startable("default"));
    assert_eq!(reply.startable_within_timeout, 5 * startable("default"));
}
