//! #492 (security): a request a client left behind is only answered to the process that made it.
//! The first "pending" answer carries a claim, only its hash is kept, and a re-ask or a token
//! pickup after the client left has to show it. Another process that only reuses the name is
//! asked like a stranger, and an accepted grant nobody collects expires.

use std::time::{Duration, Instant};

use busfactory_core::attach::{Accepted, Attachments, Shown};
use serde_json::Value;

fn attach(
    a: &mut Attachments,
    pid: u32,
    claim: Option<&str>,
    now: Instant,
) -> Result<Value, String> {
    a.request_attach(
        "probe",
        None,
        &[],
        (Some(pid), Some("/work"), None, None),
        &[],
        claim,
        now,
    )
}

/// A client that asks and leaves: its claim, its code, and when it left.
fn asks_and_leaves(a: &mut Attachments, now: Instant) -> (String, String) {
    let out = attach(a, 4123, None, now).unwrap();
    let claim = out["claim"]
        .as_str()
        .expect("the first answer carries a claim")
        .to_owned();
    a.client_left("probe", now);
    (claim, out["code"].as_str().unwrap().to_owned())
}

#[test]
fn j492_the_first_answer_carries_a_claim_and_the_reask_carries_expires_in() {
    let mut a = Attachments::new(true, false);
    let t = Instant::now();
    let (claim, _) = asks_and_leaves(&mut a, t);
    assert!(claim.len() >= 32, "a claim nobody can guess: {claim}");
    let again = attach(&mut a, 4123, Some(&claim), t + Duration::from_secs(5)).unwrap();
    assert_eq!(again["status"], "pending", "{again}");
    assert_eq!(
        again["expires_in"], 60,
        "the re-ask says how long it waits: {again}"
    );
    assert!(
        again.get("claim").is_none(),
        "the claim is given once: {again}"
    );
}

#[test]
fn j492_a_second_process_under_the_same_name_does_not_inherit_the_left_request() {
    let t = Instant::now();
    for wrong in [None, Some("not-the-claim")] {
        let mut a = Attachments::new(true, false);
        let (claim, code) = asks_and_leaves(&mut a, t);
        let why = attach(&mut a, 999, wrong, t + Duration::from_secs(5)).unwrap_err();
        assert!(why.contains("busy"), "{wrong:?}: {why}");
        let w = a.waiting().expect("the request is still there");
        assert_eq!(w.code, code);
        assert!(
            w.left,
            "it is still marked as left: the stranger did not bring it back"
        );
        assert!(
            a.banner().unwrap().contains("pid 4123"),
            "the pop-up still shows who asked: {:?}",
            a.banner()
        );
        let back = attach(&mut a, 4123, Some(&claim), t + Duration::from_secs(6)).unwrap();
        assert_eq!(
            back["code"], code,
            "the real client gets its own request: {back}"
        );
        assert!(!a.waiting().unwrap().left);
    }
}

#[test]
fn j492_a_second_process_does_not_collect_a_token_accepted_while_the_client_was_away() {
    let t = Instant::now();
    let mut a = Attachments::new(true, false);
    let (claim, code) = asks_and_leaves(&mut a, t);
    assert!(matches!(a.accept(&code, t).unwrap(), Accepted::Left { .. }));
    let stranger = attach(&mut a, 999, None, t + Duration::from_secs(5)).unwrap();
    assert_eq!(
        stranger["status"], "pending",
        "it is asked, not attached: {stranger}"
    );
    assert!(stranger.get("client_token").is_none(), "{stranger}");
    assert!(a.attached().is_none());
    let mut a = Attachments::new(true, false);
    let (claim2, code) = asks_and_leaves(&mut a, t);
    assert_ne!(claim, claim2, "a claim is random per request");
    a.accept(&code, t).unwrap();
    let mine = attach(&mut a, 4123, Some(&claim2), t + Duration::from_secs(5)).unwrap();
    assert_eq!(mine["status"], "attached", "{mine}");
    assert!(mine["client_token"].is_string(), "{mine}");
}

#[test]
fn j492_a_panel_accepted_while_the_client_was_away_is_not_shown_to_a_second_process() {
    let t = Instant::now();
    let present = |a: &mut Attachments, claim: Option<&str>, at: Duration| {
        a.present("probe", "plan", "three steps", &[], &[], claim, t + at)
    };
    let mut a = Attachments::new(false, true);
    let Shown::Pending { code, .. } = present(&mut a, None, Duration::ZERO).unwrap() else {
        panic!("the first panel waits for the keyboard");
    };
    a.client_left("probe", t);
    assert!(present(&mut a, None, Duration::from_secs(2))
        .unwrap_err()
        .contains("busy"));
    a.accept(&code, t).unwrap();
    assert!(
        !a.presenting("probe"),
        "nobody is connected, so nobody is presenting yet"
    );
    assert!(
        matches!(
            present(&mut a, None, Duration::from_secs(5)).unwrap(),
            Shown::Pending { .. }
        ),
        "a process that only reuses the name is asked"
    );
    assert!(!a.presenting("probe"));
    assert!(a.take_token("probe").is_none(), "and gets no token");
}

#[test]
fn j492_the_claim_brings_the_panel_back_with_its_token() {
    let t = Instant::now();
    let mut a = Attachments::new(false, true);
    // asks and leaves: the claim is in the Pending answer of the panel.
    let Shown::Pending { code, claim } = a
        .present("probe", "plan", "three steps", &[], &[], None, t)
        .unwrap()
    else {
        panic!("the first panel waits for the keyboard");
    };
    a.client_left("probe", t);
    a.accept(&code, t).unwrap();
    let claim = claim.expect("the first answer carries a claim");
    let shown = a
        .present(
            "probe",
            "plan",
            "three steps",
            &[],
            &[],
            Some(&claim),
            t + Duration::from_secs(5),
        )
        .unwrap();
    assert!(matches!(shown, Shown::Now(_)));
    assert!(a.presenting("probe"));
    assert!(a.take_token("probe").is_some());
}

#[test]
fn j492_a_grant_nobody_collects_expires_after_the_grace_time() {
    let t = Instant::now();
    for (secs, collected) in [(119, true), (121, false)] {
        let mut a = Attachments::new(true, false);
        let (claim, code) = asks_and_leaves(&mut a, t);
        a.accept(&code, t).unwrap();
        a.expire(t + Duration::from_secs(secs));
        let out = attach(&mut a, 4123, Some(&claim), t + Duration::from_secs(secs)).unwrap();
        assert_eq!(
            out["status"] == "attached",
            collected,
            "{secs} s after the accept: {out}"
        );
        assert_eq!(
            out["client_token"].is_string(),
            collected,
            "{secs} s: {out}"
        );
    }
}

#[test]
fn j492_the_popup_names_the_process_that_came_back_with_the_claim() {
    let mut a = Attachments::new(true, false);
    let t = Instant::now();
    let (claim, _) = asks_and_leaves(&mut a, t);
    // The claim file is shared by every busfactory mcp under the name, so the re-ask can come from
    // another process. The keyboard has to see the one it would attach.
    let again = a
        .request_attach(
            "probe",
            None,
            &[],
            (Some(999), Some("/work/b"), None, None),
            &[],
            Some(&claim),
            t + Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(again["status"], "pending", "{again}");
    let banner = a.banner().unwrap();
    assert!(
        banner.contains("pid 999") && banner.contains("/work/b") && !banner.contains("pid 4123"),
        "the pop-up names the process that will be attached: {banner}"
    );
}

#[test]
fn j492_a_reask_without_leaving_says_how_long_the_request_still_waits() {
    let mut a = Attachments::new(true, false);
    let t = Instant::now();
    let first = attach(&mut a, 4123, None, t).unwrap();
    assert_eq!(first["expires_in"], 60, "{first}");
    let again = attach(&mut a, 4123, None, t + Duration::from_secs(20)).unwrap();
    assert_eq!(again["status"], "pending", "{again}");
    assert_eq!(
        again["expires_in"], 40,
        "20 s of the minute are gone: {again}"
    );
}
