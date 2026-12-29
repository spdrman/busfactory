mod common;

use std::path::PathBuf;
use std::process::{Command, Stdio};

use busfactory_rigyard_journal::journal::Journal;
use busfactory_rigyard_journal::schema::{
    EndEvidence, ExitSource, OomEvidence, Outcome, OutcomeClass, RawExit,
};
use busfactory_rigyard_offrig::lifecycle::{Event, State};
use busfactory_rigyard_offrig::now_ms;
use busfactory_rigyard_offrig::store::Store;
use common::{exit_code, uid, Lab};
use rusqlite::Connection;
use uuid::Uuid;

const CHILD_DIR: &str = "RY09_SETTLE_DIR";
const KILL_POINT: &str = "RY09_SETTLE_KILL";
const DEAD_PID: u32 = 2_000_000_000;
const CHILD_JOB: u128 = 7;
const POINTS: [&str; 5] = [
    "close:begin",
    "close:after_receipt",
    "close:after_update",
    "close:before_commit",
    "close:after_commit",
];

fn succeeded() -> Outcome {
    Outcome {
        class: OutcomeClass::Succeeded,
        unknown_reason: None,
        end_evidence: EndEvidence::RuntimeReport,
        command_exit_code: Some(0),
        signal: None,
        raw_exit: Some(RawExit {
            source: ExitSource::Offrig,
            code: 0,
        }),
        oom: OomEvidence::None,
        error_code: None,
        message: None,
    }
}

fn handle_state(store_dir: &std::path::Path, attempt: Uuid) -> Option<String> {
    let table = Connection::open(store_dir.join("handles.sqlite")).unwrap();
    table
        .query_row(
            "SELECT state FROM handles WHERE attempt_id = ?1",
            [attempt.to_string()],
            |row| row.get(0),
        )
        .ok()
}

fn running(lab: &mut Lab, n: u128) -> Uuid {
    let (_, attempt, ticket) = lab.dispatch(n);
    lab.store.claim(&ticket, DEAD_PID, now_ms()).unwrap();
    lab.store
        .record_spawn(attempt, DEAD_PID + 1, now_ms())
        .unwrap();
    lab.store
        .observe(attempt, Event::RunStart, now_ms())
        .unwrap();
    lab.store.observe(attempt, Event::Tick, now_ms()).unwrap();
    attempt
}

#[test]
fn settle_child() {
    let Ok(dir) = std::env::var(CHILD_DIR) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let point = std::env::var(KILL_POINT).unwrap();
    let mut store = Store::open(&dir).unwrap();
    store.journal = Journal::open(&dir.join("journal.sqlite"))
        .unwrap()
        .with_kill_hook(move |reached| {
            if reached == point {
                std::process::abort();
            }
        });
    store
        .settle(uid(CHILD_JOB + 100_000), now_ms(), succeeded())
        .unwrap();
}

#[test]
fn a_kill_between_the_handle_and_the_receipt_never_leaves_a_run_finished_without_a_receipt_861() {
    let mut failures = Vec::new();
    for point in POINTS {
        let mut lab = Lab::new();
        let attempt = running(&mut lab, CHILD_JOB);
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "settle_child", "--nocapture", "--test-threads=1"])
            .env(CHILD_DIR, lab.store_dir())
            .env(KILL_POINT, point)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success(), "the child was not killed at {point}");
        lab.reopen();
        let state = lab.store.status(attempt).unwrap().state;
        let receipts = lab.store.journal.receipts(attempt).unwrap().len();
        if state == State::Finished && receipts == 0 {
            failures.push(format!(
                "kill at {point}: the handle is Finished and the journal has no receipt"
            ));
        }
        lab.store.reconcile_lost(now_ms() + 60_000, 1_000).unwrap();
        let after = lab.store.status(attempt).unwrap();
        let receipts = lab.store.journal.receipts(attempt).unwrap();
        if receipts.len() != 1 {
            failures.push(format!(
                "kill at {point}: after recovery the journal has {} receipts, expected 1",
                receipts.len()
            ));
        }
        if !matches!(after.state, State::Finished | State::Unknown) {
            failures.push(format!(
                "kill at {point}: after recovery the handle is {:?}",
                after.state
            ));
        }
        let committed = point == "close:after_commit";
        let expected = if committed {
            (State::Finished, OutcomeClass::Succeeded)
        } else {
            (State::Unknown, OutcomeClass::Unknown)
        };
        if (after.state, after.last_class) != (expected.0, Some(expected.1)) {
            failures.push(format!(
                "kill at {point}: after recovery the handle is {:?} with class {:?}, expected {:?} with {:?}",
                after.state, after.last_class, expected.0, expected.1
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_reader_that_sees_the_handle_finished_finds_the_receipt_861() {
    let mut lab = Lab::new();
    let reader = Journal::open(&lab.store_dir().join("journal.sqlite")).unwrap();
    let mut early = 0;
    for n in 0..150u128 {
        let attempt = running(&mut lab, 3_000 + n);
        let dir = lab.store_dir();
        let writer = std::thread::spawn(move || {
            Store::open(&dir)
                .unwrap()
                .settle(attempt, now_ms(), succeeded())
                .unwrap();
        });
        let mut saw_finished = false;
        while !writer.is_finished() {
            if handle_state(&lab.store_dir(), attempt).as_deref() == Some("finished") {
                saw_finished = true;
                break;
            }
        }
        if saw_finished && reader.receipts(attempt).unwrap().is_empty() {
            early += 1;
        }
        writer.join().unwrap();
    }
    assert_eq!(
        early, 0,
        "the handle said Finished before the receipt existed, {early} times in 150 runs"
    );
}

#[test]
fn the_restart_scenario_repeated_never_shows_finished_before_the_receipt_861() {
    let mut lab = Lab::new();
    let reader = Journal::open(&lab.store_dir().join("journal.sqlite")).unwrap();
    let mut early = Vec::new();
    for n in 0..24u128 {
        let (_, attempt, ticket) = lab.dispatch(4_000 + n);
        let mut wrapper = lab.wrapper(&ticket, &[("RY09_RUN_MS", "200")], &[]);
        let mut saw_finished = false;
        while wrapper.try_wait().unwrap().is_none() {
            if handle_state(&lab.store_dir(), attempt).as_deref() == Some("finished") {
                saw_finished = true;
                break;
            }
        }
        if saw_finished && reader.receipts(attempt).unwrap().is_empty() {
            early.push(n);
        }
        let code = exit_code(&mut wrapper);
        let stderr = std::fs::read_to_string(lab.dir.path().join(format!("{attempt}.stderr")))
            .unwrap_or_default();
        assert_eq!(code, 0, "run {n}: wrapper stderr: {stderr}");
        assert_eq!(reader.receipts(attempt).unwrap().len(), 1);
    }
    assert!(
        early.is_empty(),
        "the handle said Finished before the receipt existed in runs {early:?} of 24"
    );
}
