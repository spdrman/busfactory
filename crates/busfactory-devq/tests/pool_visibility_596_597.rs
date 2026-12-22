#[path = "common/docker_api.rs"]
mod docker_api;

use std::sync::{Arc, Mutex};

use busfactory_devq::swarm::SwarmBackend;
use busfactory_devq_core::backend::Backend;
use busfactory_devq_core::{ErrorCode, JobOutcome, OomEvidence, OutcomeKind};
use docker_api::{node, Api, Shared};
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
