use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::api::ListQuery;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{JobId, JobRequest, JobState};
use rusqlite::Connection;

const FIRST: &str = "01a2aa59-9edc-7407-9c09-92e0a525eb32";
const SECOND: &str = "01a2aa59-9eef-7007-b19d-e45e50030e64";

fn journal_sql() -> String {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../../fixtures/lexicon-0.4.1/journal.sql",
    ]
    .iter()
    .collect();
    std::fs::read_to_string(path).unwrap()
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn open(state: &std::path::Path) -> Arc<Coordinator> {
    let clock = Arc::new(FakeClock::at(1_700_000_010_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DevqConfig::default();
    config.server.state_dir = state.to_path_buf();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    Coordinator::open(config, None, backend, clock).unwrap()
}

fn objects(db: &Connection) -> BTreeSet<(String, String)> {
    let mut stmt = db
        .prepare("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn a_journal_the_17_migrations_build_has_the_tables_and_columns_of_0_4_1() {
    let state = tempfile::tempdir().unwrap();
    drop(open(state.path()));
    let fresh = Connection::open(state.path().join("journal.sqlite")).unwrap();
    let version: i64 = fresh
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 17);

    let old = Connection::open_in_memory().unwrap();
    old.execute_batch(&format!("PRAGMA foreign_keys = OFF;\n{}", journal_sql()))
        .unwrap();
    assert_eq!(objects(&fresh), objects(&old));
}

#[test]
fn a_journal_written_by_0_4_1_opens_and_its_jobs_read_back() {
    let state = tempfile::tempdir().unwrap();
    let db = Connection::open(state.path().join("journal.sqlite")).unwrap();
    db.execute_batch(&format!("PRAGMA foreign_keys = OFF;\n{}", journal_sql()))
        .unwrap();
    drop(db);

    let coordinator = open(state.path());
    let first: JobId = FIRST.parse().unwrap();
    let second: JobId = SECOND.parse().unwrap();
    let done = coordinator.status(&alice(), first).unwrap();
    assert_eq!(done.state, JobState::Succeeded);
    let waiting = coordinator.status(&alice(), second).unwrap();
    assert_eq!(waiting.state, JobState::Queued);

    let request: JobRequest = serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "execution_timeout_seconds": 600,
        "idempotency_key": "first",
        "agent": "fixture-agent",
        "project": "fixture-project",
    }))
    .unwrap();
    assert_eq!(
        coordinator.submit(&alice(), &request).unwrap().job_id,
        first
    );

    let page = coordinator.list(&alice(), &ListQuery::default()).unwrap();
    assert_eq!(page.jobs.len(), 2);
}
