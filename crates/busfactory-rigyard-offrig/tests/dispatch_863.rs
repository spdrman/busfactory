mod lab863;

use std::fs;
use std::time::Duration;

use busfactory_rigyard_journal::schema::{OutcomeClass, UnknownReason};
use busfactory_rigyard_offrig::dispatch::{clean_env, Error};
use busfactory_rigyard_offrig::lifecycle::{State, Verdict};
use busfactory_rigyard_offrig::store::Error as StoreError;
use busfactory_rigyard_offrig::store::Refusal;
use lab863::*;

#[test]
fn an_admitted_command_runs_once_on_the_reserved_rig_with_an_explicit_rig_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(1, "rig-a", &["ok", "TOKEN-ONE"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1001);
    assert_eq!(lab.run(&admitted, attempt), 0);

    let runs = lab.runs();
    assert_eq!(runs.len(), 1, "one admitted command is one client run");
    let argv = strings(&runs[0]["argv"]);
    println!("ARGV|admitted-run|{}", runs[0]["argv"]);
    assert_eq!(argv[0], "run");
    assert_eq!(flag_values(&argv, "--rig"), ["rig-a"]);
    assert!(argv.contains(&"--json=stream".to_string()));
    assert!(argv.contains(&"--no-daemon".to_string()));
    assert_eq!(flag_values(&argv, "--conflict"), ["fail"]);
    assert_eq!(flag_values(&argv, "--report-file").len(), 1);
    assert_eq!(
        flag_values(&argv, "-e"),
        [format!("RIGYARD_ATTEMPT_ID={attempt}")]
    );
    assert_eq!(after_separator(&argv), ["ok", "TOKEN-ONE"]);

    assert_eq!(
        lab.effects(),
        [format!("attempt={attempt} rig=rig-a token=TOKEN-ONE")]
    );
    assert!(!lab.ran_on_the_client());
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Succeeded);
    let status = lab.adapter.store.status(attempt).unwrap();
    assert_eq!(status.state, State::Finished);
    assert_eq!(status.verdict, Some(Verdict::Finished));
}

#[test]
fn the_client_gets_a_clean_environment_no_stdin_and_its_own_process_group_863() {
    std::env::set_var("RY11_CANARY_SECRET", "ry11-canary-value-0001");
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(2, "rig-a", &["ok", "TOKEN-ENV"]);
    let admitted = lab.admit(&job);
    assert_eq!(lab.run(&admitted, uid(1002)), 0);

    let run = &lab.runs()[0];
    println!(
        "ENV|clean-environment|names={} no_telemetry={} stdin={} pgid_is_pid={}",
        run["env_names"],
        run["no_telemetry"],
        run["stdin"],
        run["pgid"] == run["pid"]
    );
    let names = strings(&run["env_names"]);
    assert!(
        !names.contains(&"RY11_CANARY_SECRET".to_string()),
        "{names:?}"
    );
    let allowed: Vec<String> = clean_env().into_iter().map(|(name, _)| name).collect();
    for name in &names {
        assert!(allowed.contains(name), "{name} reached the client");
    }
    assert_eq!(run["no_telemetry"], "1");
    assert!(names.contains(&"DO_NOT_TRACK".to_string()));
    assert_eq!(run["stdin"], "eof");
    assert_eq!(run["pgid"], run["pid"], "the client leads its own group");
    assert_ne!(
        run["pgid"], run["ppid"],
        "the client is not in the wrapper's group"
    );
    let stage = fs::canonicalize(
        lab.dir
            .join("work")
            .join(uid(1002).to_string())
            .join("stage"),
    )
    .unwrap();
    assert_eq!(run["cwd"], stage.to_string_lossy().as_ref());
    assert_ne!(run["cwd"], lab.root.to_string_lossy().as_ref());
    let everything = fs::read_to_string(lab.bin().join("invocations.ndjson")).unwrap();
    assert!(!everything.contains("ry11-canary-value-0001"));
}

#[test]
fn two_rig_names_for_one_host_share_one_slot_and_each_job_keeps_its_own_rig_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1"), ("rig-b", Mode::Far, "m1")], 1);
    let first = lab.job(3, "rig-a", &["ok", "TOKEN-A"]);
    let second = lab.job(4, "rig-b", &["ok", "TOKEN-B"]);
    let on_a = lab.admit(&first);
    assert!(
        matches!(
            lab.queue(&second, 1),
            busfactory_rigyard_admission::model::Status::Queued(_)
        ),
        "the second alias waits for the one slot of the shared host"
    );
    assert_eq!(lab.run(&on_a, uid(1003)), 0);
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, uid(1003), 2)
        .unwrap());
    lab.ledger.admit(2).unwrap();
    let on_b = match lab.ledger.status(second.job_id, 1, 2).unwrap() {
        busfactory_rigyard_admission::model::Status::Admitted(admitted) => admitted,
        other => panic!("{other:?}"),
    };
    assert_eq!(on_a.host_id, on_b.host_id);
    assert_eq!(lab.run(&on_b, uid(1004)), 0);

    let rigs: Vec<Vec<String>> = lab
        .runs()
        .iter()
        .map(|run| flag_values(&strings(&run["argv"]), "--rig"))
        .collect();
    println!("ARGV|alias-rigs|{rigs:?}");
    assert_eq!(rigs, [["rig-a"], ["rig-b"]]);
    assert_eq!(
        lab.effects(),
        [
            format!("attempt={} rig=rig-a token=TOKEN-A", uid(1003)),
            format!("attempt={} rig=rig-b token=TOKEN-B", uid(1004)),
        ]
    );
}

#[test]
fn a_rig_that_was_removed_ends_rejected_and_nothing_runs_anywhere_863() {
    let mut lab = Lab::new(&[("gone", Mode::Absent, "m1")], 2);
    let job = lab.job(5, "gone", &["ok", "TOKEN-GONE", "600"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1005);
    let sampler = watch("TOKEN-GONE");
    let code = lab.run(&admitted, attempt);
    std::thread::sleep(Duration::from_millis(200));
    let seen = sampler.stop();

    assert_eq!(code, 10);
    println!(
        "PROCS|rig-removed|argv={}|command_processes={}|far_effects={}|client_effects={}",
        lab.runs()[0]["argv"],
        seen.len(),
        lab.effects().len(),
        lab.ran_on_the_client()
    );
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    assert_eq!(
        receipts[0].outcome.error_code.as_deref(),
        Some("config_error")
    );
    assert_eq!(lab.runs().len(), 1);
    assert_eq!(
        flag_values(&strings(&lab.runs()[0]["argv"]), "--rig"),
        ["gone"]
    );
    assert!(seen.is_empty(), "a process carried the command: {seen:?}");
    assert!(lab.effects().is_empty());
    assert!(!lab.ran_on_the_client());
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 2)
        .unwrap());
}

#[test]
fn a_rig_that_is_unreachable_ends_rejected_and_nothing_runs_anywhere_863() {
    let mut lab = Lab::new(&[("down", Mode::Down, "m1")], 2);
    let job = lab.job(6, "down", &["ok", "TOKEN-DOWN", "600"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1006);
    let sampler = watch("TOKEN-DOWN");
    let code = lab.run(&admitted, attempt);
    std::thread::sleep(Duration::from_millis(200));
    let seen = sampler.stop();

    assert_eq!(code, 10);
    println!(
        "PROCS|rig-unreachable|argv={}|command_processes={}|far_effects={}|client_effects={}",
        lab.runs()[0]["argv"],
        seen.len(),
        lab.effects().len(),
        lab.ran_on_the_client()
    );
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    assert_eq!(
        receipts[0].outcome.error_code.as_deref(),
        Some("daemon_unreachable")
    );
    assert!(seen.is_empty(), "{seen:?}");
    assert!(lab.effects().is_empty());
    assert!(!lab.ran_on_the_client());
}

#[test]
fn the_detector_sees_a_command_that_runs_on_the_client_863() {
    let mut lab = Lab::new(&[("rig-l", Mode::Local, "m1")], 2);
    let job = lab.job(7, "rig-l", &["ok", "TOKEN-LOCAL", "400"]);
    let admitted = lab.admit(&job);
    let sampler = watch("TOKEN-LOCAL");
    assert_eq!(lab.run(&admitted, uid(1007)), 0);
    let seen = sampler.stop();
    println!(
        "PROCS|detector-control|command_processes={}|client_effects={}",
        seen.len(),
        lab.ran_on_the_client()
    );
    assert!(
        !seen.is_empty(),
        "the process listing never showed the command"
    );
    assert!(lab.ran_on_the_client());
}

#[test]
fn a_failing_command_is_command_failed_with_its_own_code_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(8, "rig-a", &["exit", "3"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1008);
    assert_eq!(lab.run(&admitted, attempt), 10);
    let outcome = &lab.receipts(attempt)[0].outcome;
    assert_eq!(outcome.class, OutcomeClass::CommandFailed);
    assert_eq!(outcome.command_exit_code, Some(3));
    assert_eq!(
        lab.adapter.store.status(attempt).unwrap().verdict,
        Some(Verdict::Failed)
    );
}

#[test]
fn a_client_that_loses_its_far_end_after_the_start_ends_unknown_and_is_not_retried_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(9, "rig-a", &["lose", "TOKEN-LOSE", "700"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1009);
    assert_eq!(lab.run(&admitted, attempt), 12);
    let outcome = &lab.receipts(attempt)[0].outcome;
    assert_eq!(outcome.class, OutcomeClass::Unknown);
    assert_eq!(outcome.unknown_reason, Some(UnknownReason::ClientLost));

    match lab.dispatch(&admitted, uid(1010)) {
        Err(Error::Store(StoreError::Refused(Refusal::PriorUnknown))) => {}
        other => panic!(
            "a second attempt was not refused: {:?}",
            other.map(|d| d.state)
        ),
    }
    assert_eq!(
        lab.runs().len(),
        1,
        "the second attempt never reached the client"
    );
    assert!(wait_until(10, || lab.effects_of(attempt) == 1));
    assert_eq!(lab.effects_of(uid(1010)), 0);
}

#[test]
fn output_that_is_not_json_and_has_no_end_event_ends_unknown_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let job = lab.job(10, "rig-a", &["malformed", "TOKEN-BAD"]);
    let admitted = lab.admit(&job);
    let attempt = uid(1011);
    assert_eq!(lab.run(&admitted, attempt), 12);
    let outcome = &lab.receipts(attempt)[0].outcome;
    assert_eq!(outcome.class, OutcomeClass::Unknown);
    assert_eq!(outcome.unknown_reason, Some(UnknownReason::ReportMissing));
    assert!(lab.adapter.store.journal.attempt(attempt).unwrap().held);
}

#[test]
fn a_command_that_outlives_its_limit_is_stopped_and_ends_timed_out_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let mut job = lab.job(11, "rig-a", &["hang", "TOKEN-HANG"]);
    job.limits.execution_timeout_seconds = 1;
    let admitted = lab.admit(&job);
    let attempt = uid(1012);
    lab.run(&admitted, attempt);
    assert_eq!(
        lab.receipts(attempt)[0].outcome.class,
        OutcomeClass::TimedOut
    );
    assert_eq!(lab.effects_of(attempt), 0);
}

fn replay(file: &str, name: &str, n: u128, recorded: &str) -> (Lab, uuid::Uuid) {
    let mut lab = Lab::new(&[(name, Mode::Far, "m1")], 2);
    let path = lab.bin().join("replay.ndjson");
    fs::write(&path, recorded).unwrap();
    let job = lab.job(n, name, &["replay", &path.to_string_lossy(), "125"]);
    let admitted = lab.admit(&job);
    let attempt = uid(n * 100);
    assert_eq!(lab.run(&admitted, attempt), 10, "{file}");
    (lab, attempt)
}

#[test]
fn the_recorded_real_client_error_for_an_unknown_rig_ends_rejected_863() {
    let recorded = include_str!("fixtures863/real-unknown-rig.ndjson");
    let (mut lab, attempt) = replay("unknown rig", "ry03-does-not-exist", 12, recorded);
    let outcome = &lab.receipts(attempt)[0].outcome;
    assert_eq!(outcome.class, OutcomeClass::Rejected);
    assert_eq!(outcome.error_code.as_deref(), Some("config_error"));
    assert!(!lab.adapter.store.journal.attempt(attempt).unwrap().held);
    assert!(lab.effects().is_empty());
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 2)
        .unwrap());
}

#[test]
fn the_recorded_real_client_error_for_an_unreachable_engine_ends_rejected_863() {
    let recorded = include_str!("fixtures863/real-docker-unreachable.ndjson");
    let (lab, attempt) = replay("unreachable", "ry03-docker-gone", 13, recorded);
    let outcome = &lab.receipts(attempt)[0].outcome;
    assert_eq!(outcome.class, OutcomeClass::Rejected);
    assert_eq!(outcome.error_code.as_deref(), Some("daemon_unreachable"));
    assert!(!lab.adapter.store.journal.attempt(attempt).unwrap().held);
    assert!(lab.effects().is_empty());
}
