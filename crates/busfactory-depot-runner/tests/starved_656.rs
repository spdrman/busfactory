#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::Instant;

use busfactory_depot_core::report::{
    FinalReport, PassengerManifest, Termination, ATTEMPT_ENV, URL_ENV,
};
use busfactory_depot_core::{AttemptId, ErrorCode, JobId, OomEvidence, OutcomeKind};
use tempfile::TempDir;

const TOKEN: &str = "attempt-token-656";
const PRESSURE: &str = "full avg10=0.00 avg60=0.00 avg300=0.00 total=";

struct Job {
    stub: stub::Stub,
    id: String,
    dir: TempDir,
}

fn job(script: &str, limit: Option<u64>) -> Job {
    let stub = stub::serve("127.0.0.1:0", None);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
    std::fs::write(
        dir.path().join("memory.pressure"),
        format!("some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n{PRESSURE}0\n"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("memory.stat"),
        "anon 0\nworkingset_refault_file 0\n",
    )
    .unwrap();
    let attempt_id = AttemptId::new();
    let id = attempt_id.to_string();
    let manifest = PassengerManifest {
        job_id: JobId::new(),
        attempt_id,
        argv: vec!["sh".into(), "-c".into(), script.into()],
        cwd: ".".into(),
        env: BTreeMap::from([
            (
                "PRESSURE".into(),
                dir.path().join("memory.pressure").display().to_string(),
            ),
            (
                "STAT".into(),
                dir.path().join("memory.stat").display().to_string(),
            ),
        ]),
        snapshot: None,
        extra_snapshots: BTreeMap::new(),
        execution_timeout_seconds: 120,
        artifacts: Vec::new(),
        max_log_bytes: 1 << 20,
        max_artifact_bytes: 1 << 20,
        report_retry_seconds: 1800,
        max_memory_stall_seconds: limit,
    };
    stub.attempts.lock().unwrap().insert(
        id.clone(),
        stub::Attempt {
            token: TOKEN.into(),
            manifest: Some(manifest),
            ..Default::default()
        },
    );
    Job { stub, id, dir }
}

fn run(job: &Job) -> (i32, FinalReport, f64) {
    let began = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_depot-runner"))
        .env(URL_ENV, format!("http://{}", job.stub.address))
        .env(ATTEMPT_ENV, &job.id)
        .env("DEPOT_TOKEN_FILE", job.dir.path().join("token"))
        .env("DEPOT_CA_FILE", job.dir.path().join("ca"))
        .env("DEPOT_WORK_DIR", job.dir.path().join("work"))
        .env("DEPOT_MEMORY_EVENTS", job.dir.path().join("memory.events"))
        .env("DEPOT_MEMORY_PEAK", job.dir.path().join("memory.peak"))
        .env("DEPOT_CPU_STAT", job.dir.path().join("cpu.stat"))
        .env(
            "DEPOT_MEMORY_PRESSURE",
            job.dir.path().join("memory.pressure"),
        )
        .env("DEPOT_MEMORY_STAT", job.dir.path().join("memory.stat"))
        .env("DEPOT_MEMORY_POLL_MS", "100")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let took = began.elapsed().as_secs_f64();
    let attempts = job.stub.attempts.lock().unwrap();
    let reports = &attempts[&job.id].reports;
    assert_eq!(reports.len(), 1, "{}", String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap(), reports[0].clone(), took)
}

fn stalling(step: u64, rounds: u64) -> String {
    format!(
        "printf 'workingset_refault_file 524288\\n' > \"$STAT\"; i=0; while [ $i -lt {rounds} ]; do i=$((i+1)); printf 'some avg10=0.00 avg60=0.00 avg300=0.00 total=0\\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=%s\\n' $((i*{step})) > \"$PRESSURE.tmp\"; mv \"$PRESSURE.tmp\" \"$PRESSURE\"; sleep 0.1; done"
    )
}

#[test]
fn a_command_stalled_past_the_limit_is_stopped_as_memory_starved() {
    let job = job(&stalling(200_000, 600), Some(1));
    let (code, report, took) = run(&job);
    assert_eq!(report.termination, Termination::MemoryStarved, "{report:?}");
    assert_eq!(code, 137);
    assert!(took < 30.0, "took {took}s");
    assert!(report.message.as_deref().unwrap().contains("memory"));
}

#[test]
fn a_memory_starved_report_reads_as_a_suspected_out_of_memory_failure() {
    let job = job(&stalling(200_000, 600), Some(1));
    let (_, report, _) = run(&job);
    let outcome = report.outcome();
    assert_eq!(outcome.outcome, OutcomeKind::CommandFailed);
    assert_eq!(outcome.error_code, Some(ErrorCode::OutOfMemory));
    assert_eq!(outcome.oom, OomEvidence::Suspected);
}

#[test]
fn the_report_carries_the_stall_and_the_bytes_read_back() {
    let job = job(&stalling(200_000, 600), Some(1));
    let (_, report, _) = run(&job);
    assert!(report.memory_stall_percent.unwrap() > 0, "{report:?}");
    assert_eq!(report.refault_bytes, Some(524_288 * 4096));
}

#[test]
fn the_warning_line_reaches_the_job_log_once_the_stall_is_high() {
    let job = job(&stalling(200_000, 600), Some(1));
    run(&job);
    let output = job.stub.attempts.lock().unwrap()[&job.id].output();
    assert!(output.contains("depot: memory-starved:"), "{output}");
    assert!(output.contains("ask for more memory"), "{output}");
}

#[test]
fn without_a_limit_the_command_runs_on_and_is_only_measured() {
    let job = job(&stalling(200_000, 20), None);
    let (code, report, _) = run(&job);
    assert_eq!((code, report.termination), (0, Termination::Exited));
    assert!(report.memory_stall_percent.is_some());
    assert_eq!(report.refault_bytes, Some(524_288 * 4096));
}

#[test]
fn a_command_that_does_not_stall_is_left_alone() {
    let job = job("sleep 1", Some(1));
    let (code, report, _) = run(&job);
    assert_eq!((code, report.termination), (0, Termination::Exited));
    assert_eq!(report.memory_stall_percent, Some(0));
    assert_eq!(report.refault_bytes, Some(0));
}

#[test]
fn a_long_job_with_a_moderate_stall_is_not_stopped() {
    let job = job(&stalling(30_000, 45), Some(1));
    let (code, report, _) = run(&job);
    assert_eq!(
        (code, report.termination),
        (0, Termination::Exited),
        "{report:?}"
    );
    assert!(report.memory_stall_percent.unwrap() < 50, "{report:?}");
}

#[test]
fn a_stall_that_comes_in_short_bursts_is_not_stopped() {
    let job = job(
        "i=0; while [ $i -lt 40 ]; do i=$((i+1)); n=$((i/4*4*200000)); printf 'full avg10=0.00 avg60=0.00 avg300=0.00 total=%s\\n' $n > \"$PRESSURE.tmp\"; mv \"$PRESSURE.tmp\" \"$PRESSURE\"; sleep 0.1; done",
        Some(1),
    );
    let (code, report, _) = run(&job);
    assert_eq!(
        (code, report.termination),
        (0, Termination::Exited),
        "{report:?}"
    );
}
