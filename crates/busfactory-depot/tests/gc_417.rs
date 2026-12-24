//! #417: retention. Only what is over and old goes; nothing active, and nothing that is not this
//! pool's, is ever touched.

// Only part of the mock is needed here.
#[allow(dead_code)]
#[path = "common/docker_api.rs"]
mod docker_api;
#[path = "common/runner_rig.rs"]
mod rig;

use std::sync::{Arc, Mutex};

use busfactory_depot::swarm::SwarmBackend;
use busfactory_depot_core::backend::{Backend, SecretMount, ServiceSpec, TaskState};
use busfactory_depot_core::snapshot::{pack, PackOptions};
use busfactory_depot_core::{AttemptId, ErrorCode, JobId, JobState, Platform, ResourceRequest};
use rig::{chunk, digest, info, operator, request, rig, Attempt, Rig, GIB};
use serde_json::json;

const DAY_MS: u64 = 86_400_000;

/// Uploads a snapshot's journal entry and files, as the API's upload does.
fn stage(rig: &Rig, content: &str) -> String {
    let source = rig.dir.path().join(format!("source-{content}"));
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("f"), content).unwrap();
    let upload = rig.coordinator.staging_dir().join("upload");
    let packed = pack(&source, &upload, &PackOptions::default()).unwrap();
    let id = packed.manifest.digest();
    let bytes = std::fs::metadata(&upload).unwrap().len();
    rig.coordinator
        .stage(&id, &packed.manifest, &upload, bytes)
        .unwrap();
    id
}

/// Runs a job to success with one line of output and one artifact.
async fn done(rig: &Rig, key: &str, snapshot: &str) -> Attempt {
    let mut wanted = request(key, &[("out", true)]);
    wanted.snapshot = Some(snapshot.into());
    let a = rig.start(wanted).await;
    rig.logs(&a, &[chunk(1, "ran\n")]).await;
    rig.upload(&a, &digest(b"result"), b"result").await;
    let mut report = a.exited(rig, 0);
    report.artifacts = vec![info("a1", "out", b"result")];
    report.last_log_seq = 1;
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.job), JobState::Succeeded);
    a
}

#[tokio::test]
async fn only_what_is_over_and_old_is_deleted() {
    let rig = rig().await;
    let state = rig.coordinator.config().server.state_dir.clone();
    let shared = stage(&rig, "shared");
    let lonely = stage(&rig, "lonely");
    let old = done(&rig, "old", &lonely).await;
    let old_attempt = rig.status(old.job).attempt.id.to_string();

    // Running for longer than the retention, on a snapshot of the same age.
    let mut wanted = request("active", &[]);
    wanted.snapshot = Some(shared.clone());
    wanted.execution_timeout_seconds = 80_000;
    let active = rig.start(wanted).await;
    rig.logs(&active, &[chunk(1, "still going\n")]).await;
    // Lost worker: unknown, not over, so it is kept however long it takes.
    let unknown = rig.start(request("unknown", &[])).await;
    rig.logs(&unknown, &[chunk(1, "evidence\n")]).await;
    rig.backend
        .set_task(&unknown.name, TaskState::Orphaned, None);

    // A service of this pool's name space that the journal does not know.
    let mut foreign = active.spec.clone();
    foreign.job_id = JobId::new();
    foreign.attempt_id = AttemptId::new();
    rig.backend.create(&foreign).await.unwrap();

    let kept = |job| {
        let rig = &rig;
        async move {
            let page = rig
                .coordinator
                .logs(&operator(), job, 0, 1024)
                .await
                .unwrap();
            (page.chunks.len(), page.truncated)
        }
    };
    rig.clock.advance(6 * DAY_MS);
    rig.tick().await;
    assert_eq!(kept(old.job).await, (1, false), "inside the retention");

    // Past it. The running job's deadline is not what is under test.
    rig.clock.advance(2 * DAY_MS);
    rig.coordinator.reconcile().await.unwrap();
    // Gone, and the reader is told so.
    assert_eq!(kept(old.job).await, (0, true));
    assert!(rig
        .coordinator
        .artifacts(&operator(), old.job)
        .unwrap()
        .artifacts
        .is_empty());
    assert!(!state.join("artifacts").join(old_attempt).exists());
    assert!(!state
        .join("snapshots")
        .join(format!("{lonely}.tar.zst"))
        .exists());
    // The record stays, and a retry without its source is refused.
    assert_eq!(rig.state(old.job), JobState::Succeeded);
    let retry = rig.coordinator.retry(&operator(), old.job, false);
    let refused = retry.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SnapshotExpired, "{refused}");
    assert_eq!(refused.code.as_str(), "snapshot_expired");

    assert_eq!(kept(unknown.job).await, (1, false));
    assert!(state
        .join("snapshots")
        .join(format!("{shared}.tar.zst"))
        .exists());
    assert!(
        rig.backend.spec(&foreign.name()).is_some(),
        "a service nobody here made stays"
    );
}

#[tokio::test]
async fn an_upload_left_behind_by_a_dead_coordinator_is_cleared_on_start() {
    let rig = rig().await;
    let config = rig.coordinator.config().as_ref().clone();
    let dir = tempfile::tempdir().unwrap();
    let mut config = config;
    config.server.state_dir = dir.path().to_path_buf();
    std::fs::create_dir_all(dir.path().join("staging")).unwrap();
    std::fs::write(dir.path().join("staging/half"), "x").unwrap();
    let _second = busfactory_depot::coordinator::Coordinator::open(
        config,
        None,
        rig.backend.clone(),
        rig.clock.clone(),
    )
    .unwrap();
    assert!(!dir.path().join("staging/half").exists());
}

#[tokio::test]
async fn secrets_go_with_their_service_and_nobody_elses_are_touched() {
    let api: docker_api::Shared = Arc::new(Mutex::new(docker_api::Api {
        swarm_active: true,
        nodes: vec![docker_api::node("n1", 4, 8)],
        ..Default::default()
    }));
    let address = docker_api::serve(api.clone()).await;
    let backend = SwarmBackend::new(Some(address), "local", "depot.enabled=true");
    let spec = ServiceSpec {
        pool: "local".into(),
        job_id: JobId::new(),
        attempt_id: AttemptId::new(),
        attempt_number: 1,
        image: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        command: vec!["/usr/local/bin/depot-runner".into()],
        env: Default::default(),
        resources: ResourceRequest {
            nano_cpus: 1_000_000_000,
            memory_bytes: GIB,
        },
        pids_limit: 64,
        platform: Platform::default(),
        constraints: Vec::new(),
        secrets: vec![SecretMount {
            secret: "depot-token-x".into(),
            target: "depot-token".into(),
            data: Some("tok".into()),
        }],
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
    };
    let others = [
        json!({"ID": "f1", "Spec": {"Name": "theirs", "Labels": {
            "depot.managed": "true", "depot.pool": "somebody-else", "depot.service": spec.name()}}}),
        json!({"ID": "f2", "Spec": {"Name": "unlabelled"}}),
    ];
    api.lock().unwrap().secrets = others.to_vec();
    backend.create(&spec).await.unwrap();
    {
        let api = api.lock().unwrap();
        let made = &api.secrets[2]["Spec"];
        assert_eq!(made["Data"], "dG9r");
        assert_eq!(made["Labels"]["depot.service"], spec.name());
        assert_eq!(made["Labels"]["depot.pool"], "local");
    }
    // A second try of the same create finds the secret there already.
    let again = backend.create(&spec).await.unwrap_err();
    assert_eq!(
        again.kind,
        busfactory_depot_core::backend::BackendErrorKind::AlreadyExists
    );
    backend.remove(&spec.name()).await.unwrap();
    assert_eq!(api.lock().unwrap().secrets, others);
    // The task record can outlive the service for a while, and once the job is journalled as over
    // nobody asks again. The token must not stay behind for that.
    backend.create(&spec).await.unwrap();
    {
        let mut api = api.lock().unwrap();
        let service = api.services[0].clone();
        api.tasks = vec![docker_api::task(&service, "running", "n1", "")];
        api.keep_tasks_on_delete = true;
    }
    let unconfirmed = backend.remove(&spec.name()).await.unwrap_err();
    assert_eq!(
        unconfirmed.kind,
        busfactory_depot_core::backend::BackendErrorKind::Ambiguous
    );
    assert_eq!(api.lock().unwrap().secrets, others);
}
