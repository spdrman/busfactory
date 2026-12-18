//! #479 (J8): a pool of attached sessions. Sessions register with a name, a directory, a model and a
//! capacity; the scheduler hands each attached step to a free session that matches; extra steps wait
//! in a queue; a dropped session's step is retried on another session exactly once; the run cap
//! still applies; `attach_to` narrows which sessions a step may use; the plan says how many
//! sessions it needs at its widest point.

use busfactory_core::attach_pool::{Pool, State};
use busfactory_core::workflow::Workflow;

fn pool_of_two() -> Pool {
    let mut p = Pool::new(8);
    p.register("workspace-a", "/w/a", "opus", None).unwrap();
    p.register("other-b", "/w/b", "sonnet", None).unwrap();
    p
}

fn running(p: &Pool) -> Vec<(String, String)> {
    p.rows()
        .into_iter()
        .filter(|r| r.state == State::Running)
        .map(|r| (r.step, r.session.unwrap()))
        .collect()
}

#[test]
fn j479_four_parallel_steps_on_two_sessions_run_in_turn_and_all_finish() {
    let mut p = pool_of_two();
    let tickets: Vec<u64> = (1..=4)
        .map(|i| p.submit(&format!("lane-{i}"), None).unwrap())
        .collect();
    let first = p.assign();
    assert_eq!(
        first.len(),
        2,
        "only two sessions, capacity 1 each: {first:?}"
    );
    let q = p.rows().iter().filter(|r| r.state == State::Queued).count();
    assert_eq!(q, 2, "the other two wait in the queue, they do not fail");
    assert!(p.rows().iter().all(|r| r.state != State::Failed));
    // The two running steps are on two different sessions.
    let mut on: Vec<String> = running(&p).into_iter().map(|(_, s)| s).collect();
    on.sort();
    on.dedup();
    assert_eq!(on.len(), 2);
    // Nothing more is handed out until a session frees up.
    assert!(p.assign().is_empty());
    for (t, _) in first {
        p.finish(t, true);
        let next = p.assign();
        assert_eq!(
            next.len(),
            1,
            "the freed session takes the next queued step"
        );
    }
    for t in &tickets {
        // finish whatever is still running, in turn
        if p.rows()
            .iter()
            .any(|r| r.ticket == *t && r.state == State::Running)
        {
            p.finish(*t, true);
        }
    }
    assert!(
        p.rows().iter().all(|r| r.state == State::Done),
        "{:?}",
        p.rows()
    );
}

#[test]
fn j479_capacity_two_takes_two_steps_and_zero_is_refused() {
    let mut p = Pool::new(8);
    p.register("big", "/w", "opus", Some(2)).unwrap();
    assert!(p.register("zero", "/w", "opus", Some(0)).is_err());
    assert!(
        p.register("big", "/w", "opus", None).is_err(),
        "a name is registered once"
    );
    for i in 0..3 {
        p.submit(&format!("s{i}"), None).unwrap();
    }
    assert_eq!(p.assign().len(), 2);
}

#[test]
fn j479_attach_to_picks_by_name_pattern_or_by_model_and_waits_when_nothing_matches() {
    let mut p = pool_of_two();
    p.submit("by-name", Some("workspace-*")).unwrap();
    p.submit("by-model", Some("model:sonnet")).unwrap();
    let placed = p.assign();
    let on = |step: &str| {
        p.rows()
            .into_iter()
            .find(|r| r.step == step)
            .unwrap()
            .session
            .unwrap()
    };
    assert_eq!(placed.len(), 2);
    assert_eq!(on("by-name"), "workspace-a");
    assert_eq!(on("by-model"), "other-b");
    let mut p = pool_of_two();
    p.submit("nobody", Some("zzz-*")).unwrap();
    assert!(p.assign().is_empty());
    assert_eq!(
        p.rows()[0].state,
        State::Queued,
        "it waits, it does not fail"
    );
    p.register("zzz-1", "/w", "opus", None).unwrap();
    assert_eq!(
        p.assign().len(),
        1,
        "a session that matches arrives later and takes it"
    );
    assert!(
        Pool::new(1).submit("bad", Some("[")).is_err(),
        "a pattern that is not a pattern is refused"
    );
}

#[test]
fn j479_a_dropped_session_hands_its_step_to_another_once_and_never_to_two() {
    let mut p = pool_of_two();
    let t = p.submit("only", None).unwrap();
    let first = p.assign();
    assert_eq!(first, vec![(t, "workspace-a".to_owned())]);
    let notes = p.drop_session("workspace-a");
    assert!(notes.iter().any(|n| n.contains("interrupted")), "{notes:?}");
    // Back in the queue, then given to the other session: one holder at a time.
    let again = p.assign();
    assert_eq!(again, vec![(t, "other-b".to_owned())]);
    assert_eq!(running(&p).len(), 1);
    let row = &p.rows()[0];
    assert_eq!(row.attempts, 2);
    // A late answer from the session that dropped is refused.
    assert!(!p.finish_by("workspace-a", t, true));
    // The second drop does not retry again: the step fails.
    p.drop_session("other-b");
    assert_eq!(p.rows()[0].state, State::Failed);
    p.register("third", "/w", "opus", None).unwrap();
    assert!(p.assign().is_empty(), "retried exactly once");
}

#[test]
fn j479_the_run_cap_applies_to_attached_steps() {
    let mut p = Pool::new(1);
    p.register("a", "/w", "opus", None).unwrap();
    p.register("b", "/w", "opus", None).unwrap();
    p.submit("one", None).unwrap();
    p.submit("two", None).unwrap();
    assert_eq!(
        p.assign().len(),
        1,
        "max concurrent 1 beats two free sessions"
    );
}

#[test]
fn j479_rows_show_which_session_each_step_is_on() {
    let mut p = pool_of_two();
    p.submit("x", None).unwrap();
    p.submit("y", None).unwrap();
    p.submit("z", None).unwrap();
    p.assign();
    let rows = p.rows();
    assert_eq!(rows.iter().filter(|r| r.session.is_some()).count(), 2);
    assert!(rows
        .iter()
        .find(|r| r.step == "z")
        .unwrap()
        .session
        .is_none());
}

#[test]
fn j479_attach_to_is_a_step_field_only_for_attached_steps() {
    let ok = "name = \"w\"\n[[step]]\nagent = \"explore\"\nruntime = \"attached\"\nattach_to = \"workspace-*\"\nprompt = \"p\"\n";
    let wf = Workflow::parse("w", ok).unwrap();
    assert_eq!(wf.steps[0].attach_to.as_deref(), Some("workspace-*"));
    let wrong = ok.replace("runtime = \"attached\"\n", "");
    assert!(
        Workflow::parse("w", &wrong).is_err(),
        "attach_to means nothing on another runtime"
    );
    let bad = ok.replace("workspace-*", "[");
    assert!(Workflow::parse("w", &bad).is_err());
}

#[test]
fn j479_the_widest_point_of_a_plan_counts_parallel_attached_steps() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/workflows/attached/pool-fanout.toml"
    ))
    .unwrap();
    let wf = Workflow::parse("pool-fanout", &text).unwrap();
    assert_eq!(busfactory_core::attach_pool::widest(&wf), 4);
    let seq = "name = \"s\"\n[[step]]\nagent = \"explore\"\nruntime = \"attached\"\nprompt = \"a\"\n[[step]]\nagent = \"plan\"\nruntime = \"attached\"\nprompt = \"{{prev.summary}}\"\n";
    assert_eq!(
        busfactory_core::attach_pool::widest(&Workflow::parse("s", seq).unwrap()),
        1
    );
}

#[test]
fn j479_the_docs_describe_the_pool_and_attach_to() {
    let doc =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/MCP.md")).unwrap();
    assert!(doc.contains("attach_to"));
    assert!(doc.contains("pool of attached sessions"));
}

#[test]
fn j479_a_draft_step_carries_attach_to_both_ways() {
    use busfactory_core::workflow::edit::{apply, open, DraftStep};
    use busfactory_core::workflow::Runtime;
    let file = "name = \"w\"\ndescription = \"d\"\n\n[[step]]\nagent = \"explore\"\nruntime = \"attached\"\nattach_to = \"workspace-*\"\nprompt = \"p\"\n";
    let mut draft = open(file).unwrap();
    assert_eq!(
        draft.steps[0].attach_to.as_deref(),
        Some("workspace-*"),
        "the draft dropped attach_to"
    );
    assert_eq!(
        apply(file, "w", &draft).unwrap(),
        file,
        "opening and saving changes nothing"
    );
    draft.steps[0].attach_to = Some("model:opus".into());
    draft.steps.push(DraftStep {
        agent: "explore".into(),
        prompt: "q".into(),
        runtime: Runtime::Attached,
        attach_to: Some("lane-*".into()),
        ..Default::default()
    });
    let text = apply(file, "w", &draft).unwrap();
    let wf = Workflow::parse("w", &text).unwrap();
    assert_eq!(
        wf.steps[0].attach_to.as_deref(),
        Some("model:opus"),
        "{text}"
    );
    assert_eq!(wf.steps[1].attach_to.as_deref(), Some("lane-*"), "{text}");
    draft.steps[1].attach_to = None;
    let text = apply(&text, "w", &draft).unwrap();
    assert_eq!(
        Workflow::parse("w", &text).unwrap().steps[1].attach_to,
        None,
        "{text}"
    );
}

#[test]
fn j479_tickets_stay_unique_after_a_prune_while_a_step_still_runs() {
    let mut p = pool_of_two();
    let t1 = p.submit("one", None).unwrap();
    let t2 = p.submit("two", None).unwrap();
    p.assign();
    p.finish(t1, true);
    // A second workflow starts while "two" still runs: it prunes, then submits.
    p.prune();
    let t3 = p.submit("three", None).unwrap();
    assert_ne!(
        t3,
        t2,
        "a new step got the ticket of a step that is still running: {:?}",
        p.rows()
    );
    let tickets: Vec<u64> = p.rows().iter().map(|r| r.ticket).collect();
    assert_eq!(
        tickets
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        tickets.len(),
        "{tickets:?}"
    );
}

#[test]
fn j479_a_session_that_answers_then_leaves_does_not_have_its_finished_step_requeued() {
    use busfactory_core::attach::{Attachments, Dispatch, StepState, STEP_WITHIN};
    use std::sync::Arc;
    use std::time::Instant;
    let now = Instant::now();
    let pool = Arc::new(busfactory_core::attach_pool::Shared::new(8));
    let mut att = Attachments::new(true, false);
    att.set_pool(pool.clone());
    for c in ["a", "b"] {
        let asked = att
            .request_attach(c, None, &[], (None, Some("/w"), None, None), &[], None, now)
            .unwrap();
        att.accept(asked["code"].as_str().unwrap(), now).unwrap();
    }
    // What the workflow does: submit, get placed, hand the step to that session.
    let ticket = pool.with(|p| p.submit("lane", None)).unwrap();
    let placed = pool.with(|p| p.assign());
    assert_eq!(placed, vec![(ticket, "a".to_owned())]);
    let (reply, mut ended) = tokio::sync::oneshot::channel();
    att.handle(
        Dispatch::Step {
            name: "lane".into(),
            prompt: "p".into(),
            within: STEP_WITHIN,
            session: Some("a".into()),
            about: None,
            reply,
        },
        now,
    );
    let pulled = att.next_step("a", now).unwrap();
    let token = pulled["step"]["token"].as_str().unwrap().to_owned();
    att.step_result("a", &token, "done", "all good", now)
        .unwrap();
    att.settle(now);
    // The session answered and its process exits before the workflow's task wakes up.
    att.detach("a");
    let end = ended.try_recv().unwrap().unwrap();
    assert_eq!(end.state, StepState::Done);
    // Whatever state the row is in by now, a step that ended Done is closed by its ticket.
    pool.with(|p| p.finish(ticket, end.state == StepState::Done));
    let rows = pool.with(|p| p.rows());
    assert_eq!(
        rows[0].state,
        State::Done,
        "a step that finished Done went back to the queue: {rows:?}"
    );
}
