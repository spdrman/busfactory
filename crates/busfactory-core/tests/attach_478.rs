//! #478 (J9): an attached stop is bounded. The session declares what it needs (`requires`), the
//! person sees that when the session is accepted, and the stop then reaches the session.

use std::time::{Duration, Instant};

use busfactory_core::attach::{Accepted, Attachments};

fn needs() -> Vec<String> {
    vec!["Read".to_owned(), "Bash(git diff:*)".to_owned()]
}

#[test]
fn j478_the_accept_prompt_shows_what_the_session_requires() {
    let now = Instant::now();
    let mut a = Attachments::new(true, false);
    a.request_attach(
        "claude-code",
        None,
        &[],
        (None, None, None, None),
        &needs(),
        None,
        now,
    )
    .unwrap();
    let banner = a.banner().unwrap();
    assert!(banner.contains("needs Read, Bash(git diff:*)"), "{banner}");
}

#[test]
fn j478_requires_is_cleaned_and_bounded() {
    let now = Instant::now();
    let mut a = Attachments::new(true, false);
    let many: Vec<String> = (0..50).map(|i| format!("Tool{i}\u{1b}[31m")).collect();
    a.request_attach(
        "claude-code",
        None,
        &[],
        (None, None, None, None),
        &many,
        None,
        now,
    )
    .unwrap();
    let banner = a.banner().unwrap();
    assert!(!banner.contains('\u{1b}'), "{banner}");
    assert!(
        !banner.contains("Tool49"),
        "only the first ten are shown: {banner}"
    );
}

#[test]
fn j478_an_accepted_open_session_gets_a_stop_and_status_keeps_requires() {
    let now = Instant::now();
    let mut a = Attachments::new(true, false);
    let r = a
        .request_attach(
            "claude-code",
            None,
            &[],
            (Some(4242), Some("/work"), None, None),
            &needs(),
            None,
            now,
        )
        .unwrap();
    let code = r["code"].as_str().unwrap().to_owned();
    assert!(matches!(
        a.accept(&code, now).unwrap(),
        Accepted::Attached { .. }
    ));
    assert_eq!(
        a.status()["requires"],
        serde_json::json!(["Read", "Bash(git diff:*)"])
    );
    let token = a
        .dispatch(
            None,
            "review",
            "review the diff",
            Duration::from_secs(60),
            now,
        )
        .unwrap();
    let pulled = a.next_stop("claude-code", now).unwrap();
    assert_eq!(pulled["stop"]["token"], token.as_str(), "{pulled}");
}

#[test]
fn j478_without_requires_the_banner_says_nothing_about_needs() {
    let now = Instant::now();
    let mut a = Attachments::new(true, false);
    a.request_attach(
        "claude-code",
        None,
        &[],
        (None, None, None, None),
        &[],
        None,
        now,
    )
    .unwrap();
    assert!(!a.banner().unwrap().contains("needs"));
}
