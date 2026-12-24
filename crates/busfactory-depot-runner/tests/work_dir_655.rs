#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use busfactory_depot_core::report::{PassengerManifest, ATTEMPT_ENV, URL_ENV};
use busfactory_depot_core::{AttemptId, JobId};
use tempfile::TempDir;

const TOKEN: &str = "attempt-token-655";

struct Job {
    _stub: stub::Stub,
    address: String,
    id: String,
    dir: TempDir,
}

fn job(env: &[(&str, &str)]) -> Job {
    let stub = stub::serve("127.0.0.1:0", None);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
    let attempt_id = AttemptId::new();
    let id = attempt_id.to_string();
    let seen = dir.path().join("seen");
    let manifest = PassengerManifest {
        job_id: JobId::new(),
        attempt_id,
        argv: vec![
            "sh".into(),
            "-c".into(),
            format!("echo \"$CARGO_TARGET_DIR\" > {}", seen.display()),
        ],
        cwd: ".".into(),
        env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
        snapshot: None,
        extra_snapshots: BTreeMap::new(),
        execution_timeout_seconds: 60,
        artifacts: Vec::new(),
        max_log_bytes: 1 << 20,
        max_artifact_bytes: 1 << 20,
        report_retry_seconds: 1,
        max_memory_stall_seconds: None,
    };
    stub.attempts.lock().unwrap().insert(
        id.clone(),
        stub::Attempt {
            token: TOKEN.into(),
            manifest: Some(manifest),
            ..Default::default()
        },
    );
    Job {
        address: stub.address.to_string(),
        _stub: stub,
        id,
        dir,
    }
}

fn runner(job: &Job, owned: bool) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_depot-runner"));
    command
        .env(URL_ENV, format!("http://{}", job.address))
        .env(ATTEMPT_ENV, &job.id)
        .env("DEPOT_TOKEN_FILE", job.dir.path().join("token"))
        .env("DEPOT_CA_FILE", job.dir.path().join("ca"))
        .env("DEPOT_WORK_DIR", job.dir.path().join("work"))
        .env("DEPOT_MEMORY_EVENTS", job.dir.path().join("memory.events"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if owned {
        command.env("DEPOT_WORK_OWNED", "1");
    }
    command
}

fn seen(job: &Job) -> String {
    std::fs::read_to_string(job.dir.path().join("seen")).unwrap().trim().to_string()
}

#[test]
fn cargo_builds_inside_the_attempt_dir_unless_the_job_chose_elsewhere() {
    let job = job(&[]);
    let out = runner(&job, false).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let want = job.dir.path().join("work").join(&job.id).join("target");
    assert_eq!(seen(&job), want.display().to_string());
}

#[test]
fn a_target_dir_the_job_sets_is_left_alone() {
    let job = job(&[("CARGO_TARGET_DIR", "/somewhere/else")]);
    runner(&job, false).output().unwrap();
    assert_eq!(seen(&job), "/somewhere/else");
}

#[test]
fn the_attempt_dir_is_removed_when_the_runner_made_the_work_dir() {
    let job = job(&[]);
    runner(&job, false).output().unwrap();
    assert!(!job.dir.path().join("work").join(&job.id).exists());
}

#[test]
fn the_attempt_dir_is_left_for_the_volume_removal_when_the_work_dir_is_a_volume() {
    let job = job(&[]);
    runner(&job, true).output().unwrap();
    assert!(job.dir.path().join("work").join(&job.id).exists());
}
