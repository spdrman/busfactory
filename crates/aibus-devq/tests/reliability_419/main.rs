//! #419: reliability and abuse tests for devq.
//!
//! The harness is two pieces: [`chaos::Chaos`] breaks a backend on request, and
//! [`invariants::History`] judges what clients saw. The tests here prove both against the fakes,
//! so a green run later against the real coordinator and a real Swarm means something.
//! `tools/devq-lab/reliability-419.sh` is the lab side.

mod chaos;
mod invariants;

use std::collections::BTreeSet;
use std::sync::Arc;

use aibus_devq_core::backend::{Backend, BackendErrorKind, ServiceSpec, TaskState};
use aibus_devq_core::client::DevqClient;
use aibus_devq_core::clock::FakeClock;
use aibus_devq_core::config::{DevqConfig, JobSpec};
use aibus_devq_core::fake::FakeBackend;
use aibus_devq_core::fake_client::FakeClient;
use aibus_devq_core::worker::Platform;
use aibus_devq_core::{
    AttemptId, Availability, JobId, JobOutcome, JobRequest, JobState, OomEvidence, OutcomeKind,
    ResourceRequest, WorkerInfo,
};

use chaos::{Call, Chaos};
use invariants::History;

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn worker(id: &str, total: ResourceRequest) -> WorkerInfo {
    WorkerInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform::default(),
        eligible: true,
        availability: Availability::Ready,
        total,
        reserved: None,
        observed_at_ms: 0,
    }
}

fn request(key: &str) -> JobRequest {
    DevqConfig::default()
        .request(JobSpec {
            argv: vec!["true".into()],
            cpu: Some("1".into()),
            memory: Some("1GiB".into()),
            idempotency_key: Some(key.into()),
            ..JobSpec::default()
        })
        .unwrap()
}

fn service() -> ServiceSpec {
    ServiceSpec {
        pool: "local".into(),
        job_id: JobId::new(),
        attempt_id: AttemptId::new(),
        attempt_number: 1,
        image: format!("registry.local/job@sha256:{}", "0".repeat(64)),
        command: vec!["true".into()],
        env: Default::default(),
        resources: size(1, 1),
        pids_limit: 64,
        platform: Platform::default(),
        constraints: Vec::new(),
        secrets: Vec::new(),
    }
}

/// A fake pool of one 2 CPU worker, behind the fault injector.
fn pool() -> (Arc<FakeBackend>, Chaos) {
    let fake = Arc::new(FakeBackend::new(Arc::new(FakeClock::at(0))));
    fake.add_worker("a", size(2, 8));
    let chaos = Chaos::new(fake.clone());
    (fake, chaos)
}

fn succeeded() -> JobOutcome {
    JobOutcome {
        outcome: OutcomeKind::Succeeded,
        command_exit_code: Some(0),
        error_code: None,
        message: None,
        oom: OomEvidence::None,
    }
}

#[tokio::test]
async fn a_lost_create_answer_leaves_one_service_to_adopt() {
    let (fake, chaos) = pool();
    let spec = service();
    chaos.lose_next_create();
    let lost = chaos.create(&spec).await.unwrap_err();
    assert_eq!(lost.kind, BackendErrorKind::Ambiguous);
    assert!(chaos.inspect(&spec.name()).await.unwrap().is_some());
    let again = chaos.create(&spec).await.unwrap_err();
    assert_eq!(again.kind, BackendErrorKind::AlreadyExists);
    assert_eq!(chaos.journal(), vec![Call::Created(spec.name())]);
    assert_eq!(fake.creates(), 1);
}

#[tokio::test]
async fn an_outage_refuses_every_call_and_changes_nothing() {
    let (fake, chaos) = pool();
    let spec = service();
    let name = spec.name();
    chaos.create(&spec).await.unwrap();
    chaos.set_down(true);
    let kinds = [
        chaos.health().await.unwrap_err().kind,
        chaos.workers().await.unwrap_err().kind,
        chaos.create(&service()).await.unwrap_err().kind,
        chaos.inspect(&name).await.unwrap_err().kind,
        chaos.list_owned().await.unwrap_err().kind,
        chaos.logs(&name, 1024).await.unwrap_err().kind,
        chaos.remove(&name).await.unwrap_err().kind,
    ];
    assert_eq!(kinds, [BackendErrorKind::Unavailable; 7]);
    assert!(fake.inspect(&name).await.unwrap().is_some());
    assert_eq!(fake.creates(), 1);
    chaos.set_down(false);
    chaos.remove(&name).await.unwrap();
    assert_eq!(
        chaos.journal(),
        vec![Call::Created(name.clone()), Call::Removed(name)]
    );
}

#[tokio::test]
async fn stale_status_keeps_the_last_look_until_it_clears() {
    let (fake, chaos) = pool();
    let spec = service();
    let name = spec.name();
    chaos.create(&spec).await.unwrap();
    let task = || async { chaos.inspect(&name).await.unwrap().unwrap().task };
    assert_eq!(task().await, TaskState::Running);
    chaos.set_stale(true);
    fake.finish(&name, 0);
    assert_eq!(task().await, TaskState::Running);
    assert_eq!(
        chaos.list_owned().await.unwrap()[0].task,
        TaskState::Running
    );
    chaos.set_stale(false);
    assert_eq!(task().await, TaskState::Complete);
}

/// Twenty clients at once on a pool that holds six jobs. The test moves the jobs itself (there is
/// no coordinator in it); what it proves is that the sampling sees the queue and stays quiet when
/// nothing is wrong.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_concurrent_requests_queue_and_settle_cleanly() {
    let client = Arc::new(FakeClient::default());
    let workers = [worker("a", size(2, 8)), worker("b", size(4, 8))];
    client.set_workers(workers.to_vec());
    let mut submits = tokio::task::JoinSet::new();
    for i in 0..20 {
        let client = client.clone();
        submits.spawn(async move { client.submit(&request(&format!("k{i}"))).await });
    }
    let ids: BTreeSet<JobId> = submits
        .join_all()
        .await
        .into_iter()
        .map(|r| r.unwrap().job_id)
        .collect();
    assert_eq!(ids.len(), 20);

    let mut history = History::default();
    let mut waiting: Vec<JobId> = ids.iter().copied().collect();
    let mut running: Vec<JobId> = Vec::new();
    for _round in 0..20 {
        history.sample(client.as_ref()).await.unwrap();
        for job in running.drain(..) {
            client.set_state(job, JobState::Collecting, None).unwrap();
            client.set_outcome(job, succeeded()).unwrap();
            client.set_state(job, JobState::Succeeded, None).unwrap();
        }
        for w in &workers {
            for _slot in 0..w.total.nano_cpus / 1_000_000_000 {
                let Some(job) = waiting.pop() else { break };
                client.set_state(job, JobState::Submitted, None).unwrap();
                client.set_worker(job, &w.id).unwrap();
                client.set_state(job, JobState::Running, None).unwrap();
                running.push(job);
            }
        }
        history.sample(client.as_ref()).await.unwrap();
        if history.latest().all(|j| j.state.is_settled()) {
            break;
        }
    }
    assert_eq!(history.violations, BTreeSet::new());
    assert_eq!(history.peak_running, 6);
    assert_eq!(history.latest().count(), 20);
    assert!(history.latest().all(|j| j.state == JobState::Succeeded));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_key_sent_twenty_times_at_once_is_one_job() {
    let client = Arc::new(FakeClient::default());
    let wanted = request("same");
    let mut submits = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let (client, wanted) = (client.clone(), wanted.clone());
        submits.spawn(async move { client.submit(&wanted).await.unwrap() });
    }
    let answers = submits.join_all().await;
    let ids: BTreeSet<JobId> = answers.iter().map(|a| a.job_id).collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(answers.iter().filter(|a| !a.deduplicated).count(), 1);
}

/// Each way of lying has to be caught, or a quiet run proves nothing.
#[tokio::test]
async fn the_checks_catch_each_kind_of_lie() {
    let client = FakeClient::default();
    let id = client.submit(&request("one")).await.unwrap().job_id;
    client.set_state(id, JobState::Submitted, None).unwrap();
    client.set_worker(id, "a").unwrap();
    client.set_state(id, JobState::Running, None).unwrap();
    let running = client.status(id).await.unwrap();
    let roomy = [worker("a", size(1, 1))];

    let said = |change: &dyn Fn(&mut Vec<aibus_devq_core::JobStatus>), workers: &[WorkerInfo]| {
        let mut history = History::default();
        history.observe(std::slice::from_ref(&running), &roomy);
        assert!(history.violations.is_empty());
        let mut next = vec![running.clone()];
        change(&mut next);
        history.observe(&next, workers);
        history
            .violations
            .into_iter()
            .collect::<Vec<_>>()
            .join("; ")
    };
    let unchanged = said(&|_| {}, &roomy);
    assert_eq!(unchanged, "");
    assert!(said(&|j| j.clear(), &roomy).contains("disappeared"));
    assert!(said(&|j| j[0].state = JobState::Queued, &roomy).contains("running to queued"));
    assert!(said(&|j| j[0].attempt.number = 2, &roomy).contains("without a retry"));
    assert!(said(&|j| j[0].attempt.id = AttemptId::new(), &roomy).contains("was replaced"));
    assert!(said(&|j| j[0].state = JobState::Succeeded, &roomy).contains("without an exit 0"));
    assert!(said(&|_| {}, &[worker("a", size(0, 1))]).contains("past its capacity"));
    let mut over = worker("b", size(1, 1));
    over.reserved = Some(size(2, 1));
    assert!(said(&|_| {}, &[over]).contains("past its capacity"));

    // A terminal state is final, and a retry that was asked for is not a duplicate.
    let mut history = History::default();
    let mut done = running.clone();
    done.state = JobState::Failed;
    history.observe(std::slice::from_ref(&done), &[]);
    let mut again = done.clone();
    again.attempt.number = 2;
    again.state = JobState::Queued;
    history.retried(id);
    history.observe(std::slice::from_ref(&again), &[]);
    assert!(history.violations.is_empty(), "{:?}", history.violations);
    again.state = JobState::Cancelled;
    history.observe(std::slice::from_ref(&again), &[]);
    again.state = JobState::Running;
    history.observe(std::slice::from_ref(&again), &[]);
    assert_eq!(history.violations.len(), 1, "{:?}", history.violations);
}
