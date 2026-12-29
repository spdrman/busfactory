mod common;

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_journal::Journal;
use common::*;
use uuid::Uuid;

const CHILD_DIR: &str = "RIGYARD_CRASH_DIR";
const KILL_AT: &str = "RIGYARD_KILL_AT";

fn life(journal: &mut Journal, acks: &mut File) {
    let mut ack = |what: &str, id: Uuid| writeln!(acks, "{what} {id}").unwrap();

    let a = job_with("a", 1);
    journal.submit(&a).unwrap();
    ack("submit", a.job_id);
    journal.submit(&a).unwrap();
    journal
        .record_intent(a.job_id, id(101), &intent_local())
        .unwrap();
    ack("intent", id(101));
    journal.confirm_launch(id(101), &launch_at(2_500)).unwrap();
    ack("launch", id(101));
    journal.close(id(101), 9_000, &succeeded()).unwrap();
    ack("close", id(101));

    let b = job_with("b", 2);
    journal.submit(&b).unwrap();
    ack("submit", b.job_id);
    journal
        .record_intent(b.job_id, id(102), &intent_offrig())
        .unwrap();
    ack("intent", id(102));
    journal.confirm_launch(id(102), &launch_at(2_500)).unwrap();
    ack("launch", id(102));
    journal.request_cancel(b.job_id, 5_000).unwrap();
    ack("cancel", b.job_id);
    journal.close(id(102), 9_000, &cancelled()).unwrap();
    ack("close", id(102));

    let c = job_with("c", 3);
    journal.submit(&c).unwrap();
    ack("submit", c.job_id);
    journal
        .record_intent(c.job_id, id(103), &intent_local())
        .unwrap();
    ack("intent", id(103));
    journal.confirm_launch(id(103), &launch_at(2_500)).unwrap();
    ack("launch", id(103));
    for held in journal.recover(6_000).unwrap() {
        ack("held", held);
    }
    journal.resolve(id(103), 7_000, &succeeded()).unwrap();
    ack("resolve", id(103));
    journal
        .record_intent(c.job_id, id(113), &intent_local())
        .unwrap();
    ack("intent", id(113));
    journal.confirm_launch(id(113), &launch_at(7_500)).unwrap();
    ack("launch", id(113));
    journal.close(id(113), 9_000, &command_failed(2)).unwrap();
    ack("close", id(113));

    let d = job_with("d", 4);
    journal.submit(&d).unwrap();
    ack("submit", d.job_id);
    journal
        .record_intent(d.job_id, id(104), &intent_local())
        .unwrap();
    ack("intent", id(104));
    for held in journal.recover(8_000).unwrap() {
        ack("held", held);
    }
    journal.resolve(id(104), 8_500, &rejected()).unwrap();
    ack("resolve", id(104));
}

#[test]
fn child() {
    let Ok(dir) = std::env::var(CHILD_DIR) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let kill_at: Option<usize> = std::env::var(KILL_AT).ok().and_then(|v| v.parse().ok());
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let hook_seen = seen.clone();
    let mut journal = Journal::open(&dir.join("journal.sqlite"))
        .unwrap()
        .with_kill_hook(move |point| {
            let mut seen = hook_seen.lock().unwrap();
            seen.push(point.to_string());
            if kill_at == Some(seen.len()) {
                std::process::abort();
            }
        });
    let mut acks = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("acks.log"))
        .unwrap();
    life(&mut journal, &mut acks);
    std::fs::write(
        dir.join("points.txt"),
        seen.lock().unwrap().join("\n") + "\n",
    )
    .unwrap();
}

fn run_child(dir: &Path, kill_at: Option<usize>) -> std::process::ExitStatus {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "child", "--nocapture", "--test-threads=1"])
        .env(CHILD_DIR, dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(point) = kill_at {
        command.env(KILL_AT, point.to_string());
    }
    command.status().unwrap()
}

fn acks(dir: &Path) -> Vec<(String, Uuid)> {
    std::fs::read_to_string(dir.join("acks.log"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let (what, id) = line.split_once(' ').unwrap();
            (what.to_string(), id.parse().unwrap())
        })
        .collect()
}

#[test]
fn the_kill_points_of_a_job_life_are_the_ones_on_record() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_child(dir.path(), None).success());
    let seen = std::fs::read_to_string(dir.path().join("points.txt")).unwrap();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/kill-points.txt");
    let golden =
        std::fs::read_to_string(path).unwrap_or_else(|_| panic!("golden file missing: {path}"));
    assert_eq!(
        seen, golden,
        "a write step was added, removed or renamed in a job's life"
    );
    assert!(Journal::open(&dir.path().join("journal.sqlite"))
        .unwrap()
        .check()
        .unwrap()
        .is_empty());
}

#[test]
fn reload_is_consistent_after_a_kill_at_every_point() {
    let dry = tempfile::tempdir().unwrap();
    assert!(run_child(dry.path(), None).success());
    let points: Vec<String> = std::fs::read_to_string(dry.path().join("points.txt"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    let mut left_unsettled = 0;
    for (index, name) in points.iter().enumerate() {
        let kill = index + 1;
        let dir = tempfile::tempdir().unwrap();
        let status = run_child(dir.path(), Some(kill));
        assert!(
            !status.success(),
            "kill point {kill} ({name}) did not end the writer"
        );
        let at = format!("kill point {kill} ({name})");
        let mut journal = Journal::open(&dir.path().join("journal.sqlite")).unwrap();
        let problems = journal.check().unwrap();
        assert!(problems.is_empty(), "{at}: {problems:?}");

        for (what, id) in acks(dir.path()) {
            match what.as_str() {
                "submit" => assert!(
                    journal.job(id).unwrap().is_some(),
                    "{at}: job {id} was lost"
                ),
                "intent" => {
                    let attempt = journal.attempt(id).unwrap();
                    assert!(!attempt.intent.target.name.is_empty(), "{at}");
                    assert!(attempt.intent.recorded_ms > 0, "{at}");
                }
                "launch" => assert!(
                    journal.attempt(id).unwrap().phase >= AttemptPhase::LaunchConfirmed,
                    "{at}"
                ),
                "close" => {
                    assert_eq!(
                        journal.attempt(id).unwrap().phase,
                        AttemptPhase::Closed,
                        "{at}"
                    );
                    assert_eq!(journal.receipts(id).unwrap().len(), 1, "{at}");
                }
                "cancel" => assert!(journal.cancel_requested_ms(id).unwrap().is_some(), "{at}"),
                "held" => assert_eq!(
                    journal.attempt(id).unwrap().phase,
                    AttemptPhase::Closed,
                    "{at}"
                ),
                "resolve" => {
                    assert!(!journal.attempt(id).unwrap().held, "{at}");
                    assert_eq!(
                        journal.receipts(id).unwrap().last().unwrap().revision,
                        2,
                        "{at}"
                    );
                }
                other => panic!("unknown ack {other}"),
            }
        }

        let held = journal.recover(10_000).unwrap();
        left_unsettled += usize::from(!held.is_empty());
        for attempt in &held {
            let receipts = journal.receipts(*attempt).unwrap();
            assert_eq!(receipts.len(), 1, "{at}");
            assert_eq!(
                receipts[0].outcome.class,
                OutcomeClass::Unknown,
                "{at}: an open attempt became {:?}",
                receipts[0].outcome.class
            );
            assert_eq!(
                receipts[0].outcome.unknown_reason,
                Some(UnknownReason::CrashRecovery),
                "{at}"
            );
            assert!(receipts[0].outcome.command_exit_code.is_none(), "{at}");
        }
        assert!(journal.check().unwrap().is_empty(), "{at}");
        assert!(
            journal.recover(10_001).unwrap().is_empty(),
            "{at}: recovery is not idempotent"
        );

        let tally = journal.tally().unwrap();
        assert_eq!(
            tally.attempts,
            tally.receipts - u32::try_from(extra_revisions(&journal)).unwrap(),
            "{at}"
        );
        for job in journal.held_jobs().unwrap() {
            for attempt in journal
                .attempts(job)
                .unwrap()
                .into_iter()
                .filter(|a| a.held)
            {
                journal
                    .resolve(attempt.attempt_id, 11_000, &cancelled())
                    .unwrap();
            }
            if journal.cancel_requested_ms(job).unwrap().is_none() {
                journal
                    .record_intent(job, Uuid::now_v7(), &intent_local())
                    .unwrap();
            }
        }
        assert!(journal.check().unwrap().is_empty(), "{at}");
        assert!(journal.held_jobs().unwrap().is_empty(), "{at}");
    }
    println!("kill points covered: {}", points.len());
    println!("kills that left an attempt open and needed recovery: {left_unsettled}");
    assert!(left_unsettled > 0);
}

fn extra_revisions(journal: &Journal) -> usize {
    let mut extra = 0;
    for job in 1..=4u128 {
        for attempt in journal.attempts(id(job)).unwrap() {
            extra += journal.receipts(attempt.attempt_id).unwrap().len() - 1;
        }
    }
    extra
}

#[test]
#[ignore]
fn print_points() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_child(dir.path(), None).success());
    print!(
        "=== kill-points.txt\n{}=== end\n",
        std::fs::read_to_string(dir.path().join("points.txt")).unwrap()
    );
}
