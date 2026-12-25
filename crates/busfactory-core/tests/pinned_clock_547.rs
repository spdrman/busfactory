use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::durable::{peek, pin_clock, Input, Run};
use busfactory_core::route::Route;
use busfactory_core::Redactor;

const ONE: &str = r#"name = "one"
description = "one stop"

[[stop]]
id = "a"
driver = "explore"
prompt = "Look: {{input}}"
"#;

#[test]
fn a_pinned_clock_gives_every_journal_record_the_same_time() {
    pin_clock(1_000_000);
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("one", ONE).unwrap();
    let plan = compile(&wf, ONE, &drivers, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut journey = Run::create(root.path(), &plan).unwrap();
    journey
        .apply(Input::SetAccount {
            stop: "a".into(),
            provider: "anthropic".into(),
            account: "main".into(),
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    journey.apply(Input::Advance).unwrap();
    let seen = peek(root.path(), journey.journey_id()).unwrap();
    assert!(seen.records.len() >= 2);
    assert!(seen.records.iter().all(|r| r.at_unix_ms == 1_000_000));
}
