use std::path::Path;

use busfactory_devq::cli::{Action, DevqCli};
use busfactory_devq::commands::run_with;
use busfactory_devq::pool_report::{build, collect, FlagKind, PoolReport};
use busfactory_devq_core::api::{
    CacheChain, CacheCopy, CacheKeyInfo, CacheLeftover, CacheStatus, PoolStatus, QueueResponse,
    Spread, WorkerUse, WorkersResponse,
};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake_client::FakeClient;
use busfactory_devq_core::worker::NodeLoad;
use busfactory_devq_core::{
    Arch, ErrorCode, JobRequest, JobState, JobStatus, Platform, ResourceRequest, WorkerInfo,
};
use clap::Parser;
use serde_json::json;

const MINUTE: u64 = 60_000;
const NOW: u64 = 10_000_000;
const GIB: u64 = 1 << 30;

fn worker(host: &str, arch: &str, reserved: Option<(u64, u64)>, load: Option<NodeLoad>) -> WorkerInfo {
    serde_json::from_value(json!({
        "id": format!("id-{host}"),
        "hostname": host,
        "platform": {"arch": arch},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 4_000_000_000u64, "memory_bytes": 16 * GIB},
        "reserved": reserved.map(|(cpus, gib)| json!({
            "nano_cpus": cpus * 1_000_000_000,
            "memory_bytes": gib * GIB,
        })),
        "observed_at_ms": NOW,
        "load": load,
    }))
    .unwrap()
}

fn workers(list: Vec<WorkerInfo>) -> WorkersResponse {
    WorkersResponse {
        workers: list,
        observed_at_ms: NOW,
        backend_healthy: true,
        ..WorkersResponse::default()
    }
}

struct Seen<'a> {
    arch: Arch,
    state: JobState,
    worker: Option<&'a str>,
    created: u64,
    started: Option<u64>,
    finished: Option<u64>,
}

async fn job(seen: Seen<'_>) -> JobStatus {
    let client = FakeClient::default();
    let request: JobRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    let id = client.submit(&request).await.unwrap().job_id;
    let mut status = client.status(id).await.unwrap();
    status.request.platform = Platform { arch: seen.arch };
    status.state = seen.state;
    status.attempt.state = seen.state;
    status.attempt.worker_id = seen.worker.map(|w| format!("id-{w}"));
    status.attempt.created_at_ms = seen.created;
    status.attempt.started_at_ms = seen.started;
    status.attempt.finished_at_ms = seen.finished;
    status
}

async fn finished_on(host: &str, minutes_ago: u64) -> JobStatus {
    job(Seen {
        arch: Arch::Amd64,
        state: JobState::Succeeded,
        worker: Some(host),
        created: NOW - (minutes_ago + 5) * MINUTE,
        started: Some(NOW - (minutes_ago + 4) * MINUTE),
        finished: Some(NOW - minutes_ago * MINUTE),
    })
    .await
}

async fn queued(arch: Arch) -> JobStatus {
    job(Seen { arch, state: JobState::Queued, worker: None, created: NOW - MINUTE, started: None, finished: None }).await
}

fn report(workers_: Vec<WorkerInfo>, jobs: &[JobStatus]) -> PoolReport {
    build(NOW, &workers(workers_), &QueueResponse::default(), &PoolStatus::default(), None, jobs)
}

fn flags(report: &PoolReport, kind: FlagKind) -> Vec<(Option<&str>, &str)> {
    report
        .flags
        .iter()
        .filter(|f| f.kind == kind)
        .map(|f| (f.node.as_deref(), f.message.as_str()))
        .collect()
}

#[test]
fn a_node_shows_what_is_reserved_next_to_what_is_measured_741() {
    let load = NodeLoad { cpu_pct: 40, io_pct: 5, memory_pct: 10, load1_x100: 150 };
    let report = report(vec![worker("mars", "amd64", Some((2, 4)), Some(load))], &[]);
    let node = &report.nodes[0];
    assert_eq!(node.hostname, "mars");
    assert_eq!(node.arch, "amd64");
    assert_eq!(node.capacity, ResourceRequest { nano_cpus: 4_000_000_000, memory_bytes: 16 * GIB });
    assert_eq!(node.reserved, Some(ResourceRequest { nano_cpus: 2_000_000_000, memory_bytes: 4 * GIB }));
    assert_eq!((node.reserved_cpu_percent, node.reserved_memory_percent), (Some(50), Some(25)));
    assert_eq!(node.measured, Some(load));
}

#[test]
fn a_node_that_reports_nothing_has_no_reserved_and_no_measured_741() {
    let report = report(vec![worker("mars", "amd64", None, None)], &[]);
    let node = &report.nodes[0];
    assert_eq!((node.reserved, node.reserved_cpu_percent, node.reserved_memory_percent), (None, None, None));
    assert_eq!(node.measured, None);
}

#[test]
fn what_binds_first_comes_from_the_pool_status_741() {
    let pool = PoolStatus {
        workers: vec![WorkerUse {
            id: "id-mars".into(),
            hostname: "mars".into(),
            capacity: ResourceRequest::default(),
            reserved: None,
            binds_first: Some("memory".into()),
        }],
        ..PoolStatus::default()
    };
    let report = build(NOW, &workers(vec![worker("mars", "amd64", Some((1, 15)), None)]), &QueueResponse::default(), &pool, None, &[]);
    assert_eq!(report.nodes[0].binds_first.as_deref(), Some("memory"));
}

#[test]
fn nodes_come_out_sorted_by_hostname_so_two_reports_diff_cleanly_741() {
    let list = vec![worker("mercury", "arm64", None, None), worker("mars", "amd64", None, None)];
    let first = report(list.clone(), &[]);
    let hosts: Vec<&str> = first.nodes.iter().map(|n| n.hostname.as_str()).collect();
    assert_eq!(hosts, ["mars", "mercury"]);
    let second = report(list.into_iter().rev().collect(), &[]);
    assert_eq!(serde_json::to_string(&first).unwrap(), serde_json::to_string(&second).unwrap());
}

#[test]
fn queue_waits_and_run_times_sit_side_by_side_741() {
    let spread = |p50, p95| Spread { count: 4, p50, p95 };
    let pool = PoolStatus {
        queue_wait_ms_hour: spread(1_000, 9_000),
        queue_wait_ms_day: spread(2_000, 8_000),
        run_time_ms_hour: spread(60_000, 90_000),
        run_time_ms_day: spread(70_000, 95_000),
        oldest_pending_age_ms: Some(12_345),
        ..PoolStatus::default()
    };
    let report = build(NOW, &workers(vec![]), &QueueResponse::default(), &pool, None, &[]);
    assert_eq!(report.waits.queue_wait_ms_hour, spread(1_000, 9_000));
    assert_eq!(report.waits.queue_wait_ms_day, spread(2_000, 8_000));
    assert_eq!(report.waits.run_time_ms_hour, spread(60_000, 90_000));
    assert_eq!(report.waits.run_time_ms_day, spread(70_000, 95_000));
    assert_eq!(report.queue.oldest_pending_age_ms, Some(12_345));
}

#[tokio::test]
async fn jobs_are_counted_per_arch_over_fifteen_minutes_and_the_hour_741() {
    let on = |arch, created_ago: u64, started_ago: Option<u64>, finished_ago: Option<u64>| Seen {
        arch,
        state: JobState::Succeeded,
        worker: None,
        created: NOW - created_ago * MINUTE,
        started: started_ago.map(|m| NOW - m * MINUTE),
        finished: finished_ago.map(|m| NOW - m * MINUTE),
    };
    let jobs = vec![
        job(on(Arch::Amd64, 5, Some(4), Some(1))).await,
        job(on(Arch::Amd64, 30, Some(29), Some(20))).await,
        job(on(Arch::Amd64, 50, Some(45), Some(40))).await,
        job(on(Arch::Arm64, 10, Some(9), Some(2))).await,
        job(on(Arch::Arm64, 90, Some(80), Some(70))).await,
    ];
    let report = report(vec![], &jobs);
    let amd = &report.jobs["amd64"];
    assert_eq!((amd.last_15m.submitted, amd.last_15m.started, amd.last_15m.finished), (1, 1, 1));
    assert_eq!((amd.last_hour.submitted, amd.last_hour.started, amd.last_hour.finished), (3, 3, 3));
    let arm = &report.jobs["arm64"];
    assert_eq!((arm.last_15m.submitted, arm.last_15m.started, arm.last_15m.finished), (1, 1, 1));
    assert_eq!((arm.last_hour.submitted, arm.last_hour.started, arm.last_hour.finished), (1, 1, 1));
}

#[tokio::test]
async fn both_archs_are_always_in_the_document_and_running_and_queued_are_counted_741() {
    let running = job(Seen {
        arch: Arch::Arm64,
        state: JobState::Running,
        worker: Some("mercury"),
        created: NOW - 3 * MINUTE,
        started: Some(NOW - 2 * MINUTE),
        finished: None,
    })
    .await;
    let report = report(vec![], &[running, queued(Arch::Arm64).await, queued(Arch::Arm64).await]);
    assert_eq!(report.jobs.keys().collect::<Vec<_>>(), ["amd64", "arm64"]);
    assert_eq!((report.jobs["arm64"].running_now, report.jobs["arm64"].queued_now), (1, 2));
    assert_eq!((report.jobs["amd64"].running_now, report.jobs["amd64"].queued_now), (0, 0));
}

#[tokio::test]
async fn an_idle_node_beside_a_memory_bound_one_is_flagged_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "amd64", Some((1, 15)), None)];
    let report = report(list, &[finished_on("mars", 40).await]);
    let found = flags(&report, FlagKind::IdleNode);
    assert_eq!(found.len(), 1, "{:?}", report.flags);
    assert_eq!(found[0].0, Some("mars"));
    assert!(found[0].1.contains("mercury") && found[0].1.contains("memory"), "{}", found[0].1);
    assert_eq!(report.nodes.iter().find(|n| n.hostname == "mars").unwrap().idle_ms, Some(40 * MINUTE));
}

#[tokio::test]
async fn an_idle_node_while_jobs_of_its_arch_wait_is_flagged_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None)];
    let report = report(list, &[queued(Arch::Amd64).await]);
    let found = flags(&report, FlagKind::IdleNode);
    assert_eq!(found.len(), 1, "{:?}", report.flags);
    assert!(found[0].1.contains("wait"), "{}", found[0].1);
}

#[tokio::test]
async fn jobs_waiting_for_another_arch_do_not_blame_an_idle_node_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None)];
    let report = report(list, &[queued(Arch::Arm64).await]);
    assert!(flags(&report, FlagKind::IdleNode).is_empty());
}

#[tokio::test]
async fn an_idle_node_in_a_quiet_pool_is_not_a_problem_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "amd64", Some((1, 4)), None)];
    assert!(flags(&report(list, &[]), FlagKind::IdleNode).is_empty());
}

#[tokio::test]
async fn a_node_idle_for_less_than_thirty_minutes_is_not_flagged_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "amd64", Some((1, 15)), None)];
    let report = report(list, &[finished_on("mars", 29).await]);
    assert!(flags(&report, FlagKind::IdleNode).is_empty());
}

#[tokio::test]
async fn a_node_with_a_running_job_is_not_idle_741() {
    let running = job(Seen {
        arch: Arch::Amd64,
        state: JobState::Running,
        worker: Some("mars"),
        created: NOW - 50 * MINUTE,
        started: Some(NOW - 49 * MINUTE),
        finished: None,
    })
    .await;
    let list = vec![worker("mars", "amd64", None, None), worker("mercury", "amd64", Some((1, 15)), None)];
    let report = report(list, &[running]);
    assert!(flags(&report, FlagKind::IdleNode).is_empty());
    let mars = report.nodes.iter().find(|n| n.hostname == "mars").unwrap();
    assert_eq!((mars.running_jobs, mars.idle_ms), (1, None));
}

#[test]
fn a_node_that_never_ran_anything_in_the_hour_is_idle_for_the_whole_hour_741() {
    let report = report(vec![worker("mars", "amd64", Some((0, 0)), None)], &[]);
    assert_eq!(report.nodes[0].idle_ms, Some(60 * MINUTE));
}

#[test]
fn a_long_cache_chain_is_flagged_and_a_short_one_is_not_741() {
    let chain = |key: &str, waiting, oldest_wait_ms| CacheChain {
        principal: "local".into(),
        cache_key: key.into(),
        platform: Platform { arch: Arch::Amd64 },
        waiting,
        oldest_wait_ms,
    };
    let queue = QueueResponse {
        cache_chains: vec![chain("pr-7", 3, MINUTE), chain("pr-8", 2, MINUTE), chain("pr-9", 1, 11 * MINUTE)],
        ..QueueResponse::default()
    };
    let report = build(NOW, &workers(vec![]), &queue, &PoolStatus::default(), None, &[]);
    let keys: Vec<Option<&str>> = report
        .flags
        .iter()
        .filter(|f| f.kind == FlagKind::CacheKeyChain)
        .map(|f| f.cache_key.as_deref())
        .collect();
    assert_eq!(keys, [Some("pr-7"), Some("pr-9")]);
    assert_eq!(report.queue.cache_chains.len(), 3);
}

#[tokio::test]
async fn leftovers_name_the_cache_volumes_and_the_containers_741() {
    let mut stuck = finished_on("mars", 5).await;
    stuck.attempt.leftover_note = Some("the container did not stop".into());
    let cache = CacheStatus {
        keys: vec![],
        leftovers: vec![CacheLeftover { node: "mars".into(), volume: "devq-keep-x".into() }],
        over_budget: vec![],
        idle_days: 7,
        max_bytes_per_node: 0,
        engine_nodes: None,
    };
    let report = build(NOW, &workers(vec![]), &QueueResponse::default(), &PoolStatus::default(), Some(&cache), &[stuck.clone(), finished_on("mars", 6).await]);
    assert_eq!(report.leftovers.cache_volumes, cache.leftovers);
    assert_eq!(report.leftovers.containers.len(), 1);
    assert_eq!(report.leftovers.containers[0].job, stuck.id);
    assert_eq!(report.leftovers.containers[0].note, "the container did not stop");
}

#[test]
fn pending_removals_count_stuck_containers_and_cache_keys_being_destroyed_741() {
    let key = |name: &str, destroying: Option<u64>| CacheKeyInfo {
        principal: "local".into(),
        key: name.into(),
        platform: "amd64".into(),
        pr: None,
        repo: None,
        state: "clean".into(),
        generation: 1,
        last_used_ms: 1,
        busy: false,
        destroy_started_ms: destroying,
        copies: vec![CacheCopy { node: "mars".into(), volume: format!("v-{name}"), bytes: 1, doomed: destroying.is_some(), last_used_ms: 1 }],
    };
    let cache = CacheStatus {
        keys: vec![key("stays", None), key("goes", Some(NOW - 5 * MINUTE))],
        leftovers: vec![],
        over_budget: vec![],
        idle_days: 7,
        max_bytes_per_node: 0,
        engine_nodes: None,
    };
    let pool = PoolStatus { stuck_removals: 2, ..PoolStatus::default() };
    let report = build(NOW, &workers(vec![]), &QueueResponse::default(), &pool, Some(&cache), &[]);
    assert_eq!(report.pending_removals.stuck_container_removals, 2);
    assert_eq!(report.pending_removals.cache_keys.len(), 1);
    assert_eq!(report.pending_removals.cache_keys[0].key, "goes");
    assert_eq!(report.pending_removals.cache_keys[0].started_ms, Some(NOW - 5 * MINUTE));
    assert_eq!(report.pending_removals.cache_keys[0].nodes, ["mars"]);
}

#[test]
fn slow_passes_the_hold_and_the_last_pass_are_carried_over_741() {
    let pool = PoolStatus { pass_duration_ms: Some(812), ..PoolStatus::default() };
    let queue = QueueResponse {
        slow_passes: Some("reconcile passes have been over budget".into()),
        held: Some("held: control plane degraded".into()),
        ..QueueResponse::default()
    };
    let report = build(NOW, &workers(vec![]), &queue, &pool, None, &[]);
    assert_eq!(report.passes.last_ms, Some(812));
    assert_eq!(report.passes.slow.as_deref(), Some("reconcile passes have been over budget"));
    assert_eq!(report.passes.held.as_deref(), Some("held: control plane degraded"));
}

#[test]
fn the_document_carries_a_schema_number_and_the_time_it_was_taken_741() {
    let value = serde_json::to_value(report(vec![], &[])).unwrap();
    assert_eq!(value["schema"], 1);
    assert_eq!(value["observed_at_ms"], NOW);
    for section in ["nodes", "passes", "queue", "waits", "leftovers", "pending_removals", "jobs", "flags", "unavailable"] {
        assert!(value.get(section).is_some(), "missing {section}");
    }
}

#[tokio::test]
async fn collect_gathers_the_report_from_a_client_741() {
    let client = FakeClient::default();
    client.set_workers(vec![worker("mars", "amd64", Some((0, 0)), None)]);
    let request: JobRequest = serde_json::from_value(json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    }))
    .unwrap();
    client.submit(&request).await.unwrap();
    let report = collect(&client).await.unwrap();
    assert_eq!(report.nodes.len(), 1);
    assert_eq!(report.queue.queued, 1);
    assert_eq!(report.jobs["amd64"].queued_now, 1);
    assert!(report.unavailable.is_empty(), "{:?}", report.unavailable);
}

#[tokio::test]
async fn an_unreachable_coordinator_is_an_error_not_an_empty_report_741() {
    let client = FakeClient::default();
    client.set_unavailable(true);
    let error = collect(&client).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::CoordinatorUnavailable);
}

fn run(fake: &FakeClient, args: &[&str]) -> u8 {
    let cli = DevqCli::try_parse_from(["devq"].into_iter().chain(args.iter().copied())).unwrap_or_else(|e| panic!("{e}"));
    let action: Action = cli.action.unwrap();
    let sessions = tempfile::tempdir().unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_with(action, &DevqConfig::default(), fake, true, Path::new(sessions.path())))
}

#[test]
fn the_report_command_exists_and_succeeds_741() {
    let fake = FakeClient::default();
    assert_eq!(run(&fake, &["report"]), 0);
}

#[test]
fn the_report_command_fails_with_the_transport_code_when_the_pool_is_down_741() {
    let fake = FakeClient::default();
    fake.set_unavailable(true);
    assert_eq!(run(&fake, &["report"]), busfactory_devq_core::outcome::exit::TRANSPORT);
}

#[test]
fn the_report_lines_lead_with_the_flags_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "amd64", Some((1, 15)), None)];
    let lines = report(list, &[]).lines();
    assert!(lines.iter().any(|l| l.contains("mars") && l.contains("idle")), "{lines:?}");
}
