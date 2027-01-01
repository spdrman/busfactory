use std::path::Path;
use std::sync::Arc;

use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::ResourceRequest;
use rusqlite::Connection;

const GIB: u64 = 1 << 30;
const PREVIOUS_BUILD: &str = include_str!("data/journal_100.sql");
const NAMED_QUEUES: &str =
    "ALTER TABLE passengers ADD COLUMN queue TEXT NOT NULL DEFAULT 'default';
    CREATE INDEX passengers_queue ON passengers (queue);
    PRAGMA user_version = 101;";

fn journal(dir: &Path) -> std::path::PathBuf {
    dir.join("state").join("journal.sqlite")
}

fn open_in(dir: &Path) {
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus(
        "colima",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = DepotConfig::default();
    config.fleet.name = "home".into();
    config.server.state_dir = dir.join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    drop(Coordinator::open(config, None, backend, clock).unwrap());
}

fn previous_build(at: u32) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    let db = Connection::open(journal(dir.path())).unwrap();
    db.execute_batch(PREVIOUS_BUILD).unwrap();
    if at == 101 {
        db.execute_batch(NAMED_QUEUES).unwrap();
    }
    dir
}

fn version(dir: &Path) -> u32 {
    Connection::open(journal(dir))
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

fn names(dir: &Path, kind: &str) -> Vec<String> {
    let db = Connection::open(journal(dir)).unwrap();
    let mut statement = db
        .prepare("SELECT name FROM sqlite_master WHERE type = ?1 ORDER BY name")
        .unwrap();
    statement
        .query_map([kind], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn columns(dir: &Path) -> Vec<String> {
    let db = Connection::open(journal(dir)).unwrap();
    let mut statement = db.prepare("PRAGMA table_info(passengers)").unwrap();
    statement
        .query_map([], |r| r.get(1))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn meta_keys(dir: &Path) -> Vec<String> {
    let db = Connection::open(journal(dir)).unwrap();
    let mut statement = db.prepare("SELECT key FROM meta ORDER BY key").unwrap();
    statement
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn count(dir: &Path, table: &str) -> i64 {
    Connection::open(journal(dir))
        .unwrap()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn down_from_102() -> String {
    include_str!("../../../docs/depot/RUNBOOK.md")
        .split("**From 102**")
        .nth(1)
        .expect("RUNBOOK has a From 102 block")
        .split("```sql")
        .nth(1)
        .expect("the From 102 block has its statements")
        .split("```")
        .next()
        .unwrap()
        .to_string()
}

#[test]
fn a_journal_the_previous_build_wrote_at_101_migrates_to_102_with_its_rows_993() {
    let dir = previous_build(101);
    let passengers = count(dir.path(), "passengers");
    assert!(passengers > 0);
    open_in(dir.path());
    assert_eq!(version(dir.path()), 102);
    assert_eq!(count(dir.path(), "passengers"), passengers);
    let indexes = names(dir.path(), "index");
    for wanted in ["trips_finished", "trips_started", "passengers_created"] {
        assert!(
            indexes.contains(&wanted.to_string()),
            "{wanted} in {indexes:?}"
        );
    }
    let columns = columns(dir.path());
    assert!(columns.contains(&"expected_run_ms".to_string()));
    assert!(columns.contains(&"submit_group".to_string()));
    let unset: i64 = Connection::open(journal(dir.path()))
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM passengers WHERE expected_run_ms IS NOT NULL OR submit_group IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unset, 0);
}

#[test]
fn a_journal_from_100_goes_through_101_to_102_in_one_start_993() {
    let dir = previous_build(100);
    open_in(dir.path());
    assert_eq!(version(dir.path()), 102);
    assert!(columns(dir.path()).contains(&"queue".to_string()));
}

#[test]
fn the_runbook_way_down_from_102_leaves_101_with_no_stray_rows_and_goes_up_again_993() {
    let dir = previous_build(101);
    open_in(dir.path());
    let keys = meta_keys(dir.path());
    let passengers = count(dir.path(), "passengers");
    let trips = count(dir.path(), "trips");
    let indexes_at_102 = names(dir.path(), "index");

    Connection::open(journal(dir.path()))
        .unwrap()
        .execute_batch(&down_from_102())
        .unwrap();
    assert_eq!(version(dir.path()), 101);
    assert_eq!(meta_keys(dir.path()), keys);
    let indexes = names(dir.path(), "index");
    for gone in ["trips_finished", "trips_started", "passengers_created"] {
        assert!(!indexes.contains(&gone.to_string()), "{gone}");
    }
    assert!(indexes.contains(&"passengers_queue".to_string()));
    let columns = columns(dir.path());
    assert!(!columns.contains(&"expected_run_ms".to_string()));
    assert!(!columns.contains(&"submit_group".to_string()));
    assert!(columns.contains(&"queue".to_string()));
    assert_eq!(count(dir.path(), "passengers"), passengers);
    assert_eq!(count(dir.path(), "trips"), trips);

    open_in(dir.path());
    assert_eq!(version(dir.path()), 102);
    assert_eq!(names(dir.path(), "index"), indexes_at_102);
    assert_eq!(count(dir.path(), "passengers"), passengers);
}

#[test]
fn thirty_thousand_passengers_migrate_and_fold_in_one_tick_993() {
    let dir = previous_build(100);
    let now: u64 = 1_800_000_000_000;
    {
        let db = Connection::open(journal(dir.path())).unwrap();
        db.execute_batch("BEGIN").unwrap();
        for n in 0..30_000u64 {
            let created = now - 80_000_000 + n * 2_600;
            db.execute(
                "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'ci', ?1, '{}', ?1, ?2)",
                rusqlite::params![format!("p{n}"), created as i64],
            )
            .unwrap();
            db.execute(
                "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, started_ms, finished_ms) VALUES (?1, ?1, 1, 'succeeded', ?2, ?3, ?4, ?3)",
                rusqlite::params![
                    format!("p{n}"),
                    created as i64,
                    (created + 5_000) as i64,
                    (created + 1_000) as i64
                ],
            )
            .unwrap();
        }
        db.execute_batch("COMMIT").unwrap();
    }
    let clock = Arc::new(FakeClock::at(now));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    let mut config = DepotConfig::default();
    config.fleet.name = "home".into();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let opened = std::time::Instant::now();
    let coordinator = Coordinator::open(config, None, backend, clock.clone()).unwrap();
    eprintln!("migration of 30000 passengers took {:?}", opened.elapsed());
    assert_eq!(version(dir.path()), 102);

    let first = std::time::Instant::now();
    coordinator.sample().unwrap();
    eprintln!(
        "first tick over 30000 passengers took {:?}",
        first.elapsed()
    );
    clock.advance(60_000);
    let next = std::time::Instant::now();
    coordinator.sample().unwrap();
    eprintln!("next tick over 30000 passengers took {:?}", next.elapsed());
    let day = coordinator.series("24h", None).unwrap();
    assert_eq!(day.points.iter().map(|p| p.accepted).sum::<u32>(), 30_000);
    assert!(next.elapsed() < std::time::Duration::from_secs(30));
}
