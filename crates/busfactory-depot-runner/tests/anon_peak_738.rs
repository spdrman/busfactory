#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use busfactory_depot_core::report::{FinalReport, PassengerManifest, ATTEMPT_ENV, URL_ENV};
use busfactory_depot_core::{AttemptId, JobId};
use tempfile::TempDir;

const TOKEN: &str = "attempt-token-738";

struct Job {
    stub: stub::Stub,
    id: String,
    dir: TempDir,
}

fn job(script: &str) -> Job {
    let stub = stub::serve("127.0.0.1:0", None);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
    std::fs::write(
        dir.path().join("memory.pressure"),
        "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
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
    Job { stub, id, dir }
}

fn run(job: &Job) -> FinalReport {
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
    let attempts = job.stub.attempts.lock().unwrap();
    let reports = &attempts[&job.id].reports;
    assert_eq!(reports.len(), 1, "{}", String::from_utf8_lossy(&out.stderr));
    reports[0].clone()
}

fn stat(lines: &str) -> String {
    format!("printf '{lines}' > \"$STAT.tmp\"; mv \"$STAT.tmp\" \"$STAT\"")
}

#[test]
fn the_anon_peak_is_anon_plus_kernel_plus_shmem_at_the_highest_poll_738() {
    let script = format!(
        "{}; sleep 0.6; {}; sleep 0.3",
        stat("anon 1000\\nkernel 200\\nshmem 300\\nfile 99999\\nworkingset_refault_file 0\\n"),
        stat("anon 10\\nkernel 0\\nshmem 0\\nfile 99999\\nworkingset_refault_file 0\\n"),
    );
    let job = job(&script);
    let report = run(&job);
    assert_eq!(report.peak_anon_bytes, Some(1500), "{report:?}");
}

#[test]
fn page_cache_does_not_count_toward_the_anon_peak_738() {
    let job = job(&format!(
        "{}; sleep 0.6",
        stat("anon 100\\nfile 8000000000\\nactive_file 8000000000\\n")
    ));
    std::fs::write(job.dir.path().join("memory.peak"), "9000000000\n").unwrap();
    let report = run(&job);
    assert_eq!(report.peak_memory_bytes, Some(9_000_000_000));
    assert_eq!(report.peak_anon_bytes, Some(100), "{report:?}");
}

#[test]
fn a_kernel_without_the_kernel_field_adds_up_its_parts_738() {
    let script = format!(
        "{}; sleep 0.6",
        stat("anon 1000\\nkernel_stack 100\\npagetables 50\\nslab_unreclaimable 25\\nshmem 5\\n"),
    );
    let job = job(&script);
    let report = run(&job);
    assert_eq!(report.peak_anon_bytes, Some(1180), "{report:?}");
}

#[test]
fn no_memory_stat_means_no_anon_peak_738() {
    let job = job("true");
    std::fs::remove_file(job.dir.path().join("memory.stat")).unwrap();
    let report = run(&job);
    assert_eq!(report.peak_anon_bytes, None, "{report:?}");
}

#[test]
fn a_command_that_ends_before_two_polls_reports_no_anon_peak_738() {
    let job = job(&stat("anon 1000\\nkernel 0\\nshmem 0\\n"));
    std::fs::write(job.dir.path().join("memory.peak"), "5000\n").unwrap();
    let report = run(&job);
    assert_eq!(report.peak_memory_bytes, Some(5000));
    assert_eq!(report.peak_anon_bytes, None, "{report:?}");
}
