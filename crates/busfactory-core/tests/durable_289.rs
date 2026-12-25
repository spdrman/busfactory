//! #289: busfactory-owned journey state survives a restart. A restart mid-route rebuilds every decision
//! and resumes only what busfactory owns, a crash after an irreversible action that may have happened
//! waits for a person instead of running it again, and a retry is a new attempt with a new id while
//! the old trace stays as it was.

use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::driver_handoff::{
    item, preview, preview_sha256, record, Context, Decision, DriverHandoffError, DriverTransfer,
    Party,
};
use busfactory_core::route::durable::{attempts, trace, DurableError, Input, Run};
use busfactory_core::route::sched::{Action, EventKind, JourneyState, Outcome, Status};
use busfactory_core::route::{Route, Runtime};
use busfactory_core::{DriverDef, DriverName, Redactor};
use indexmap::IndexMap;
use serde_json::Value;

fn drivers() -> IndexMap<DriverName, DriverDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().drivers
}

fn plan_of(text: &str) -> Value {
    let wf = Route::parse("t", text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    compile(&wf, text, &drivers(), &Redactor::new()).unwrap_or_else(|p| panic!("{p:?}"))
}

/// One stop that runs a shell: it can change things outside busfactory that cannot be taken back.
const DEPLOY: &str = r#"
name = "deploy"
description = "one irreversible stop"

[[stop]]
id = "deploy"
driver = "general"
requires = ["shell"]
prompt = "Deploy: {{input}}"

[approvals]
required_for = ["shell"]
"#;

const ONE_READ: &str = r#"
name = "one-read"
description = "one read"

[[stop]]
id = "a"
driver = "explore"
requires = ["repo_read"]
prompt = "Look: {{input}}"
"#;

fn started(actions: &[Action]) -> Vec<&str> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Start { stop, .. } => Some(stop.as_str()),
            Action::Stop { .. } => None,
        })
        .collect()
}

fn go(journey: &mut Run, input: Input) -> Vec<Action> {
    journey.apply(input).unwrap_or_else(|e| panic!("{e}"))
}

fn advance(journey: &mut Run) -> Vec<Action> {
    go(journey, Input::Advance)
}

fn approve(journey: &mut Run, stop: &str) {
    go(
        journey,
        Input::Approve {
            stop: stop.into(),
            by: "rom".into(),
        },
    );
}

fn report_ok(journey: &mut Run, stop: &str) {
    go(
        journey,
        Input::Report {
            stop: stop.into(),
            outcome: Outcome::Completed {
                artifact_valid: true,
            },
        },
    );
}

fn accounts(journey: &mut Run, keys: &[&str]) {
    for k in keys {
        go(
            journey,
            Input::SetAccount {
                stop: (*k).into(),
                provider: "anthropic".into(),
                account: "main".into(),
            },
        );
    }
}

#[test]
fn a_restart_mid_route_rebuilds_the_decisions_and_resumes_only_busfactory_owned_stops() {
    // A plan stop, then a busfactory stop and a Claude CLI stop at once. Every stop is held for a yes.
    let fan = r#"
name = "fan"
description = "plan, then look and scan at once"

[[stop]]
id = "plan"
driver = "explore"
requires = ["repo_read"]
prompt = "Plan: {{input}}"

[[stop]]
id = "look"
driver = "explore"
runtime = "cli.claude"
requires = ["repo_read"]
prompt = "Look: {{input}}"

[[stop]]
id = "scan"
driver = "explore"
requires = ["repo_read"]
prompt = "Scan: {{input}}"

[[connection]]
from = "plan"
to = "look"
when = "plan.completed"

[[connection]]
from = "plan"
to = "scan"
when = "plan.completed"

[limits]
max_parallel = 2

[approvals]
required_for = ["repo_read"]
"#;
    let reasons = |journey: &Run, stop: &str| -> Vec<String> {
        journey
            .route_scheduler()
            .events()
            .iter()
            .filter(|e| e.stop.as_deref() == Some(stop))
            .map(|e| e.reason_code.clone())
            .collect()
    };
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan_of(fan)).unwrap();
    let id = journey.journey_id();
    accounts(&mut journey, &["plan", "look", "scan"]);
    assert!(started(&advance(&mut journey)).is_empty());
    approve(&mut journey, "plan");
    assert_eq!(started(&advance(&mut journey)), ["plan"]);
    report_ok(&mut journey, "plan");
    advance(&mut journey);
    approve(&mut journey, "look");
    approve(&mut journey, "scan");
    assert_eq!(started(&advance(&mut journey)), ["look", "scan"]);
    let before = journey.route_scheduler().clone();
    // The process dies with both running.
    drop(journey);

    let back = Run::open(root.path(), id).unwrap();
    // Every decision is back as it was made, plus the interrupt the restart records.
    let events = back.route_scheduler().events();
    assert_eq!(&events[..before.events().len()], before.events());
    let granted: Vec<(&str, &Value)> = events
        .iter()
        .filter(|e| e.kind == EventKind::ApprovalGranted)
        .map(|e| (e.stop.as_deref().unwrap(), &e.detail["by"]))
        .collect();
    assert_eq!(
        granted,
        [
            ("plan", &"rom".into()),
            ("look", &"rom".into()),
            ("scan", &"rom".into())
        ]
    );
    assert_eq!(
        back.route_scheduler().status("plan"),
        Some(&Status::Completed)
    );
    assert_eq!(back.route_scheduler().state(), JourneyState::Interrupted);
    // Opening it again records nothing more: recovery is idempotent.
    let lines = trace(root.path(), id, back.attempt_id()).unwrap().len();
    drop(back);
    let mut back = Run::open(root.path(), id).unwrap();
    assert_eq!(
        trace(root.path(), id, back.attempt_id()).unwrap().len(),
        lines
    );

    go(&mut back, Input::Resume);
    assert!(started(&advance(&mut back)).is_empty());
    let s = back.route_scheduler();
    // The busfactory stop only asks for its approval again, as every attempt does.
    assert_eq!(s.pending("scan"), ["approval:repo_read"]);
    // The vendor's session is not restored: starting over in a new one waits for a person.
    assert!(s
        .pending("look")
        .contains(&"restart:vendor_session".to_owned()));
    assert!(reasons(&back, "look").contains(&"vendor_session_not_restored".to_owned()));
    assert!(reasons(&back, "scan").contains(&"resumed_busfactory_owned".to_owned()));
    approve(&mut back, "scan");
    assert_eq!(started(&advance(&mut back)), ["scan"]);
    assert_eq!(
        back.route_scheduler().status("look"),
        Some(&Status::WaitingApproval)
    );
    // Nothing anywhere claims the vendor's session came back.
    assert!(!back
        .route_scheduler()
        .events()
        .iter()
        .any(|e| e.reason_code.contains("vendor_resume")));
}

#[test]
fn a_crash_after_an_irreversible_action_requires_reconciliation() {
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan_of(DEPLOY)).unwrap();
    let id = journey.journey_id();
    accounts(&mut journey, &["deploy"]);
    advance(&mut journey);
    approve(&mut journey, "deploy");
    assert_eq!(started(&advance(&mut journey)), ["deploy"]);
    // It may have deployed before the process died; nobody knows.
    drop(journey);

    let mut back = Run::open(root.path(), id).unwrap();
    go(&mut back, Input::Resume);
    assert_eq!(
        back.route_scheduler().status("deploy"),
        Some(&Status::RequiresReconciliation)
    );
    assert_eq!(
        back.route_scheduler().state(),
        JourneyState::RequiresReconciliation
    );
    // It is not run again on its own, not by advancing and not by a retry.
    assert!(started(&advance(&mut back)).is_empty());
    go(&mut back, Input::Cancel { by: "rom".into() });
    assert_eq!(
        back.route_scheduler().status("deploy"),
        Some(&Status::RequiresReconciliation)
    );
    assert!(matches!(
        back.retry(),
        Err(DurableError::NeedsReconciliation(s)) if s == ["deploy"]
    ));
    // And the question survives another restart.
    drop(back);
    let mut back = Run::open(root.path(), id).unwrap();
    assert_eq!(
        back.route_scheduler().status("deploy"),
        Some(&Status::RequiresReconciliation)
    );
    // A person answers, by name.
    assert!(back
        .apply(Input::Reconcile {
            stop: "deploy".into(),
            applied: true,
            by: " ".into(),
        })
        .is_err());
    go(
        &mut back,
        Input::Reconcile {
            stop: "deploy".into(),
            applied: true,
            by: "rom".into(),
        },
    );
    assert_eq!(
        back.route_scheduler().status("deploy"),
        Some(&Status::Completed)
    );
    let answer = back
        .route_scheduler()
        .events()
        .iter()
        .find(|e| e.kind == EventKind::Reconciled)
        .unwrap();
    assert_eq!(answer.reason_code, "applied");
    assert_eq!(answer.detail["by"], "rom");
}

#[test]
fn a_not_applied_answer_runs_the_stop_again_only_after_its_approval() {
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan_of(DEPLOY)).unwrap();
    let id = journey.journey_id();
    accounts(&mut journey, &["deploy"]);
    advance(&mut journey);
    approve(&mut journey, "deploy");
    advance(&mut journey);
    drop(journey);
    let mut back = Run::open(root.path(), id).unwrap();
    go(&mut back, Input::Resume);
    go(
        &mut back,
        Input::Reconcile {
            stop: "deploy".into(),
            applied: false,
            by: "rom".into(),
        },
    );
    assert!(started(&advance(&mut back)).is_empty());
    assert_eq!(back.route_scheduler().pending("deploy"), ["approval:shell"]);
    approve(&mut back, "deploy");
    assert!(matches!(
        advance(&mut back).as_slice(),
        [Action::Start { stop, attempt: 2, .. }] if stop == "deploy"
    ));
}

#[test]
fn a_retry_is_a_new_stop_attempt_and_the_old_trace_stays_readable() {
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan_of(ONE_READ)).unwrap();
    let id = journey.journey_id();
    accounts(&mut journey, &["a"]);
    assert_eq!(started(&advance(&mut journey)), ["a"]);
    go(
        &mut journey,
        Input::Report {
            stop: "a".into(),
            outcome: Outcome::Failed {
                retryable: false,
                reason: "refused".into(),
            },
        },
    );
    assert_eq!(journey.route_scheduler().state(), JourneyState::Failed);
    let old = journey.attempt_id();
    let old_path = root
        .path()
        .join(id.to_string())
        .join(format!("{old}.jsonl"));
    let old_trace = trace(root.path(), id, old).unwrap();
    let old_bytes = std::fs::read(&old_path).unwrap();

    journey.retry().unwrap();
    let new = journey.attempt_id();
    assert_ne!(new, old);
    assert_eq!(attempts(root.path(), id).unwrap(), [old, new]);
    // The new attempt starts from the pinned plan and says which attempt it retries.
    assert_eq!(journey.route_scheduler().state(), JourneyState::Queued);
    assert!(matches!(
        &trace(root.path(), id, new).unwrap()[0].input,
        Input::Begin { previous: Some(p), attempt_id, .. } if *p == old && *attempt_id == new
    ));
    accounts(&mut journey, &["a"]);
    assert_eq!(started(&advance(&mut journey)), ["a"]);
    report_ok(&mut journey, "a");
    assert_eq!(journey.route_scheduler().state(), JourneyState::Completed);

    // The old attempt is exactly as it was, readable, and no longer writable.
    assert_eq!(trace(root.path(), id, old).unwrap(), old_trace);
    assert_eq!(std::fs::read(&old_path).unwrap(), old_bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&old_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o400);
    }
    // A restart opens the latest attempt.
    drop(journey);
    let back = Run::open(root.path(), id).unwrap();
    assert_eq!(back.attempt_id(), new);
    assert_eq!(back.route_scheduler().state(), JourneyState::Completed);
}

#[test]
fn every_record_has_an_id_a_time_and_the_next_sequence_number() {
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan_of(ONE_READ)).unwrap();
    accounts(&mut journey, &["a"]);
    advance(&mut journey);
    // Asking again changes nothing, so nothing is written.
    advance(&mut journey);
    assert!(journey
        .apply(Input::Approve {
            stop: "a".into(),
            by: "rom".into(),
        })
        .is_err());
    let recs = trace(root.path(), journey.journey_id(), journey.attempt_id()).unwrap();
    assert_eq!(recs.len(), 3, "{recs:#?}");
    for (i, r) in recs.iter().enumerate() {
        assert_eq!(r.seq, i as u64 + 1);
        assert_eq!(r.id.get_version_num(), 7);
        assert!(r.at_unix_ms > 0);
    }
    let ids: std::collections::BTreeSet<_> = recs.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), recs.len());
    assert!(matches!(
        journey.apply(Input::Begin {
            journey_id: journey.journey_id(),
            attempt_id: journey.attempt_id(),
            previous: None,
            plan_hash: String::new(),
            spent_driver_handoffs: Default::default(),
        }),
        Err(DurableError::Refused(_))
    ));
}

#[test]
fn a_spent_driver_handoff_stays_spent_across_a_restart_and_a_retry() {
    let party = |stop: &str, runtime, provider: &str, account: &str| Party {
        stop: stop.into(),
        runtime,
        provider: provider.into(),
        account: account.into(),
    };
    let t = DriverTransfer {
        context: Context {
            journey_id: "journey-1".into(),
            plan_hash: "sha256:plan-1".into(),
            from: party("draft", Runtime::CodexCli, "openai", "chatgpt-1"),
            to: party("review", Runtime::ClaudeCli, "anthropic", "claude-1"),
        },
        items: vec![item("prev.summary", "stop_output", b"a draft")],
    };
    let shown = preview_sha256(&preview(&t));
    let a = record(
        t.clone(),
        Decision::Granted { by: "rom" },
        &shown,
        "01937a3e-5b2c-7d4e-8f10-0123456789ab",
        1_700_000_000,
    )
    .unwrap();
    let contents = || vec![("prev.summary".to_owned(), b"a draft".to_vec())];

    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan_of(ONE_READ)).unwrap();
    let id = journey.journey_id();
    // A refusal does not use it up, and writes nothing.
    let bad = vec![("prev.summary".to_owned(), b"edited".to_vec())];
    assert!(journey.deliver(&a, &t.context, bad).is_err());
    assert_eq!(
        journey.deliver(&a, &t.context, contents()).unwrap(),
        contents()
    );
    drop(journey);

    let mut back = Run::open(root.path(), id).unwrap();
    assert!(matches!(
        back.deliver(&a, &t.context, contents()),
        Err(DurableError::DriverHandoff(DriverHandoffError::Spent))
    ));
    go(&mut back, Input::Cancel { by: "rom".into() });
    back.retry().unwrap();
    assert!(matches!(
        back.deliver(&a, &t.context, contents()),
        Err(DurableError::DriverHandoff(DriverHandoffError::Spent))
    ));
}

#[test]
fn a_live_journey_is_not_opened_twice() {
    let root = tempfile::tempdir().unwrap();
    let journey = Run::create(root.path(), &plan_of(ONE_READ)).unwrap();
    assert!(matches!(
        Run::open(root.path(), journey.journey_id()),
        Err(DurableError::Live(_))
    ));
}

#[test]
fn an_edited_journal_is_refused_and_a_torn_tail_is_dropped() {
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan_of(DEPLOY)).unwrap();
    let id = journey.journey_id();
    accounts(&mut journey, &["deploy"]);
    advance(&mut journey);
    approve(&mut journey, "deploy");
    let path = root
        .path()
        .join(id.to_string())
        .join(format!("{}.jsonl", journey.attempt_id()));
    drop(journey);
    let good = std::fs::read_to_string(&path).unwrap();

    // Half a record nobody was told about is cut off.
    std::fs::write(&path, format!("{good}{{\"id\":\"0193")).unwrap();
    let back = Run::open(root.path(), id).unwrap();
    assert_eq!(
        back.route_scheduler().status("deploy"),
        Some(&Status::Ready)
    );
    drop(back);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), good);

    // Who approved it is part of the decisions, so changing it does not replay.
    std::fs::write(&path, good.replace("\"by\":\"rom\"", "\"by\":\"eve\"")).unwrap();
    let err = Run::open(root.path(), id).err().unwrap().to_string();
    assert!(
        err.contains("does not give the decisions recorded"),
        "{err}"
    );
    // So is any field that decides nothing, like when a record was written.
    let at = good.find("\"at_unix_ms\":").unwrap() + "\"at_unix_ms\":".len();
    let end = at + good[at..].find(',').unwrap();
    let later = good[at..end].parse::<u64>().unwrap() + 1;
    std::fs::write(&path, format!("{}{later}{}", &good[..at], &good[end..])).unwrap();
    let err = Run::open(root.path(), id).err().unwrap().to_string();
    assert!(
        err.contains("does not give the decisions recorded"),
        "{err}"
    );

    // A journal others can write is not read at all.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&path, &good).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = Run::open(root.path(), id).err().unwrap().to_string();
        assert!(err.contains("owner-only"), "{err}");
    }
}
