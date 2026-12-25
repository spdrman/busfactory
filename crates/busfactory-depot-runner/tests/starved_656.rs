#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::Instant;

use busfactory_depot_core::report::{
    FinalReport, PassengerManifest, Termination, TRIP_ENV, URL_ENV,
};
use busfactory_depot_core::{ErrorCode, OomEvidence, OutcomeKind, TicketId, TripId};
use tempfile::TempDir;

const TOKEN: &str = "trip-token-656";
const PRESSURE: &str = "full avg10=0.00 avg60=0.00 avg300=0.00 total=";

struct Passenger {
    stub: stub::Stub,
    id: String,
    dir: TempDir,
}

fn passenger(script: &str, limit: Option<u64>) -> Passenger {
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
    let trip_id = TripId::new();
    let id = trip_id.to_string();
    let manifest = PassengerManifest {
        ticket_id: TicketId::new(),
        trip_id,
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
        luggage: None,
        extra_luggage: BTreeMap::new(),
        execution_timeout_seconds: 120,
        parcels: Vec::new(),
        max_log_bytes: 1 << 20,
        max_parcel_bytes: 1 << 20,
        report_retry_seconds: 1800,
        max_memory_stall_seconds: limit,
    };
    stub.trips.lock().unwrap().insert(
        id.clone(),
        stub::Trip {
            token: TOKEN.into(),
            manifest: Some(manifest),
            ..Default::default()
        },
    );
    Passenger { stub, id, dir }
}

fn run(passenger: &Passenger) -> (i32, FinalReport, f64) {
    let began = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_depot-runner"))
        .env(URL_ENV, format!("http://{}", passenger.stub.address))
        .env(TRIP_ENV, &passenger.id)
        .env("DEPOT_TOKEN_FILE", passenger.dir.path().join("token"))
        .env("DEPOT_CA_FILE", passenger.dir.path().join("ca"))
        .env("DEPOT_WORK_DIR", passenger.dir.path().join("work"))
        .env(
            "DEPOT_MEMORY_EVENTS",
            passenger.dir.path().join("memory.events"),
        )
        .env(
            "DEPOT_MEMORY_PEAK",
            passenger.dir.path().join("memory.peak"),
        )
        .env("DEPOT_CPU_STAT", passenger.dir.path().join("cpu.stat"))
        .env(
            "DEPOT_MEMORY_PRESSURE",
            passenger.dir.path().join("memory.pressure"),
        )
        .env(
            "DEPOT_MEMORY_STAT",
            passenger.dir.path().join("memory.stat"),
        )
        .env("DEPOT_MEMORY_POLL_MS", "100")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let took = began.elapsed().as_secs_f64();
    let trips = passenger.stub.trips.lock().unwrap();
    let reports = &trips[&passenger.id].reports;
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
    let passenger = passenger(&stalling(200_000, 600), Some(1));
    let (code, report, took) = run(&passenger);
    assert_eq!(report.termination, Termination::MemoryStarved, "{report:?}");
    assert_eq!(code, 137);
    assert!(took < 30.0, "took {took}s");
    assert!(report.message.as_deref().unwrap().contains("memory"));
}

#[test]
fn a_memory_starved_report_reads_as_a_suspected_out_of_memory_failure() {
    let passenger = passenger(&stalling(200_000, 600), Some(1));
    let (_, report, _) = run(&passenger);
    let outcome = report.outcome();
    assert_eq!(outcome.outcome, OutcomeKind::CommandFailed);
    assert_eq!(outcome.error_code, Some(ErrorCode::OutOfMemory));
    assert_eq!(outcome.oom, OomEvidence::Suspected);
}

#[test]
fn the_report_carries_the_stall_and_the_bytes_read_back() {
    let passenger = passenger(&stalling(200_000, 600), Some(1));
    let (_, report, _) = run(&passenger);
    assert!(report.memory_stall_percent.unwrap() > 0, "{report:?}");
    assert_eq!(report.refault_bytes, Some(524_288 * 4096));
}

#[test]
fn the_warning_line_reaches_the_passenger_log_once_the_stall_is_high() {
    let passenger = passenger(&stalling(200_000, 600), Some(1));
    run(&passenger);
    let output = passenger.stub.trips.lock().unwrap()[&passenger.id].output();
    assert!(output.contains("depot: memory-starved:"), "{output}");
    assert!(output.contains("ask for more memory"), "{output}");
}

#[test]
fn without_a_limit_the_command_runs_on_and_is_only_measured() {
    let passenger = passenger(&stalling(200_000, 20), None);
    let (code, report, _) = run(&passenger);
    assert_eq!((code, report.termination), (0, Termination::Exited));
    assert!(report.memory_stall_percent.is_some());
    assert_eq!(report.refault_bytes, Some(524_288 * 4096));
}

#[test]
fn a_command_that_does_not_stall_is_left_alone() {
    let passenger = passenger("sleep 1", Some(1));
    let (code, report, _) = run(&passenger);
    assert_eq!((code, report.termination), (0, Termination::Exited));
    assert_eq!(report.memory_stall_percent, Some(0));
    assert_eq!(report.refault_bytes, Some(0));
}

#[test]
fn a_long_passenger_with_a_moderate_stall_is_not_stopped() {
    let passenger = passenger(&stalling(30_000, 45), Some(1));
    let (code, report, _) = run(&passenger);
    assert_eq!(
        (code, report.termination),
        (0, Termination::Exited),
        "{report:?}"
    );
    assert!(report.memory_stall_percent.unwrap() < 50, "{report:?}");
}

#[test]
fn a_stall_that_comes_in_short_bursts_is_not_stopped() {
    let passenger = passenger(
        "i=0; while [ $i -lt 40 ]; do i=$((i+1)); n=$((i/4*4*200000)); printf 'full avg10=0.00 avg60=0.00 avg300=0.00 total=%s\\n' $n > \"$PRESSURE.tmp\"; mv \"$PRESSURE.tmp\" \"$PRESSURE\"; sleep 0.1; done",
        Some(1),
    );
    let (code, report, _) = run(&passenger);
    assert_eq!(
        (code, report.termination),
        (0, Termination::Exited),
        "{report:?}"
    );
}
