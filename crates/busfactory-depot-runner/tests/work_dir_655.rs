#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use busfactory_depot_core::report::{PassengerManifest, TRIP_ENV, URL_ENV};
use busfactory_depot_core::{TicketId, TripId};
use tempfile::TempDir;

const TOKEN: &str = "trip-token-655";

struct Passenger {
    _stub: stub::Stub,
    address: String,
    id: String,
    dir: TempDir,
}

fn passenger(env: &[(&str, &str)]) -> Passenger {
    let stub = stub::serve("127.0.0.1:0", None);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
    let trip_id = TripId::new();
    let id = trip_id.to_string();
    let seen = dir.path().join("seen");
    let manifest = PassengerManifest {
        ticket_id: TicketId::new(),
        trip_id,
        argv: vec![
            "sh".into(),
            "-c".into(),
            format!("echo \"$CARGO_TARGET_DIR\" > {}", seen.display()),
        ],
        cwd: ".".into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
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
            ..Default::default()
        },
    );
    Passenger {
        address: stub.address.to_string(),
        _stub: stub,
        id,
        dir,
    }
}

fn runner(passenger: &Passenger, owned: bool) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_depot-runner"));
    command
        .env(URL_ENV, format!("http://{}", passenger.address))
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
    if owned {
        command.env("DEPOT_WORK_OWNED", "1");
    }
    command
}

fn seen(passenger: &Passenger) -> String {
    std::fs::read_to_string(passenger.dir.path().join("seen"))
        .unwrap()
        .trim()
        .to_string()
}

#[test]
fn cargo_builds_inside_the_trip_dir_unless_the_passenger_chose_elsewhere() {
    let passenger = passenger(&[]);
    let out = runner(&passenger, false).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let want = passenger
        .dir
        .path()
        .join("work")
        .join(&passenger.id)
        .join("target");
    assert_eq!(seen(&passenger), want.display().to_string());
}

#[test]
fn a_target_dir_the_passenger_sets_is_left_alone() {
    let passenger = passenger(&[("CARGO_TARGET_DIR", "/somewhere/else")]);
    runner(&passenger, false).output().unwrap();
    assert_eq!(seen(&passenger), "/somewhere/else");
}

#[test]
fn the_trip_dir_is_removed_when_the_runner_made_the_work_dir() {
    let passenger = passenger(&[]);
    runner(&passenger, false).output().unwrap();
    assert!(!passenger
        .dir
        .path()
        .join("work")
        .join(&passenger.id)
        .exists());
}

#[test]
fn the_trip_dir_is_left_for_the_volume_removal_when_the_work_dir_is_a_volume() {
    let passenger = passenger(&[]);
    runner(&passenger, true).output().unwrap();
    assert!(passenger
        .dir
        .path()
        .join("work")
        .join(&passenger.id)
        .exists());
}
