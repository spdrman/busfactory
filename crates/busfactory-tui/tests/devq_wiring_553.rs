mod common;

use busfactory_core::remote::{Ask, Remote};
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::{json, Value as Json};

const JOB: &str = "019a0000-0000-7000-8000-000000000001";
const ATTEMPT: &str = "019b0000-0000-7000-8000-000000000001";

fn rig() -> Rig {
    Rig::new(session(), (120, 40), Theme::recording())
}

fn register(job: &str, attempt: &str, submitter: &str) -> Ask {
    Ask::DevqRegister {
        job: job.into(),
        attempt: attempt.into(),
        submitter: submitter.into(),
        profile: "unit-test".into(),
        argv: vec!["cargo".into(), "test".into()],
        workspace: "/work/app".into(),
    }
}

fn call(r: &mut Rig, ask: Ask) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    rx.try_recv().expect("every call is answered at once")
}

#[test]
fn j553_a_register_hands_the_session_a_job_to_follow_with_its_origin() {
    let mut r = rig();
    call(&mut r, register(JOB, ATTEMPT, "claude-a")).unwrap();
    let entries = r.ui.take_devq_registered();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].job.to_string(), JOB);
    assert_eq!(entries[0].attempt.to_string(), ATTEMPT);
    assert_eq!(entries[0].origin, "claude-a");
    assert_eq!(entries[0].profile, "unit-test");
    assert_eq!(entries[0].argv, ["cargo", "test"]);
    assert!(r.ui.take_devq_registered().is_empty());
}

#[test]
fn j553_a_repeated_register_is_followed_once() {
    let mut r = rig();
    call(&mut r, register(JOB, ATTEMPT, "claude-a")).unwrap();
    call(&mut r, register(JOB, ATTEMPT, "someone-else")).unwrap();
    assert_eq!(r.ui.take_devq_registered().len(), 1);
}

#[test]
fn j553_an_id_that_is_not_a_devq_id_is_kept_but_not_followed() {
    let mut r = rig();
    let out = call(&mut r, register("job1", "a1", "claude-a")).unwrap();
    assert_eq!(out["accepted"], true);
    assert!(r.ui.take_devq_registered().is_empty());
}

#[test]
fn j553_status_lists_the_registered_jobs_tagged_devq() {
    let mut r = rig();
    call(&mut r, register(JOB, ATTEMPT, "claude-a")).unwrap();
    let out = call(&mut r, Ask::Status).unwrap();
    let jobs = out["devq_jobs"].as_array().expect("status has devq_jobs");
    assert_eq!(jobs.len(), 1, "{out}");
    assert_eq!(jobs[0]["tag"], "devq");
    assert_eq!(jobs[0]["job"], JOB);
    assert_eq!(jobs[0]["submitter"], "claude-a");
}

#[test]
fn j553_status_has_an_empty_devq_list_before_any_register() {
    let mut r = rig();
    let out = call(&mut r, Ask::Status).unwrap();
    assert_eq!(out["devq_jobs"], json!([]));
}

#[test]
fn j553_the_log_row_for_a_register_is_tagged_devq() {
    let mut r = rig();
    call(&mut r, register(JOB, ATTEMPT, "claude-a")).unwrap();
    let out = call(
        &mut r,
        Ask::Transcript {
            run: None,
            limit: None,
            since: None,
        },
    )
    .unwrap();
    let log = out["log"].to_string();
    assert!(log.contains("devq: registered job"), "{log}");
}
