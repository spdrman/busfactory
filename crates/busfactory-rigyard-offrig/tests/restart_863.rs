mod lab863;

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use busfactory_rigyard_journal::schema::{DispatchIntent, OutcomeClass, Target, TargetKind};
use busfactory_rigyard_journal::Journal;
use busfactory_rigyard_offrig::lifecycle::State;
use busfactory_rigyard_offrig::store::{Error as StoreError, Refusal};
use lab863::*;
use uuid::Uuid;

const ROLE: &str = "RY11_DISPATCHER";

fn marker(dir: &Path, phase: &str, attempt: Uuid) -> std::path::PathBuf {
    dir.join(format!("phase-{phase}-{attempt}"))
}

#[test]
fn dispatcher_entry() {
    let Ok(spec) = std::env::var(ROLE) else {
        return;
    };
    let parts: Vec<&str> = spec.split('|').collect();
    let dir = Path::new(parts[0]);
    let job_n: u128 = parts[1].parse().unwrap();
    let attempt = uid(parts[2].parse().unwrap());
    let stop_after = parts[3];
    let mut lab = Lab::attach(dir);
    let job_id = uid(job_n);
    let admitted = lab
        .ledger
        .active()
        .unwrap()
        .into_iter()
        .find(|reservation| reservation.job_id == job_id)
        .expect("the job holds a reservation");
    if stop_after == "begin" {
        let job = lab.adapter.store.journal.job(job_id).unwrap().unwrap();
        lab.adapter
            .store
            .begin(
                job_id,
                attempt,
                &DispatchIntent {
                    recorded_ms: busfactory_rigyard_offrig::now_ms(),
                    target: Target {
                        kind: TargetKind::Offrig,
                        name: job.trust.rig.unwrap().name,
                        arch: None,
                        id: None,
                    },
                    reservation_id: Some(admitted.reservation_id.clone()),
                    host_limit: Some(admitted.host_limit.clone()),
                },
            )
            .unwrap();
        fs::write(marker(dir, "begin", attempt), "").unwrap();
        loop {
            sleep(Duration::from_secs(1));
        }
    }
    if stop_after == "orphan" {
        lab.adapter.store.journal = Journal::open(&dir.join("store").join("journal.sqlite"))
            .unwrap()
            .with_kill_hook(|point| {
                if point == "intent:after_commit" {
                    std::process::exit(137);
                }
            });
    }
    let dispatched = lab.dispatch(&admitted, attempt).unwrap();
    fs::write(marker(dir, &format!("{:?}", dispatched.state), attempt), "").unwrap();
    match (stop_after, dispatched.child) {
        ("finish", Some(child)) => {
            wait(child);
        }
        ("spawn", _) => loop {
            sleep(Duration::from_secs(1));
        },
        _ => {}
    }
}

fn dispatcher(dir: &Path, job_n: u128, attempt: u128, stop_after: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "dispatcher_entry",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(
            ROLE,
            format!("{}|{job_n}|{attempt}|{stop_after}", dir.display()),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn kill_and_reap(mut child: Child) {
    child.kill().unwrap();
    let _ = child.wait();
}

fn admitted_job(lab: &mut Lab, n: u128, rig: &str, command: &[&str]) {
    let job = lab.job(n, rig, command);
    lab.admit(&job);
}

#[test]
fn killing_rigyard_after_the_intent_and_restarting_runs_the_attempt_once_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    admitted_job(&mut lab, 100, "rig-a", &["ok", "TOKEN-R1", "300"]);
    let attempt = uid(1100);

    let first = dispatcher(&lab.dir, 100, 1100, "begin");
    assert!(wait_until(30, || marker(&lab.dir, "begin", attempt).exists()));
    kill_and_reap(first);
    assert!(lab.runs().is_empty());
    assert_eq!(
        lab.adapter.store.status(attempt).unwrap().state,
        State::IntentPersisted
    );

    let second = dispatcher(&lab.dir, 100, 1100, "finish");
    assert_eq!(wait(second), 0);
    assert!(wait_until(30, || lab
        .adapter
        .store
        .status(attempt)
        .unwrap()
        .state
        == State::Finished));
    assert_eq!(lab.runs().len(), 1);
    assert_eq!(lab.effects_of(attempt), 1);

    let third = dispatcher(&lab.dir, 100, 1100, "finish");
    assert_eq!(wait(third), 0);
    assert_eq!(
        lab.runs().len(),
        1,
        "a restart after the end launched again"
    );
    assert_eq!(lab.effects_of(attempt), 1);
}

#[test]
fn killing_rigyard_right_after_the_wrapper_started_never_gives_a_second_client_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 12);
    for round in 0..8u128 {
        let n = 200 + round;
        admitted_job(
            &mut lab,
            n,
            "rig-a",
            &["ok", &format!("TOKEN-R2-{round}"), "300"],
        );
    }
    for round in 0..8u128 {
        let n = 200 + round;
        let attempt = uid(1200 + round);
        let first = dispatcher(&lab.dir, n, 1200 + round, "spawn");
        sleep(Duration::from_millis(round as u64 * 15));
        kill_and_reap(first);
        let second = dispatcher(&lab.dir, n, 1200 + round, "finish");
        assert_eq!(wait(second), 0, "round {round}");
        assert!(
            wait_until(40, || lab.adapter.store.status(attempt).unwrap().state
                == State::Finished),
            "round {round} never finished: {:?}",
            lab.adapter.store.status(attempt).unwrap().state
        );
        assert_eq!(lab.effects_of(attempt), 1, "round {round}");
    }
    let mut seen: Vec<String> = lab
        .runs()
        .iter()
        .map(|run| {
            strings(&run["argv"])
                .into_iter()
                .find(|word| word.starts_with("RIGYARD_ATTEMPT_ID="))
                .unwrap()
        })
        .collect();
    let launched = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!(
        seen.len(),
        launched,
        "one attempt id reached the client twice"
    );
    assert_eq!(launched, 8);
}

#[test]
fn killing_rigyard_in_the_middle_of_the_run_leaves_the_run_alone_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    admitted_job(&mut lab, 300, "rig-a", &["ok", "TOKEN-R3", "1500"]);
    let attempt = uid(1300);

    let first = dispatcher(&lab.dir, 300, 1300, "spawn");
    assert!(wait_until(30, || lab
        .adapter
        .store
        .status(attempt)
        .map(|status| status.state == State::Running)
        .unwrap_or(false)));
    kill_and_reap(first);

    let second = dispatcher(&lab.dir, 300, 1300, "finish");
    assert_eq!(wait(second), 0);
    assert_eq!(lab.runs().len(), 1);
    assert!(wait_until(30, || lab
        .adapter
        .store
        .status(attempt)
        .unwrap()
        .state
        == State::Finished));
    assert_eq!(lab.effects_of(attempt), 1);
    assert_eq!(
        lab.receipts(attempt)[0].outcome.class,
        OutcomeClass::Succeeded
    );
}

#[test]
fn a_restart_under_a_newer_owner_generation_cannot_start_the_old_attempt_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    admitted_job(&mut lab, 400, "rig-a", &["ok", "TOKEN-R4", "200"]);
    let attempt = uid(1400);

    let first = dispatcher(&lab.dir, 400, 1400, "begin");
    assert!(wait_until(30, || marker(&lab.dir, "begin", attempt).exists()));
    kill_and_reap(first);
    lab.adapter.store.fence().unwrap();

    let second = dispatcher(&lab.dir, 400, 1400, "finish");
    wait(second);
    assert!(lab.runs().is_empty(), "the old generation started a client");
    assert_eq!(lab.effects_of(attempt), 0);

    let handled = lab
        .adapter
        .store
        .reconcile_lost(busfactory_rigyard_offrig::now_ms() + 60_000, 1)
        .unwrap();
    assert_eq!(handled, [attempt]);
    assert_eq!(
        lab.receipts(attempt)[0].outcome.class,
        OutcomeClass::Rejected
    );

    let fresh = lab
        .ledger
        .active()
        .unwrap()
        .into_iter()
        .find(|a| a.job_id == uid(400))
        .unwrap();
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, attempt, 2)
        .unwrap());
    let job = lab.adapter.store.journal.job(uid(400)).unwrap().unwrap();
    let again = lab.queue(&job, 2);
    let busfactory_rigyard_admission::model::Status::Admitted(admitted) = again else {
        panic!("{again:?}");
    };
    assert_ne!(fresh.reservation_id, admitted.reservation_id);
    assert_eq!(lab.run(&admitted, uid(1401)), 0);
    assert_eq!(lab.effects_of(uid(1401)), 1);
    assert_eq!(lab.effects_of(attempt), 0);
}

#[test]
fn two_dispatchers_for_one_attempt_start_one_client_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    admitted_job(&mut lab, 500, "rig-a", &["ok", "TOKEN-R5", "400"]);
    let attempt = uid(1500);
    let one = dispatcher(&lab.dir, 500, 1500, "finish");
    let two = dispatcher(&lab.dir, 500, 1500, "finish");
    assert_eq!(wait(one), 0);
    assert_eq!(wait(two), 0);
    assert!(wait_until(30, || lab
        .adapter
        .store
        .status(attempt)
        .unwrap()
        .state
        == State::Finished));
    assert_eq!(lab.runs().len(), 1);
    assert_eq!(lab.effects_of(attempt), 1);
}

#[test]
fn a_kill_between_the_journal_intent_and_the_handle_row_is_adopted_on_restart_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    admitted_job(&mut lab, 600, "rig-a", &["ok", "TOKEN-R6", "200"]);
    let attempt = uid(1600);

    let first = dispatcher(&lab.dir, 600, 1600, "orphan");
    assert_eq!(wait(first), 137);
    assert!(lab.adapter.store.journal.attempt(attempt).is_ok());
    assert!(matches!(
        lab.adapter.store.status(attempt),
        Err(StoreError::Refused(Refusal::UnknownAttempt))
    ));
    assert!(lab.runs().is_empty());

    let second = dispatcher(&lab.dir, 600, 1600, "finish");
    assert_eq!(wait(second), 0);
    assert!(wait_until(30, || lab
        .adapter
        .store
        .status(attempt)
        .map(|s| s.state == State::Finished)
        .unwrap_or(false)));
    assert_eq!(lab.runs().len(), 1);
    assert_eq!(lab.effects_of(attempt), 1);
}
