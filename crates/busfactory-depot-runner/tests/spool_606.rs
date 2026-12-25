#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use busfactory_depot_core::report::{PassengerManifest, TRIP_ENV, URL_ENV};
use busfactory_depot_core::{TicketId, TripId};
use tempfile::TempDir;

const TOKEN: &str = "trip-token-606";

struct Passenger {
    stub: stub::Stub,
    id: String,
    dir: TempDir,
}

fn passenger() -> Passenger {
    let stub = stub::serve("127.0.0.1:0", None);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
    let trip_id = TripId::new();
    let id = trip_id.to_string();
    let manifest = PassengerManifest {
        ticket_id: TicketId::new(),
        trip_id,
        argv: vec!["true".into()],
        cwd: ".".into(),
        env: BTreeMap::new(),
        luggage: None,
        extra_luggage: BTreeMap::new(),
        execution_timeout_seconds: 60,
        parcels: Vec::new(),
        max_log_bytes: 1 << 20,
        max_parcel_bytes: 1 << 20,
        report_retry_seconds: 1,
        max_memory_stall_seconds: None,
    };
    stub.trips.lock().unwrap().insert(
        id.clone(),
        stub::Trip {
            token: TOKEN.into(),
            manifest: Some(manifest),
            refuse_report: true,
            ..Default::default()
        },
    );
    Passenger { stub, id, dir }
}

fn runner(passenger: &Passenger, spool: Option<&std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_depot-runner"));
    command
        .env(URL_ENV, format!("http://{}", passenger.stub.address))
        .env(TRIP_ENV, &passenger.id)
        .env("DEPOT_TOKEN_FILE", passenger.dir.path().join("token"))
        .env("DEPOT_CA_FILE", passenger.dir.path().join("ca"))
        .env("DEPOT_WORK_DIR", passenger.dir.path().join("work"))
        .env(
            "DEPOT_MEMORY_EVENTS",
            passenger.dir.path().join("memory.events"),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(spool) = spool {
        command.env("DEPOT_SPOOL_DIR", spool);
    }
    command
}

#[test]
fn a_report_that_cannot_be_delivered_is_spooled_and_the_runner_exits_with_the_commands_code() {
    let passenger = passenger();
    let spool = passenger.dir.path().join("spool");
    let out = runner(&passenger, Some(&spool)).output().unwrap();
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
        format!("{}.json", passenger.id)
    );
    assert_eq!(
        files[0].metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(passenger.stub.trips.lock().unwrap()[&passenger.id]
        .reports
        .is_empty());
}

#[test]
fn without_a_spool_directory_an_undeliverable_report_is_still_an_infrastructure_failure() {
    let passenger = passenger();
    assert_eq!(
        runner(&passenger, None).output().unwrap().status.code(),
        Some(205)
    );
}

#[test]
fn hand_in_delivers_what_was_spooled_and_clears_it() {
    let passenger = passenger();
    let spool = passenger.dir.path().join("spool");
    runner(&passenger, Some(&spool)).output().unwrap();
    passenger
        .stub
        .trips
        .lock()
        .unwrap()
        .get_mut(&passenger.id)
        .unwrap()
        .refuse_report = false;
    let out = Command::new(env!("CARGO_BIN_EXE_depot-runner"))
        .args(["hand-in", spool.to_str().unwrap(), "--once"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reports = passenger.stub.trips.lock().unwrap()[&passenger.id]
        .reports
        .clone();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].command_exit_code, Some(0));
    assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 0);
}

#[test]
fn hand_in_keeps_the_spool_while_the_coordinator_still_refuses() {
    let passenger = passenger();
    let spool = passenger.dir.path().join("spool");
    runner(&passenger, Some(&spool)).output().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_depot-runner"))
        .args(["hand-in", spool.to_str().unwrap(), "--once"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 1);
}
