use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot::pool_report::{build, collect, FlagKind, IdleReason, PoolReport};
use busfactory_depot_core::api::{
    Reapable, REPORT_FIELDS, CacheChain, CacheCopy, CacheKeyInfo, CacheLeftover, CacheStatus, PoolStatus, QueueResponse,
    Spread, WorkerUse, WorkersResponse,
};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::io_attribution::IoTop;
use busfactory_depot_core::slow_pass::SlowPass;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::worker::NodeLoad;
use busfactory_depot_core::{
    Arch, Availability, ErrorCode, JobOutcome, JobRequest, JobState, JobStatus, OomEvidence, OutcomeKind, Platform,
    ResourceRequest, WorkerInfo,
};
use busfactory_depot_core::request::Alternative;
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
    let load = NodeLoad { cpu_pct: 40, io_pct: 5, memory_pct: 10, load1_x100: 150, ..NodeLoad::default() };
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

fn idle_reasons(report: &PoolReport, node: &str) -> Vec<IdleReason> {
    report
        .flags
        .iter()
        .filter(|f| f.kind == FlagKind::IdleNode && f.node.as_deref() == Some(node))
        .flat_map(|f| f.reasons.clone())
        .collect()
}

fn idle_message(report: &PoolReport, node: &str) -> String {
    report
        .flags
        .iter()
        .find(|f| f.kind == FlagKind::IdleNode && f.node.as_deref() == Some(node))
        .map(|f| f.message.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn jobs_waiting_for_another_arch_flag_an_idle_node_and_say_no_job_of_its_arch_waits_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None)];
    let report = report(list, &[queued(Arch::Arm64).await]);
    assert_eq!(idle_reasons(&report, "mars"), [IdleReason::OtherArchBackedUp]);
    let message = idle_message(&report, "mars");
    assert!(message.contains("no amd64 job"), "{message}");
}

#[tokio::test]
async fn a_node_idle_beside_a_memory_bound_node_of_another_arch_is_flagged_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "arm64", Some((1, 15)), None)];
    let report = report(list, &[]);
    assert_eq!(idle_reasons(&report, "mars"), [IdleReason::MemoryBoundElsewhere]);
    let message = idle_message(&report, "mars");
    assert!(message.contains("mercury") && message.contains("memory"), "{message}");
}

#[tokio::test]
async fn a_job_that_fits_the_idle_node_and_is_not_placed_is_its_own_reason_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None)];
    let report = report(list, &[queued(Arch::Amd64).await]);
    assert_eq!(idle_reasons(&report, "mars"), [IdleReason::FitsHereNotPlaced]);
    let message = idle_message(&report, "mars");
    assert!(message.contains("not placed") && !message.contains("no amd64 job"), "{message}");
}

#[tokio::test]
async fn every_reason_that_holds_is_named_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "arm64", Some((1, 15)), None)];
    let report = report(list, &[queued(Arch::Amd64).await, queued(Arch::Arm64).await]);
    assert_eq!(
        idle_reasons(&report, "mars"),
        [IdleReason::MemoryBoundElsewhere, IdleReason::FitsHereNotPlaced, IdleReason::OtherArchBackedUp]
    );
    let message = idle_message(&report, "mars");
    assert!(!message.contains("no amd64 job"), "{message}");
}

#[tokio::test]
async fn a_job_too_big_for_the_idle_node_does_not_count_as_fitting_741() {
    let mut big = queued(Arch::Amd64).await;
    big.request.resources.nano_cpus = 8_000_000_000;
    let report = report(vec![worker("mars", "amd64", Some((0, 0)), None)], &[big]);
    assert!(idle_reasons(&report, "mars").is_empty());
    assert!(flags(&report, FlagKind::IdleNode).is_empty());
}

#[test]
fn the_flag_reasons_travel_as_snake_case_names_741() {
    assert_eq!(serde_json::to_value(IdleReason::FitsHereNotPlaced).unwrap(), "fits_here_not_placed");
    assert_eq!(serde_json::to_value(IdleReason::OtherArchBackedUp).unwrap(), "other_arch_backed_up");
    assert_eq!(serde_json::to_value(IdleReason::MemoryBoundElsewhere).unwrap(), "memory_bound_elsewhere");
}

fn current() -> PoolStatus {
    PoolStatus {
        report_fields: REPORT_FIELDS.iter().map(|f| (*f).to_string()).collect(),
        ..PoolStatus::default()
    }
}

#[test]
fn a_coordinator_too_old_to_send_the_new_fields_lists_each_as_unavailable_741() {
    let report = report(vec![worker("mars", "amd64", None, None)], &[]);
    assert_eq!(report.unavailable.len(), REPORT_FIELDS.len(), "{:?}", report.unavailable);
    for field in REPORT_FIELDS {
        assert!(report.unavailable.iter().any(|u| u.contains(field)), "{field}: {:?}", report.unavailable);
    }
}

#[test]
fn a_current_coordinator_with_nothing_to_say_has_nothing_unavailable_741() {
    let report = build(NOW, &workers(vec![worker("mars", "amd64", None, None)]), &QueueResponse::default(), &current(), None, &[]);
    assert!(report.unavailable.is_empty(), "{:?}", report.unavailable);
    assert_eq!(report.passes.slow_pass, None);
    assert!(report.leftovers.reapable.is_empty());
    assert_eq!(report.nodes[0].io_top, None);
}

#[test]
fn the_slow_pass_breakdown_rides_in_the_passes_section_741() {
    let slow = SlowPass { duration_ms: 9_000, slowest_phase: Some("place".into()), slowest_phase_ms: Some(7_000), lock_ms: 3, ..SlowPass::default() };
    let queue = QueueResponse { slow_pass: Some(slow.clone()), ..QueueResponse::default() };
    let report = build(NOW, &workers(vec![]), &queue, &current(), None, &[]);
    assert_eq!(report.passes.slow_pass, Some(slow));
}

#[test]
fn io_top_sits_on_its_node_by_id_741() {
    let top = IoTop { read_bytes_per_s: 1, write_bytes_per_s: 2, users: None };
    let mut reply = workers(vec![worker("mars", "amd64", None, None), worker("mercury", "arm64", None, None)]);
    reply.io_top.insert("id-mars".into(), top.clone());
    let report = build(NOW, &reply, &QueueResponse::default(), &current(), None, &[]);
    assert_eq!(report.nodes[0].io_top, Some(top));
    assert_eq!(report.nodes[1].io_top, None);
}

#[test]
fn reapable_containers_are_listed_with_the_leftovers_741() {
    let item = Reapable { node: "mars".into(), id: "c1".into(), name: "depot-x".into(), attempt: "a".into(), bytes: 10 };
    let mut reply = workers(vec![]);
    reply.reapable = vec![item.clone()];
    let report = build(NOW, &reply, &QueueResponse::default(), &current(), None, &[]);
    assert_eq!(report.leftovers.reapable, [item]);
}

#[tokio::test]
async fn the_anon_peak_is_set_against_the_reservation_per_node_741() {
    let mut half = finished_on("mars", 5).await;
    half.attempt.peak_anon_bytes = Some(GIB / 2);
    let mut full = finished_on("mars", 6).await;
    full.attempt.peak_anon_bytes = Some(GIB);
    let mut old = finished_on("mars", 90).await;
    old.attempt.peak_anon_bytes = Some(4 * GIB);
    let mut elsewhere = finished_on("mercury", 5).await;
    elsewhere.attempt.peak_anon_bytes = Some(GIB);
    let none = finished_on("mars", 7).await;
    let list = vec![worker("mars", "amd64", None, None), worker("mercury", "amd64", None, None)];
    let report = build(NOW, &workers(list), &QueueResponse::default(), &current(), None, &[half, full, old, elsewhere, none]);
    let mars = report.nodes.iter().find(|n| n.hostname == "mars").unwrap();
    assert_eq!(mars.anon_peak_percent_of_reserved_hour, Spread { count: 2, p50: 50, p95: 100 });
    let mercury = report.nodes.iter().find(|n| n.hostname == "mercury").unwrap();
    assert_eq!(mercury.anon_peak_percent_of_reserved_hour, Spread { count: 1, p50: 100, p95: 100 });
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
        arches: [Arch::Amd64].into(),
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
        leftovers: vec![CacheLeftover { node: "mars".into(), volume: "depot-keep-x".into() }],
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
    assert_eq!(report.pending_removals.stuck_container_removals_now, 2);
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
    let cli = DepotCli::try_parse_from(["depot"].into_iter().chain(args.iter().copied())).unwrap_or_else(|e| panic!("{e}"));
    let action: Action = cli.action.unwrap();
    let sessions = tempfile::tempdir().unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_with(action, &DepotConfig::default(), fake, true, Path::new(sessions.path())))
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
    assert_eq!(run(&fake, &["report"]), busfactory_depot_core::outcome::exit::TRANSPORT);
}

#[test]
fn the_report_lines_lead_with_the_flags_741() {
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "amd64", Some((1, 15)), None)];
    let lines = report(list, &[]).lines();
    assert!(lines.iter().any(|l| l.contains("mars") && l.contains("idle")), "{lines:?}");
}

fn kept_for(mut node: WorkerInfo, label: &str) -> WorkerInfo {
    node.labels = vec![label.into()];
    node.exclusive = vec![label.into()];
    node
}

fn portable(mut job: JobStatus) -> JobStatus {
    job.request.alternatives = [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]
        .into_iter()
        .map(|(image, arch)| Alternative { image: image.into(), platform: Platform { arch } })
        .collect();
    job
}

#[tokio::test]
async fn a_node_set_aside_on_purpose_is_never_flagged_741() {
    let idle = || worker("mercury", "arm64", Some((0, 0)), None);
    let mut paused = idle();
    paused.availability = Availability::Draining;
    let mut manager = idle();
    manager.eligible = false;
    manager.hosts_coordinator = true;
    for aside in [kept_for(idle(), "bench"), paused, manager] {
        let list = vec![worker("mars", "amd64", Some((1, 15)), None), aside];
        let jobs = [queued(Arch::Amd64).await, queued(Arch::Arm64).await, portable(queued(Arch::Amd64).await)];
        let report = report(list, &jobs);
        assert!(idle_reasons(&report, "mercury").is_empty(), "{:?}", report.flags);
    }
}

#[tokio::test]
async fn an_exclusive_node_is_flagged_only_for_a_job_that_asks_for_its_label_741() {
    let list = vec![kept_for(worker("mercury", "arm64", Some((0, 0)), None), "bench")];
    let mut bench = queued(Arch::Arm64).await;
    bench.request.requires = vec!["bench".into()];
    let report = report(list, &[bench, queued(Arch::Amd64).await]);
    assert_eq!(idle_reasons(&report, "mercury"), [IdleReason::FitsHereNotPlaced]);
}

#[tokio::test]
async fn a_full_node_outside_the_general_pool_does_not_make_the_others_look_idle_741() {
    let full = || worker("mercury", "arm64", Some((1, 15)), None);
    let mut out = full();
    out.eligible = false;
    for other in [kept_for(full(), "bench"), out] {
        let report = report(vec![worker("mars", "amd64", Some((0, 0)), None), other], &[]);
        assert!(report.flags.is_empty(), "{:?}", report.flags);
    }
}

#[tokio::test]
async fn a_job_the_node_can_never_take_does_not_count_as_fitting_741() {
    let mut labelled = queued(Arch::Amd64).await;
    labelled.request.requires = vec!["gpu".into()];
    let mut cards = queued(Arch::Amd64).await;
    cards.request.gpus = 1;
    let report = report(vec![worker("mars", "amd64", Some((0, 0)), None)], &[labelled, cards]);
    assert!(report.flags.is_empty(), "{:?}", report.flags);
}

#[tokio::test]
async fn a_portable_job_fits_an_idle_node_of_either_arch_741() {
    for arch in ["amd64", "arm64"] {
        let list = vec![worker("idle", arch, Some((0, 0)), None)];
        let report = report(list, &[portable(queued(Arch::Amd64).await)]);
        assert_eq!(idle_reasons(&report, "idle"), [IdleReason::FitsHereNotPlaced], "{arch}");
    }
}

#[tokio::test]
async fn a_queued_portable_job_is_counted_as_any_until_it_is_placed_741() {
    let mut placed = portable(queued(Arch::Arm64).await);
    placed.state = JobState::Running;
    let report = report(vec![], &[portable(queued(Arch::Amd64).await), placed]);
    assert_eq!((report.jobs["any"].queued_now, report.jobs["amd64"].queued_now), (1, 0));
    assert_eq!(report.jobs["arm64"].running_now, 1);
}

#[tokio::test]
async fn a_job_behind_its_cache_key_or_only_just_queued_is_not_a_placement_problem_741() {
    let mut behind = queued(Arch::Amd64).await;
    behind.request.cache_key = Some("pr-7".into());
    behind.reason = Some(format!("waits for job {} on cache key pr-7; submit without the key to run now", behind.id));
    let mut fresh = queued(Arch::Amd64).await;
    fresh.attempt.created_at_ms = NOW - 2_000;
    let list = vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "arm64", Some((0, 0)), None)];
    let report = report(list, &[behind, fresh]);
    assert!(report.flags.is_empty(), "{:?}", report.flags);
}

#[tokio::test]
async fn the_message_does_not_deny_a_job_that_waits_behind_its_cache_key_741() {
    let mut behind = queued(Arch::Amd64).await;
    behind.request.cache_key = Some("pr-7".into());
    behind.reason = Some(format!("waits for job {} on cache key pr-7; submit without the key to run now", behind.id));
    let report = report(vec![worker("mars", "amd64", Some((0, 0)), None)], &[behind, queued(Arch::Arm64).await]);
    assert_eq!(idle_reasons(&report, "mars"), [IdleReason::OtherArchBackedUp]);
    let message = idle_message(&report, "mars");
    assert!(!message.contains("no amd64 job"), "{message}");
}

#[tokio::test]
async fn the_peak_follows_the_reserve_and_a_killed_run_counts_by_its_memory_peak_741() {
    let mut lean = finished_on("mars", 5).await;
    lean.request.reserve_memory_bytes = Some(GIB / 2);
    lean.attempt.peak_anon_bytes = Some(GIB / 2);
    let mut killed = finished_on("mercury", 5).await;
    killed.attempt.peak_anon_bytes = Some(GIB / 4);
    killed.attempt.peak_memory_bytes = Some(GIB);
    killed.attempt.outcome = Some(JobOutcome {
        outcome: OutcomeKind::CommandFailed,
        command_exit_code: Some(137),
        error_code: Some(ErrorCode::OutOfMemory),
        message: None,
        oom: OomEvidence::Proven,
    });
    let report = report(vec![worker("mars", "amd64", None, None), worker("mercury", "amd64", None, None)], &[lean, killed]);
    for node in &report.nodes {
        assert_eq!(node.anon_peak_percent_of_reserved_hour, Spread { count: 1, p50: 100, p95: 100 }, "{}", node.hostname);
    }
}

async fn busy_pool() -> FakeClient {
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
    client.clock.advance(2 * MINUTE);
    client
}

#[tokio::test]
async fn one_source_that_fails_is_named_and_the_rest_of_the_report_stays_741() {
    for (call, section) in [("workers", "workers"), ("queue", "queue"), ("status", "status"), ("list", "jobs"), ("cache", "cache")] {
        let client = busy_pool().await;
        client.refuse(call, ErrorCode::Internal);
        let report = collect(&client).await.unwrap_or_else(|e| panic!("{call}: {e}"));
        assert!(report.unavailable.iter().any(|u| u.starts_with(section)), "{call}: {:?}", report.unavailable);
        assert!(!report.unavailable.iter().any(|u| u.contains("too old")), "{call}: {:?}", report.unavailable);
        assert_eq!(report.nodes.len(), usize::from(call != "workers"), "{call}");
        assert_eq!(report.queue.queued, u32::from(call != "queue"), "{call}");
        assert_eq!(report.jobs["amd64"].queued_now, u32::from(call != "list"), "{call}");
        assert!(report.observed_at_ms > 0, "{call}");
    }
}

#[tokio::test]
async fn a_node_is_not_judged_idle_when_the_jobs_could_not_be_read_741() {
    let client = busy_pool().await;
    client.set_workers(vec![worker("mars", "amd64", Some((0, 0)), None), worker("mercury", "amd64", Some((1, 15)), None)]);
    client.refuse("list", ErrorCode::Internal);
    let report = collect(&client).await.unwrap();
    assert!(report.flags.is_empty(), "{:?}", report.flags);
    assert!(report.nodes.iter().all(|n| n.idle_ms.is_none()));
}

#[tokio::test]
async fn a_caller_who_sees_only_their_own_jobs_is_told_so_and_gets_no_idle_flag_741() {
    let client = busy_pool().await;
    client.refuse("status", ErrorCode::PermissionDenied);
    let report = collect(&client).await.unwrap();
    assert!(report.unavailable.iter().any(|u| u.starts_with("jobs: only your own")), "{:?}", report.unavailable);
    assert!(report.flags.is_empty(), "{:?}", report.flags);
    assert_eq!(report.jobs["amd64"].queued_now, 1);
}
