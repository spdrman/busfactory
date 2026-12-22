#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use busfactory_devq_core::report::{RunnerManifest, ATTEMPT_ENV, URL_ENV};
use busfactory_devq_core::{AttemptId, JobId};
use tempfile::TempDir;

const TOKEN: &str = "attempt-token-606";

struct Job {
    stub: stub::Stub,
    id: String,
    dir: TempDir,
}

fn job() -> Job {
    let stub = stub::serve("127.0.0.1:0", None);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
    let attempt_id = AttemptId::new();
    let id = attempt_id.to_string();
    let manifest = RunnerManifest {
        job_id: JobId::new(),
        attempt_id,
        argv: vec!["true".into()],
        cwd: ".".into(),
        env: BTreeMap::new(),
        snapshot: None,
        extra_snapshots: BTreeMap::new(),
        execution_timeout_seconds: 60,
        artifacts: Vec::new(),
        max_log_bytes: 1 << 20,
        max_artifact_bytes: 1 << 20,
        report_retry_seconds: 1,
    };
    stub.attempts.lock().unwrap().insert(
        id.clone(),
        stub::Attempt {
            token: TOKEN.into(),
            manifest: Some(manifest),
            refuse_report: true,
            ..Default::default()
        },
    );
    Job { stub, id, dir }
}

fn runner(job: &Job, spool: Option<&std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_devq-runner"));
    command
        .env(URL_ENV, format!("http://{}", job.stub.address))
        .env(ATTEMPT_ENV, &job.id)
        .env("DEVQ_TOKEN_FILE", job.dir.path().join("token"))
        .env("DEVQ_CA_FILE", job.dir.path().join("ca"))
        .env("DEVQ_WORK_DIR", job.dir.path().join("work"))
        .env("DEVQ_MEMORY_EVENTS", job.dir.path().join("memory.events"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(spool) = spool {
        command.env("DEVQ_SPOOL_DIR", spool);
    }
    command
}

#[test]
fn a_report_that_cannot_be_delivered_is_spooled_and_the_runner_exits_with_the_commands_code() {
    let job = job();
    let spool = job.dir.path().join("spool");
    let out = runner(&job, Some(&spool)).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let files: Vec<_> = std::fs::read_dir(&spool).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].file_name().to_str().unwrap(),
        format!("{}.json", job.id)
    );
    assert_eq!(
        files[0].metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(job.stub.attempts.lock().unwrap()[&job.id]
        .reports
        .is_empty());
}

#[test]
fn without_a_spool_directory_an_undeliverable_report_is_still_an_infrastructure_failure() {
    let job = job();
    assert_eq!(
        runner(&job, None).output().unwrap().status.code(),
        Some(205)
    );
}

#[test]
fn hand_in_delivers_what_was_spooled_and_clears_it() {
    let job = job();
    let spool = job.dir.path().join("spool");
    runner(&job, Some(&spool)).output().unwrap();
    job.stub
        .attempts
        .lock()
        .unwrap()
        .get_mut(&job.id)
        .unwrap()
        .refuse_report = false;
    let out = Command::new(env!("CARGO_BIN_EXE_devq-runner"))
        .args(["hand-in", spool.to_str().unwrap(), "--once"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reports = job.stub.attempts.lock().unwrap()[&job.id].reports.clone();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].command_exit_code, Some(0));
    assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 0);
}

#[test]
fn hand_in_keeps_the_spool_while_the_coordinator_still_refuses() {
    let job = job();
    let spool = job.dir.path().join("spool");
    runner(&job, Some(&spool)).output().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_devq-runner"))
        .args(["hand-in", spool.to_str().unwrap(), "--once"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 1);
}
