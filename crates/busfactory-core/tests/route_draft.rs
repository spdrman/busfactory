//! G6: what the reducer keeps when the route author finishes. The last fenced `toml` block of
//! its result is the draft `/route save` writes, and only a draft that validates against the
//! drivers the session has replaces the one before it.

mod common;

use std::path::Path;
use std::time::Duration;

use busfactory_core::driver::discover::discover;
use busfactory_core::state::value::{as_str, get};
use busfactory_core::state::ROUTE_DRAFT;
use busfactory_core::*;
use busfactory_graph::Graph;
use common::*;

const GOOD: &str = "name = \"pr-review\"\n\n[[stop]]\ndriver = \"explore\"\nprompt = \"Find it: {{input}}\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"Review it: {{prev.summary}}\"\n";

fn finish(a: &mut A, n: u128, driver: &str, summary: &str) {
    let journey = rid(n);
    a.step(Msg::ShiftStarted {
        shift: journey,
        driver: driver.parse().unwrap(),
        role: Role::Driver,
        parent: None,
        model: ModelId("m".into()),
        account: AccountName("acct".into()),
    })
    .unwrap();
    a.step(Msg::ShiftFinished {
        shift: journey,
        result: ShiftResult {
            shift_id: journey,
            driver: driver.parse().unwrap(),
            status: ShiftStatus::Completed,
            turns: 1,
            usage: Usage::default(),
            summary: summary.into(),
            summary_file: None,
            duration: Duration::from_secs(1),
            error: None,
            worktree: None,
            verified: false,
        },
    })
    .unwrap();
}

fn draft(a: &A) -> Option<String> {
    let d = a.graph.read_key(ROUTE_DRAFT)?;
    get(d, "toml").and_then(as_str).map(str::to_owned)
}

#[test]
fn a_finished_author_sets_the_draft_only_when_it_validates() {
    let mut a = app();
    let found = discover(None, Path::new("/nonexistent"), None, &[], &[]).unwrap();
    a.step(Msg::DriversReloaded {
        defs: found.drivers.values().cloned().collect(),
        warnings: vec![],
    })
    .unwrap();
    assert_eq!(draft(&a), None);

    // Another driver's fenced block is not a draft.
    finish(&mut a, 2, "explore", &format!("```toml\n{GOOD}```"));
    assert_eq!(draft(&a), None);

    finish(
        &mut a,
        3,
        "route-author",
        &format!("Here.\n```toml\n{GOOD}```\nwhy: explore finds it."),
    );
    assert_eq!(draft(&a).as_deref(), Some(GOOD));
    let summary = get(a.graph.read_key(ROUTE_DRAFT).unwrap(), "summary")
        .and_then(as_str)
        .unwrap();
    assert!(summary.starts_with("valid, 2 stops"), "{summary}");

    // A later draft that names a driver nobody has leaves the good one where it was.
    let bad = GOOD.replace("driver = \"plan\"", "driver = \"ghost\"");
    finish(&mut a, 4, "route-author", &format!("```toml\n{bad}```"));
    assert_eq!(draft(&a).as_deref(), Some(GOOD));

    // The last block of a result wins, and a result with none changes nothing.
    let better = GOOD.replace("Find it", "Find out");
    finish(
        &mut a,
        5,
        "route-author",
        &format!("```toml\n{GOOD}```\nbetter:\n```toml\n{better}```"),
    );
    assert_eq!(draft(&a).as_deref(), Some(better.as_str()));
    finish(&mut a, 6, "route-author", "I could not.");
    assert_eq!(draft(&a).as_deref(), Some(better.as_str()));
}
