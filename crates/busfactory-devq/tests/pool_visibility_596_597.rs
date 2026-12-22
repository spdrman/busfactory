#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_devq::cli::DevqCli;
use busfactory_devq::swarm::SwarmBackend;
use busfactory_devq_core::api::{GoneNode, PoolStatus, Spread, WorkerUse};
use busfactory_devq_core::backend::Backend;
use busfactory_devq_core::{
    Availability, ErrorCode, JobOutcome, OomEvidence, OutcomeKind, Platform, ResourceRequest,
};
use clap::Parser;
use docker_api::{node, service, task, Api, Shared};
use serde_json::json;

fn outcome(kind: OutcomeKind, exit: Option<i32>, message: Option<&str>) -> JobOutcome {
    JobOutcome {
        outcome: kind,
        command_exit_code: exit,
        error_code: None::<ErrorCode>,
        message: message.map(str::to_owned),
        oom: OomEvidence::None,
    }
}

#[tokio::test]
async fn a_worker_that_cannot_take_jobs_says_why_to_clients_596_597() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: Vec::new(),
        ..Api::default()
    }));
    {
        let mut api = api.lock().unwrap();
        let mut old = node("old-engine", 4, 8);
        old["Description"]["Engine"]["EngineVersion"] = json!("26.1.5");
        let mut unlabelled = node("unlabelled", 4, 8);
        unlabelled["Spec"]["Labels"] = json!({});
        let mut foreign = node("foreign", 4, 8);
        foreign["Description"]["Platform"]["OS"] = json!("windows");
        api.nodes = vec![node("n1", 4, 8), old, unlabelled, foreign];
    }
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "devq.enabled=true");
    let workers = backend.workers().await.unwrap();
    let by = |id: &str| workers.iter().find(|w| w.id == id).unwrap();

    assert!(by("n1").ineligible_reasons.is_empty());
    assert_eq!(
        by("old-engine").ineligible_reasons,
        vec!["Docker Engine older than 29".to_string()]
    );
    assert_eq!(
        by("unlabelled").ineligible_reasons,
        vec!["no node label devq.enabled=true".to_string()]
    );
    assert_eq!(
        by("foreign").ineligible_reasons,
        vec!["not a Linux node".to_string()]
    );
}

#[test]
fn a_worker_reply_from_an_older_coordinator_still_reads_596_597() {
    let old = r#"{"id":"n","hostname":"h","platform":{"arch":"amd64"},"eligible":false,"availability":"ready","total":{"nano_cpus":1,"memory_bytes":1},"reserved":null,"observed_at_ms":1}"#;
    let worker: busfactory_devq_core::WorkerInfo = serde_json::from_str(old).unwrap();
    assert!(worker.ineligible_reasons.is_empty());
}

#[test]
fn a_finished_job_gets_a_one_line_outcome_596() {
    assert_eq!(
        outcome(OutcomeKind::CommandFailed, Some(101), None).summary(),
        "failed (exit 101)"
    );
    assert_eq!(
        outcome(
            OutcomeKind::InfrastructureFailed,
            None,
            Some("the node went away")
        )
        .summary(),
        "infrastructure_failed: the node went away"
    );
    assert_eq!(
        outcome(OutcomeKind::Succeeded, Some(0), None).summary(),
        "succeeded"
    );
    assert_eq!(
        outcome(OutcomeKind::Cancelled, None, None).summary(),
        "cancelled"
    );
    assert_eq!(
        outcome(OutcomeKind::TimedOut, None, Some("over 10m")).summary(),
        "timed_out: over 10m"
    );
}

fn busy_pool() -> PoolStatus {
    PoolStatus {
        observed_at_ms: 1,
        queue: [("queued".to_string(), 2), ("running".to_string(), 3)].into(),
        oldest_pending_age_ms: Some(125_000),
        queue_wait_ms_hour: Spread {
            count: 3,
            p50: 60_000,
            p95: 600_000,
        },
        queue_wait_ms_day: Spread {
            count: 9,
            p50: 30_000,
            p95: 900_000,
        },
        run_time_ms_hour: Spread {
            count: 2,
            p50: 45_000,
            p95: 3_900_000,
        },
        run_time_ms_day: Spread {
            count: 9,
            p50: 45_000,
            p95: 3_900_000,
        },
        cancelled_before_start_day: 1,
        stuck_removals: 4,
        pass_duration_ms: Some(850),
        memory_peak_percent_of_reserved_day: Spread {
            count: 5,
            p50: 50,
            p95: 80,
        },
        workers: vec![WorkerUse {
            id: "n1".into(),
            hostname: "mars".into(),
            capacity: ResourceRequest {
                nano_cpus: 4_000_000_000,
                memory_bytes: 8 << 30,
            },
            reserved: Some(ResourceRequest {
                nano_cpus: 2_000_000_000,
                memory_bytes: 1 << 30,
            }),
            binds_first: Some("cpu".into()),
        }],
    }
}

#[test]
fn a_node_that_left_is_described_with_when_it_was_last_seen_597() {
    let gone = GoneNode {
        id: "n2".into(),
        hostname: "dev-02".into(),
        platform: Platform::default(),
        last_seen_ms: 4_320_000,
        last_state: Availability::Ready,
        total: ResourceRequest {
            nano_cpus: 1,
            memory_bytes: 1,
        },
    };
    assert_eq!(
        gone.describe(),
        "dev-02  gone since 01:12Z (no longer in the swarm)"
    );
}

#[test]
fn the_pool_summary_reads_in_one_screen_596() {
    let text = busy_pool().render();
    for wanted in [
        "queued 2",
        "running 3",
        "oldest pending 2m05s",
        "p50 1m00s",
        "p95 10m00s",
        "p95 1h05m",
        "cancelled before start (24h) 1",
        "stuck removals 4",
        "last pass 850ms",
        "memory peak p50 50% p95 80%",
        "mars",
        "binds first cpu",
    ] {
        assert!(text.contains(wanted), "{wanted:?} missing from:\n{text}");
    }
}

#[test]
fn the_metrics_text_has_one_line_per_number_596() {
    let text = busy_pool().prometheus();
    for wanted in [
        "devq_queue_jobs{state=\"queued\"} 2",
        "devq_oldest_pending_age_seconds 125",
        "devq_queue_wait_seconds{window=\"hour\",quantile=\"0.95\"} 600",
        "devq_run_seconds{window=\"day\",quantile=\"0.5\"} 45",
        "devq_cancelled_before_start_day 1",
        "devq_stuck_removals_total 4",
        "devq_pass_duration_seconds 0.85",
        "devq_worker_capacity_cpus{worker=\"mars\"} 4",
        "devq_worker_reserved_cpus{worker=\"mars\"} 2",
        "devq_worker_capacity_memory_bytes{worker=\"mars\"} 8589934592",
    ] {
        assert!(
            text.lines().any(|l| l == wanted),
            "{wanted:?} missing from:\n{text}"
        );
    }
}

#[test]
fn status_without_a_job_asks_for_the_pool_596() {
    assert!(DevqCli::try_parse_from(["devq", "status"]).is_ok());
    assert!(
        DevqCli::try_parse_from(["devq", "status", "019a0000000070008000000000000001"]).is_ok()
    );
}

#[tokio::test]
async fn the_pools_own_services_are_listed_with_their_failed_tasks_596() {
    let api: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        nodes: vec![node("n1", 4, 8)],
        ..Api::default()
    }));
    {
        let mut api = api.lock().unwrap();
        let guard = service("devq-guard-n1", json!({"devq.guard": "true"}));
        let registry = service("devq-registry", json!({}));
        let job = service(
            "devq-local-x-a1",
            json!({"devq.managed": "true", "devq.pool": "local"}),
        );
        api.tasks = vec![
            task(&guard, "running", "n1", ""),
            task(&registry, "failed", "n1", "task: non-zero exit (2)"),
            task(&registry, "running", "n1", ""),
            task(&job, "running", "n1", ""),
        ];
        api.services = vec![guard, registry, job];
    }
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "devq.enabled=true");
    let found = backend.pool_services().await.unwrap();
    let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["devq-guard-n1", "devq-registry"]);
    assert_eq!((found[0].running, found[0].failed.len()), (1, 0));
    assert_eq!(found[1].running, 1);
    assert_eq!(found[1].failed, vec!["task: non-zero exit (2)".to_string()]);
}
