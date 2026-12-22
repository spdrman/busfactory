//! #532: an attached session says how many steps it can hold at once (`capacity`), so one agent
//! session that can launch sub-agents takes a workflow's parallel lanes in one go. The accept prompt
//! shows it, the config caps it, `dispatch` allows that many open steps for the client and
//! `next_step` hands them out one call at a time.

use std::time::{Duration, Instant};

use busfactory_core::attach::{Accepted, Attachments};

const WITHIN: Duration = Duration::from_secs(60);

/// A registry with one accepted session that declared `capacity`.
fn attached(capacity: Option<usize>, cap: Option<usize>, now: Instant) -> Attachments {
    let mut a = Attachments::new(true, false);
    if let Some(cap) = cap {
        a.set_capacity_max(cap);
    }
    let r = a
        .request_attach(
            "claude-code",
            None,
            &[],
            (Some(4242), Some("/work"), None, capacity),
            &[],
            None,
            now,
        )
        .unwrap();
    let code = r["code"].as_str().unwrap().to_owned();
    assert!(matches!(
        a.accept(&code, now).unwrap(),
        Accepted::Attached { .. }
    ));
    a
}

fn pool_capacity(a: &Attachments) -> u64 {
    a.status()["pool"][0]["capacity"].as_u64().unwrap()
}

#[test]
fn j532_a_declared_capacity_is_what_the_pool_holds() {
    let now = Instant::now();
    assert_eq!(pool_capacity(&attached(Some(3), None, now)), 3);
    assert_eq!(
        pool_capacity(&attached(None, None, now)),
        1,
        "no capacity said, one step at a time as before"
    );
}

#[test]
fn j532_the_accept_prompt_shows_the_capacity() {
    let now = Instant::now();
    let mut a = Attachments::new(true, false);
    a.request_attach(
        "claude-code",
        None,
        &[],
        (None, None, None, Some(5)),
        &[],
        None,
        now,
    )
    .unwrap();
    let banner = a.banner().unwrap();
    assert!(banner.contains("capacity 5"), "{banner}");
}

#[test]
fn j532_capacity_zero_is_refused() {
    let mut a = Attachments::new(true, false);
    let err = a
        .request_attach(
            "claude-code",
            None,
            &[],
            (None, None, None, Some(0)),
            &[],
            None,
            Instant::now(),
        )
        .unwrap_err();
    assert!(err.contains("capacity"), "{err}");
}

#[test]
fn j532_the_config_caps_what_a_client_asks_for_and_the_prompt_says_so() {
    let now = Instant::now();
    let mut a = Attachments::new(true, false);
    a.set_capacity_max(2);
    a.request_attach(
        "claude-code",
        None,
        &[],
        (None, None, None, Some(5)),
        &[],
        None,
        now,
    )
    .unwrap();
    let banner = a.banner().unwrap();
    assert!(banner.contains("capacity 2"), "{banner}");
    assert!(banner.contains("asked for 5"), "{banner}");
    let code = banner.split(", code ").nth(1).unwrap()[..4].to_owned();
    a.accept(&code, now).unwrap();
    assert_eq!(pool_capacity(&a), 2);
}

#[test]
fn j532_dispatch_fills_the_capacity_and_then_says_busy() {
    let now = Instant::now();
    let mut a = attached(Some(3), None, now);
    let tokens: Vec<String> = (0..3)
        .map(|i| {
            a.dispatch(None, &format!("lane-{i}"), "go", WITHIN, now)
                .unwrap()
        })
        .collect();
    assert_eq!(tokens.len(), 3);
    let err = a.dispatch(None, "lane-3", "go", WITHIN, now).unwrap_err();
    assert!(err.contains("busy"), "{err}");
}

#[test]
fn j532_a_session_of_capacity_one_still_takes_one_step() {
    let now = Instant::now();
    let mut a = attached(None, None, now);
    a.dispatch(None, "one", "go", WITHIN, now).unwrap();
    assert!(a
        .dispatch(None, "two", "go", WITHIN, now)
        .unwrap_err()
        .contains("busy"));
}

#[test]
fn j532_next_step_hands_out_one_step_per_call_up_to_the_capacity() {
    let now = Instant::now();
    let mut a = attached(Some(3), None, now);
    let queued: Vec<String> = (0..3)
        .map(|i| {
            a.dispatch(None, &format!("lane-{i}"), "go", WITHIN, now)
                .unwrap()
        })
        .collect();
    let mut pulled: Vec<String> = (0..3)
        .map(|_| {
            a.next_step("claude-code", now).unwrap()["step"]["token"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    pulled.sort();
    let mut want = queued;
    want.sort();
    assert_eq!(pulled, want, "three calls, three different steps");
    assert!(a.next_step("claude-code", now).unwrap()["step"].is_null());
}

#[test]
fn j532_an_answered_step_frees_one_slot() {
    let now = Instant::now();
    let mut a = attached(Some(2), None, now);
    a.dispatch(None, "a", "go", WITHIN, now).unwrap();
    a.dispatch(None, "b", "go", WITHIN, now).unwrap();
    let token = a.next_step("claude-code", now).unwrap()["step"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        a.dispatch(None, "c", "go", WITHIN, now).is_err(),
        "both slots are taken"
    );
    a.step_result("claude-code", &token, "done", "ok", now)
        .unwrap();
    a.dispatch(None, "c", "go", WITHIN, now)
        .expect("the answered step freed a slot");
    assert!(a.dispatch(None, "d", "go", WITHIN, now).is_err());
}

#[test]
fn j532_a_step_by_session_name_obeys_the_same_capacity() {
    let now = Instant::now();
    let mut a = attached(Some(2), None, now);
    a.dispatch(Some("claude-code"), "a", "go", WITHIN, now)
        .unwrap();
    a.dispatch(Some("claude-code"), "b", "go", WITHIN, now)
        .unwrap();
    assert!(a
        .dispatch(Some("claude-code"), "c", "go", WITHIN, now)
        .is_err());
}

#[test]
fn j532_the_workflow_check_is_free_while_a_slot_is_left() {
    use busfactory_core::attach::Dispatch;
    let now = Instant::now();
    let mut a = attached(Some(2), None, now);
    a.dispatch(None, "a", "go", WITHIN, now).unwrap();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    a.handle(Dispatch::Check(tx), now);
    assert!(
        rx.try_recv().unwrap().is_ok(),
        "one slot of two is still free"
    );
    a.dispatch(None, "b", "go", WITHIN, now).unwrap();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    a.handle(Dispatch::Check(tx), now);
    assert!(rx.try_recv().unwrap().is_err(), "both slots are taken");
}

#[test]
fn j532_a_resumed_session_keeps_its_capacity() {
    let now = Instant::now();
    let mut a = attached(Some(4), None, now);
    let token = a
        .take_token("claude-code")
        .expect("the accept left a token");
    a.detach("claude-code");
    a.resume("claude-code", &token, now).unwrap();
    assert_eq!(pool_capacity(&a), 4);
}
