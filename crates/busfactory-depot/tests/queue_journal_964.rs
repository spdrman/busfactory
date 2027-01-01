use std::path::Path;
use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{ErrorCode, PassengerRequest, ResourceRequest, TicketId};
use rusqlite::Connection;
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;
const FLEET: &str =
    "[fleet]\nname = \"home\"\n[buses.colima]\nlabels = [\"bench\"]\nexclusive = [\"bench\"]\n";
const PREVIOUS_BUILD: &str = include_str!("data/journal_100.sql");
const FINISHED: &str = "0195f000-0000-7000-8000-000000000001";
const WANTS_BENCH: &str = "0195f000-0000-7000-8000-000000000002";
const PLAIN: &str = "0195f000-0000-7000-8000-000000000003";

struct Rig {
    dir: tempfile::TempDir,
    coordinator: Arc<Coordinator>,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn journal(dir: &Path) -> std::path::PathBuf {
    dir.join("state").join("journal.sqlite")
}

fn open_in(dir: &Path, extra: &str) -> Arc<Coordinator> {
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "colima",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::parse(&format!("{FLEET}{extra}")).unwrap();
    config.server.state_dir = dir.join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    Coordinator::open(config, None, backend, clock).unwrap()
}

fn rig(extra: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = open_in(dir.path(), extra);
    Rig { dir, coordinator }
}

fn previous_build_rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    Connection::open(journal(dir.path()))
        .unwrap()
        .execute_batch(PREVIOUS_BUILD)
        .unwrap();
    let coordinator = open_in(dir.path(), "");
    Rig { dir, coordinator }
}

fn body(key: &str, extra: Value) -> PassengerRequest {
    let mut wanted = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    for (k, v) in extra.as_object().unwrap() {
        wanted[k] = v.clone();
    }
    serde_json::from_value(wanted).unwrap()
}

impl Rig {
    fn submit(&self, key: &str, extra: Value) -> TicketId {
        self.coordinator
            .submit(&alice(), &body(key, extra))
            .unwrap()
            .ticket_id
    }

    fn status(&self, id: impl ToString) -> Value {
        let id: TicketId = id.to_string().parse().unwrap();
        serde_json::to_value(self.coordinator.status(&alice(), id).unwrap()).unwrap()
    }

    fn queue_of(&self, id: impl ToString) -> Value {
        self.status(id)["queue"].clone()
    }

    fn column(&self, id: impl ToString) -> Option<String> {
        Connection::open(journal(self.dir.path()))
            .unwrap()
            .query_row(
                "SELECT queue FROM passengers WHERE id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .ok()
    }
}

#[test]
fn a_journal_from_the_previous_build_opens_migrates_and_lists_964() {
    let rig = previous_build_rig();
    let version: u32 = Connection::open(journal(rig.dir.path()))
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 102);
    assert_eq!(rig.queue_of(FINISHED), "default");
    assert_eq!(rig.queue_of(PLAIN), "default");
    assert_eq!(rig.status(PLAIN)["state"], "queued");
    assert_eq!(rig.status(FINISHED)["state"], "cancelled");
}

#[test]
fn the_unfinished_are_resolved_once_at_the_first_start_and_never_again_964() {
    let rig = previous_build_rig();
    assert_eq!(rig.queue_of(WANTS_BENCH), "bench");
    let Rig { dir, coordinator } = rig;
    drop(coordinator);
    Connection::open(journal(dir.path()))
        .unwrap()
        .execute("UPDATE passengers SET queue = 'default'", [])
        .unwrap();
    let again = Rig {
        coordinator: open_in(dir.path(), ""),
        dir,
    };
    assert_eq!(again.queue_of(WANTS_BENCH), "default");
}

#[test]
fn the_runbook_way_down_then_up_again_resolves_the_unfinished_once_more_966() {
    let rig = previous_build_rig();
    assert_eq!(rig.queue_of(WANTS_BENCH), "bench");
    let Rig { dir, coordinator } = rig;
    drop(coordinator);
    let runbook = include_str!("../../../docs/depot/RUNBOOK.md");
    let block = runbook
        .split("From 101")
        .nth(1)
        .expect("RUNBOOK has a From 101 block")
        .split("```sql")
        .nth(1)
        .expect("the From 101 block has its statements")
        .split("```")
        .next()
        .unwrap();
    let above = runbook
        .split("From 102")
        .nth(1)
        .expect("RUNBOOK has a From 102 block")
        .split("```sql")
        .nth(1)
        .expect("the From 102 block has its statements")
        .split("```")
        .next()
        .unwrap();
    let db = Connection::open(journal(dir.path())).unwrap();
    db.execute_batch(above).unwrap();
    db.execute_batch(block).unwrap();
    let version: u32 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 100);
    drop(db);
    let again = Rig {
        coordinator: open_in(dir.path(), ""),
        dir,
    };
    assert_eq!(again.queue_of(WANTS_BENCH), "bench");
}

#[test]
fn queue_bench_without_require_bench_lands_in_bench_964() {
    let rig = rig("");
    let id = rig.submit("a", json!({"queue": "bench"}));
    assert_eq!(rig.queue_of(id), "bench");
    assert_eq!(rig.column(id).as_deref(), Some("bench"));
}

#[test]
fn a_repeat_with_the_same_key_and_queue_is_deduplicated_and_another_queue_conflicts_964() {
    let rig = rig("");
    let first = rig.submit("a", json!({"queue": "bench"}));
    let again = rig
        .coordinator
        .submit(&alice(), &body("a", json!({"queue": "bench"})))
        .unwrap();
    assert!(again.deduplicated);
    assert_eq!(again.ticket_id, first);
    let other = rig
        .coordinator
        .submit(&alice(), &body("a", json!({"queue": "default"})))
        .unwrap_err();
    assert_eq!(other.code, ErrorCode::IdempotencyConflict);
    let bare = rig
        .coordinator
        .submit(&alice(), &body("a", json!({})))
        .unwrap();
    assert!(bare.deduplicated);
}

#[test]
fn a_body_with_no_queue_resolves_from_requires_then_profile_then_default_964() {
    let rig = rig(
        "[buses.mars]\n[queues.e2e]\nbuses = [\"colima\"]\n[profiles.pw]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 600\nqueue = \"e2e\"\n",
    );
    let by_profile = rig.submit("p", json!({"profile": "pw"}));
    let plain = rig.submit("d", json!({}));
    assert_eq!(rig.queue_of(by_profile), "e2e");
    assert_eq!(rig.queue_of(plain), "default");
    let derived = self::rig("");
    let by_requires = derived.submit("r", json!({"requires": ["bench"]}));
    let plain = derived.submit("d", json!({}));
    assert_eq!(derived.queue_of(by_requires), "bench");
    assert_eq!(derived.queue_of(plain), "default");
}

#[test]
fn a_status_body_never_has_request_queue_and_the_stored_request_has_no_queue_key_964() {
    let rig = rig("");
    let id = rig.submit("a", json!({"queue": "bench"}));
    assert!(rig.status(id)["request"].get("queue").is_none());
    let stored: String = Connection::open(journal(rig.dir.path()))
        .unwrap()
        .query_row(
            "SELECT request FROM passengers WHERE id = ?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!stored.contains("queue\""), "{stored}");
}

#[test]
fn an_unknown_queue_is_invalid_argument_and_lists_the_queues_964() {
    let rig = rig("");
    let e = rig
        .coordinator
        .submit(&alice(), &body("a", json!({"queue": "nowhere"})))
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    assert!(
        e.message.contains("bench") && e.message.contains("default"),
        "{}",
        e.message
    );
}
