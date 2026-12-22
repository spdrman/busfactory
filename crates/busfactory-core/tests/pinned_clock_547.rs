use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::durable::{peek, pin_clock, Input, Run};
use busfactory_core::workflow::Workflow;
use busfactory_core::Redactor;

const ONE: &str = r#"name = "one"
description = "one step"

[[step]]
id = "a"
agent = "explore"
prompt = "Look: {{input}}"
"#;

#[test]
fn a_pinned_clock_gives_every_journal_record_the_same_time() {
    pin_clock(1_000_000);
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("one", ONE).unwrap();
    let plan = compile(&wf, ONE, &agents, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    run.apply(Input::SetAccount {
        step: "a".into(),
        provider: "anthropic".into(),
        account: "main".into(),
    })
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    run.apply(Input::Advance).unwrap();
    let seen = peek(root.path(), run.run_id()).unwrap();
    assert!(seen.records.len() >= 2);
    assert!(seen.records.iter().all(|r| r.at_unix_ms == 1_000_000));
}
