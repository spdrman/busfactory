mod lab863;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::process::{Command, Stdio};

use busfactory_rigyard_journal::schema::{DispatchIntent, OutcomeClass, Target, TargetKind};
use busfactory_rigyard_offrig::dispatch::{Error, Unsupported};
use busfactory_rigyard_offrig::lifecycle::State;
use lab863::*;

fn refused(result: Result<busfactory_rigyard_offrig::dispatch::Dispatched, Error>) -> Unsupported {
    match result {
        Err(Error::Unsupported(reason)) => reason,
        Err(other) => panic!("another error: {other}"),
        Ok(dispatched) => panic!("it was dispatched, state {:?}", dispatched.state),
    }
}

fn begin(
    lab: &mut Lab,
    job_n: u128,
    rig: &str,
    attempt: uuid::Uuid,
) -> busfactory_rigyard_offrig::store::StartTicket {
    let job = lab.job(job_n, rig, &["ok", "TOKEN-PIN"]);
    let admitted = lab.admit(&job);
    lab.adapter
        .store
        .begin(
            job.job_id,
            attempt,
            &DispatchIntent {
                recorded_ms: busfactory_rigyard_offrig::now_ms(),
                target: Target {
                    kind: TargetKind::Offrig,
                    name: rig.into(),
                    arch: None,
                    id: None,
                },
                reservation_id: Some(admitted.reservation_id.clone()),
                host_limit: Some(admitted.host_limit.clone()),
            },
        )
        .unwrap()
}

fn wrapper(
    lab: &Lab,
    ticket: &busfactory_rigyard_offrig::store::StartTicket,
    flags: &[(&str, String)],
    client_rig: &str,
) -> i32 {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rigyard-wrap"));
    command
        .arg("dispatch")
        .args(["--store", &lab.dir.join("store").to_string_lossy()])
        .args(["--attempt", &ticket.attempt_id.to_string()])
        .args(["--generation", &ticket.generation.to_string()]);
    for (name, value) in flags {
        command.args([name, value.as_str()]);
    }
    let report = lab.dir.join("work").join("report.json");
    command
        .arg("--")
        .arg(lab.bin().join("offrig"))
        .args(["run", "--rig", client_rig, "--json=stream", "--report-file"])
        .arg(report)
        .args(["--no-daemon", "--conflict", "fail", "-e"])
        .arg(format!("RIGYARD_ATTEMPT_ID={}", ticket.attempt_id))
        .args(["--", "ok", "TOKEN-PIN"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    wait(command.spawn().unwrap())
}

fn flags(lab: &Lab, rig: &str) -> Vec<(&'static str, String)> {
    vec![
        ("--rig", rig.to_string()),
        ("--cwd", lab.root.to_string_lossy().into_owned()),
        ("--pin-sha256", lab.adapter.pin.sha256.clone()),
        ("--pin-version", lab.adapter.pin.version.clone()),
    ]
}

#[test]
fn the_pinned_binary_runs_and_the_version_is_read_only_after_the_hash_matches_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(30, "rig-a", &["ok", "TOKEN-PIN"]);
    let admitted = lab.admit(&job);
    assert_eq!(lab.run(&admitted, uid(3001)), 0);
    assert_eq!(lab.runs().len(), 1);
    assert!(lab.versions() >= 1);
}

#[test]
fn a_binary_with_one_extra_byte_is_refused_and_never_executed_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let mut file = OpenOptions::new()
        .append(true)
        .open(lab.bin().join("offrig"))
        .unwrap();
    file.write_all(&[0]).unwrap();
    drop(file);
    let job = lab.job(31, "rig-a", &["ok", "TOKEN-PIN"]);
    let admitted = lab.admit(&job);
    let attempt = uid(3002);
    assert_eq!(
        refused(lab.dispatch(&admitted, attempt)),
        Unsupported::PinMismatch
    );
    assert!(
        lab.invocations().is_empty(),
        "the modified binary was executed"
    );
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    assert!(receipts[0]
        .outcome
        .message
        .as_deref()
        .unwrap()
        .contains("pin_mismatch"));
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 2)
        .unwrap());
}

#[test]
fn a_binary_that_hashes_right_but_reports_another_version_is_refused_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    fs::write(lab.bin().join("version"), "0.11.4\n").unwrap();
    let job = lab.job(32, "rig-a", &["ok", "TOKEN-PIN"]);
    let admitted = lab.admit(&job);
    assert_eq!(
        refused(lab.dispatch(&admitted, uid(3003))),
        Unsupported::VersionMismatch
    );
    assert_eq!(lab.runs().len(), 0);
}

#[test]
fn a_missing_binary_is_refused_by_name_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    fs::remove_file(lab.bin().join("offrig")).unwrap();
    let job = lab.job(33, "rig-a", &["ok", "TOKEN-PIN"]);
    let admitted = lab.admit(&job);
    assert_eq!(
        refused(lab.dispatch(&admitted, uid(3004))),
        Unsupported::BinaryMissing
    );
}

#[test]
fn the_wrapper_checks_the_pin_again_right_before_it_starts_the_client_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let attempt = uid(3005);
    let ticket = begin(&mut lab, 34, "rig-a", attempt);
    let mut given = flags(&lab, "rig-a");
    given[2].1 = "0".repeat(64);
    assert_eq!(wrapper(&lab, &ticket, &given, "rig-a"), 64);
    assert!(lab.invocations().is_empty());
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    assert!(receipts[0]
        .outcome
        .message
        .as_deref()
        .unwrap()
        .contains("pin_mismatch"));
}

#[test]
fn the_wrapper_refuses_to_start_when_any_of_its_four_flags_is_missing_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let attempt = uid(3006);
    let ticket = begin(&mut lab, 35, "rig-a", attempt);
    for missing in 0..4 {
        let mut given = flags(&lab, "rig-a");
        given.remove(missing);
        assert_eq!(wrapper(&lab, &ticket, &given, "rig-a"), 64);
    }
    assert_eq!(wrapper(&lab, &ticket, &[], "rig-a"), 64);
    assert!(lab.invocations().is_empty());
    assert_eq!(
        lab.adapter.store.status(attempt).unwrap().state,
        State::IntentPersisted,
        "a usage error must not claim the attempt"
    );
}

#[test]
fn the_wrapper_refuses_a_rig_that_is_not_the_one_in_the_persisted_intent_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1"), ("rig-b", Mode::Far, "m1")], 2);

    let attempt = uid(3007);
    let ticket = begin(&mut lab, 36, "rig-a", attempt);
    assert_eq!(wrapper(&lab, &ticket, &flags(&lab, "rig-b"), "rig-b"), 64);
    assert!(lab.invocations().is_empty());
    assert!(lab.receipts(attempt)[0]
        .outcome
        .message
        .as_deref()
        .unwrap()
        .contains("rig_mismatch"));

    let attempt = uid(3008);
    let ticket = begin(&mut lab, 37, "rig-a", attempt);
    assert_eq!(wrapper(&lab, &ticket, &flags(&lab, "rig-a"), "rig-b"), 64);
    assert!(lab.invocations().is_empty());
    assert!(lab.receipts(attempt)[0]
        .outcome
        .message
        .as_deref()
        .unwrap()
        .contains("rig_mismatch"));
}

#[test]
fn the_wrapper_starts_the_client_when_pin_rig_and_directory_agree_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let attempt = uid(3009);
    let ticket = begin(&mut lab, 38, "rig-a", attempt);
    assert_eq!(wrapper(&lab, &ticket, &flags(&lab, "rig-a"), "rig-a"), 0);
    assert_eq!(lab.runs().len(), 1);
    assert_eq!(lab.effects_of(attempt), 1);
}
