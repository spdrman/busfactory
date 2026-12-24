use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::commands::worker_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, JobSpec, Node, Profile};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::worker::{disk_from_labels, DiskInfo};
use busfactory_depot_core::{Availability, Blocker, ErrorCode, JobId, JobRequest, JobState, ResourceRequest};

const GIB: u64 = 1 << 30;

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

struct Pool {
    _dir: tempfile::TempDir,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
}

fn pool_with(change: impl FnOnce(&mut DepotConfig)) -> Pool {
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
    config.nodes.insert(
        "w1".into(),
        Node {
            disk: Some("20GiB".into()),
            ..Node::default()
        },
    );
    change(&mut config);
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    Pool {
        _dir: dir,
        backend,
        coordinator,
    }
}

fn request(key: &str, disk_gib: Option<u64>) -> JobRequest {
    serde_json::from_value(serde_json::json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
        "disk_bytes": disk_gib.map(|g| g * GIB),
    }))
    .unwrap()
}

impl Pool {
    fn submit(&self, key: &str, disk_gib: Option<u64>) -> JobId {
        self.coordinator
            .submit(&alice(), &request(key, disk_gib))
            .unwrap()
            .job_id
    }

    fn state(&self, job: JobId) -> JobState {
        self.coordinator.status(&alice(), job).unwrap().state
    }

    async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_nodes_disk_budget_is_reserved_by_each_job_and_never_oversold() {
    let pool = pool_with(|_| {});
    let jobs: Vec<JobId> = ["a", "b", "c"]
        .iter()
        .map(|k| pool.submit(k, Some(8)))
        .collect();
    pool.tick().await;
    assert_eq!(pool.state(jobs[0]), JobState::Running);
    assert_eq!(pool.state(jobs[1]), JobState::Running);
    assert_eq!(pool.state(jobs[2]), JobState::Queued);
    assert_eq!(pool.backend.creates(), 2);
    let placement = pool
        .coordinator
        .status(&alice(), jobs[2])
        .unwrap()
        .placement
        .unwrap();
    assert!(placement.nodes.iter().any(|n| n.worker == "w1"
        && n.blockers.iter().any(|b| matches!(b, Blocker::Disk { .. }))));

    let name = busfactory_depot_core::backend::service_name("local", jobs[0], 1);
    pool.backend.finish(&name, 0);
    pool.tick().await;
    assert_eq!(pool.state(jobs[2]), JobState::Running);
}

#[tokio::test]
async fn a_job_without_a_disk_request_reserves_none() {
    let pool = pool_with(|_| {});
    for key in ["a", "b", "c", "d"] {
        pool.submit(key, None);
    }
    pool.tick().await;
    assert_eq!(pool.backend.creates(), 4);
}

#[tokio::test]
async fn a_job_bigger_than_every_budget_is_unschedulable_and_says_disk() {
    let pool = pool_with(|_| {});
    let job = pool.submit("big", Some(30));
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Unschedulable);
    let why = pool
        .coordinator
        .status(&alice(), job)
        .unwrap()
        .reason
        .unwrap();
    assert!(why.contains("disk"), "{why}");
    assert_eq!(pool.backend.creates(), 0);
}

#[tokio::test]
async fn the_workers_list_shows_the_budget_and_what_is_reserved() {
    let pool = pool_with(|_| {});
    pool.submit("a", Some(8));
    pool.submit("b", Some(4));
    pool.tick().await;
    let reply = pool.coordinator.workers().await;
    let disk = reply.workers[0].disk.expect("a disk view");
    assert_eq!(disk.budget, Some(20 * GIB));
    assert_eq!(disk.reserved, 12 * GIB);
    let lines = worker_lines(&reply);
    assert!(lines[0].contains("DISK"), "{}", lines[0]);
    assert!(lines[1].contains("12GiB/20GiB"), "{}", lines[1]);
}

#[tokio::test]
async fn a_node_below_the_free_space_floor_takes_no_new_jobs_and_says_why() {
    let pool = pool_with(|_| {});
    pool.backend.set_disk("w1", 5 * GIB, 100 * GIB);
    let job = pool.submit("a", None);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);
    assert_eq!(pool.backend.creates(), 0);
    let reply = pool.coordinator.workers().await;
    assert_eq!(reply.workers[0].availability, Availability::Draining);
    let why = reply.workers[0].availability_reason.clone().unwrap();
    assert!(why.contains("5GiB") && why.contains("floor"), "{why}");

    pool.backend.set_disk("w1", 50 * GIB, 100 * GIB);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Running);
}

#[tokio::test]
async fn the_floor_is_a_percentage_and_a_byte_count_and_either_one_trips_it() {
    let pool = pool_with(|c| {
        c.limits.disk_floor_percent = 30;
        c.limits.disk_floor_bytes = "1GiB".into();
    });
    pool.backend.set_disk("w1", 25 * GIB, 100 * GIB);
    let job = pool.submit("a", None);
    pool.tick().await;
    assert_eq!(pool.state(job), JobState::Queued);

    let by_bytes = pool_with(|c| {
        c.limits.disk_floor_percent = 1;
        c.limits.disk_floor_bytes = "30GiB".into();
    });
    by_bytes.backend.set_disk("w1", 25 * GIB, 1000 * GIB);
    let job = by_bytes.submit("a", None);
    by_bytes.tick().await;
    assert_eq!(by_bytes.state(job), JobState::Queued);
}

#[test]
fn the_floor_names_the_numbers_and_unknown_space_never_blocks() {
    let known = DiskInfo {
        free: Some(5 * GIB),
        total: Some(100 * GIB),
        ..Default::default()
    };
    let why = known.below_floor(10, 2 * GIB).unwrap();
    assert!(
        why.contains("5GiB") && why.contains("100GiB") && why.contains("10%"),
        "{why}"
    );
    assert_eq!(known.below_floor(4, 2 * GIB), None);
    assert_eq!(DiskInfo::default().below_floor(90, 90 * GIB), None);
}

#[test]
fn the_free_space_comes_from_node_labels() {
    let labels = std::collections::HashMap::from([
        ("depot.disk_free".to_string(), (7 * GIB).to_string()),
        ("depot.disk_total".to_string(), (70 * GIB).to_string()),
    ]);
    let disk = disk_from_labels(&labels).unwrap();
    assert_eq!((disk.free, disk.total), (Some(7 * GIB), Some(70 * GIB)));
    let broken =
        std::collections::HashMap::from([("depot.disk_free".to_string(), "lots".to_string())]);
    assert_eq!(disk_from_labels(&broken), None);
    assert_eq!(disk_from_labels(&Default::default()), None);
}

#[test]
fn a_profile_or_a_flag_carries_the_disk_and_the_pool_can_cap_it() {
    let mut config = DepotConfig::default();
    config.profiles.insert(
        "heavy".into(),
        Profile {
            cpu: "2".into(),
            memory: "4GiB".into(),
            reserve_memory: None,
            execution_timeout_seconds: 600,
            image: None,
            disk: Some("10GiB".into()),
            requires: Vec::new(),
            caches: Vec::new(),
            gpus: 0,
        retries: 0,
        cache_key: None,
        platform: None,
        disk_use: Default::default(),
        },
    );
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let spec = |disk: Option<&str>| JobSpec {
        argv: vec!["true".into()],
        profile: Some("heavy".into()),
        disk: disk.map(str::to_owned),
        ..Default::default()
    };
    assert_eq!(
        config.request(spec(None)).unwrap().disk_bytes,
        Some(10 * GIB)
    );
    assert_eq!(
        config.request(spec(Some("3GiB"))).unwrap().disk_bytes,
        Some(3 * GIB)
    );
    let bad = config.request(spec(Some("lots"))).unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidResourceRequest);

    config.limits.max_disk = Some("5GiB".into());
    let over = config.request(spec(None)).unwrap();
    assert_eq!(
        config.admit(&over).unwrap_err().code,
        ErrorCode::ResourceCapExceeded
    );
    let fine = config.request(spec(Some("5GiB"))).unwrap();
    assert!(config.admit(&fine).is_ok());
}

#[test]
fn a_budget_that_is_not_a_size_is_a_config_error() {
    let error = DepotConfig::parse("[nodes.mercury]\ndisk = \"lots\"\n").unwrap_err();
    assert!(error.message.contains("nodes.mercury"), "{}", error.message);
    assert!(DepotConfig::parse("[nodes.mercury]\ndisk = \"80GiB\"\n").is_ok());
    let floor = DepotConfig::parse("[limits]\ndisk_floor_percent = 101\n").unwrap_err();
    assert!(
        floor.message.contains("disk_floor_percent"),
        "{}",
        floor.message
    );
}
