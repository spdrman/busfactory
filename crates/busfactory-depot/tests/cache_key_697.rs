use busfactory_depot_core::request::pr_key;
use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{ErrorCode, JobId, JobRequest, ResourceRequest};
use rusqlite::Connection;
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    config: DepotConfig,
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool() -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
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
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Pool {
        config,
        dir,
        clock,
        backend,
        coordinator,
    }
}

fn request(key: &str, extra: Value) -> JobRequest {
    let mut body = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 3600,
        "idempotency_key": key,
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn journal(pool: &Pool) -> Connection {
    Connection::open(pool.dir.path().join("state").join("journal.sqlite")).unwrap()
}

fn stored_key(pool: &Pool, job: JobId) -> Option<String> {
    journal(pool)
        .query_row(
            "SELECT cache_key FROM jobs WHERE id = ?1",
            [job.to_string()],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn a_submit_stores_the_key_on_the_job_and_records_the_key_697() {
    let pool = pool();
    let job = pool
        .coordinator
        .submit(
            &alice(),
            &request(
                "one",
                json!({"cache_key": pr_key("spdrman/busfactory", 12), "pr": 12, "repo": "spdrman/busfactory"}),
            ),
        )
        .unwrap()
        .job_id;
    assert_eq!(
        stored_key(&pool, job),
        Some(pr_key("spdrman/busfactory", 12))
    );
    let row: (String, String, String, Option<i64>, Option<String>) = journal(&pool)
        .query_row(
            "SELECT principal, platform, key, pr, repo FROM cache_keys",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(row.0, "alice");
    assert_eq!(row.1, "amd64");
    assert_eq!(row.2, pr_key("spdrman/busfactory", 12));
    assert_eq!(row.3, Some(12));
    assert_eq!(row.4.as_deref(), Some("spdrman/busfactory"));
}

#[test]
fn the_same_pr_number_in_two_repos_is_two_keys_with_their_own_repo_697() {
    let pool = pool();
    for (id, repo) in [("one", "acme/widgets"), ("two", "acme/gadgets")] {
        pool.coordinator
            .submit(
                &alice(),
                &request(
                    id,
                    json!({"cache_key": pr_key(repo, 12), "pr": 12, "repo": repo}),
                ),
            )
            .unwrap();
    }
    let rows: Vec<(String, String)> = journal(&pool)
        .prepare("SELECT key, repo FROM cache_keys ORDER BY repo")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            (pr_key("acme/gadgets", 12), "acme/gadgets".to_string()),
            (pr_key("acme/widgets", 12), "acme/widgets".to_string()),
        ]
    );
}

#[test]
fn two_jobs_on_a_key_share_one_key_row_and_other_principals_get_their_own_697() {
    let pool = pool();
    for (who, id) in [("alice", "one"), ("alice", "two"), ("bob", "three")] {
        pool.coordinator
            .submit(
                &Principal {
                    name: who.into(),
                    operator: false,
                },
                &request(id, json!({"cache_key": "feature-x"})),
            )
            .unwrap();
    }
    let rows: i64 = journal(&pool)
        .query_row("SELECT COUNT(*) FROM cache_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2);
}

#[test]
fn an_unkeyed_submit_stores_no_key_and_makes_no_key_row_697() {
    let pool = pool();
    let job = pool
        .coordinator
        .submit(&alice(), &request("one", json!({})))
        .unwrap()
        .job_id;
    assert_eq!(stored_key(&pool, job), None);
    let rows: i64 = journal(&pool)
        .query_row("SELECT COUNT(*) FROM cache_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn the_same_idempotency_key_with_another_cache_key_is_a_conflict_697() {
    let pool = pool();
    let first = request("same", json!({"cache_key": "feature-x"}));
    let job = pool.coordinator.submit(&alice(), &first).unwrap();
    let again = pool.coordinator.submit(&alice(), &first).unwrap();
    assert!(again.deduplicated);
    assert_eq!(again.job_id, job.job_id);
    let other = pool
        .coordinator
        .submit(
            &alice(),
            &request("same", json!({"cache_key": "feature-y"})),
        )
        .unwrap_err();
    assert_eq!(other.code, ErrorCode::IdempotencyConflict);
    let unkeyed = pool
        .coordinator
        .submit(&alice(), &request("same", json!({})))
        .unwrap_err();
    assert_eq!(unkeyed.code, ErrorCode::IdempotencyConflict);
}

#[test]
fn a_status_shows_the_key_the_job_was_submitted_with_697() {
    let pool = pool();
    let job = pool
        .coordinator
        .submit(&alice(), &request("one", json!({"cache_key": "feature-x"})))
        .unwrap()
        .job_id;
    let status = pool.coordinator.status(&alice(), job).unwrap();
    assert_eq!(
        serde_json::to_value(&status.request).unwrap()["cache_key"],
        "feature-x"
    );
}

#[test]
fn a_journal_from_an_older_release_is_refused_and_left_alone_697() {
    let pool = pool();
    let Pool {
        config,
        dir,
        clock,
        backend,
        coordinator,
    } = pool;
    drop(coordinator);
    let path = dir.path().join("state").join("journal.sqlite");
    for version in [1, 12, 17, 99] {
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        drop(db);
        let refused = Coordinator::open(config.clone(), None, backend.clone(), clock.clone())
            .err()
            .unwrap();
        assert_eq!(refused.code, ErrorCode::InvalidConfig);
        assert!(
            refused
                .message
                .contains("was written by an older release and has to be converted first"),
            "{version}: {}",
            refused.message
        );
        let db = Connection::open(&path).unwrap();
        let kept: u32 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(kept, version);
    }
}

#[test]
fn a_fresh_journal_starts_at_the_baseline_and_a_newer_one_is_refused_697() {
    let pool = pool();
    let Pool {
        config,
        dir,
        clock,
        backend,
        coordinator,
    } = pool;
    drop(coordinator);
    let path = dir.path().join("state").join("journal.sqlite");
    let db = Connection::open(&path).unwrap();
    let version: u32 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 100);
    db.pragma_update(None, "user_version", 101).unwrap();
    drop(db);
    let refused = Coordinator::open(config, None, backend, clock)
        .err()
        .unwrap();
    assert!(
        refused.message.contains("newer depot"),
        "{}",
        refused.message
    );
}
