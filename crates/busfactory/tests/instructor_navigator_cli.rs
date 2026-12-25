//! B2.3 headless: `busfactory run --json` shows the instructor and the navigator at work (the M4 exit,
//! headless half). The built-in fake serves the lead, the instructor and the navigator from one script,
//! in the order they ask.

mod common;

use std::fs;

use busfactory_testkit::{xdg_temp, Xdg};
use common::schema::assert_valid;
use common::{command, ndjson, stderr};

const SCRIPT: &str = r##"[
    // the lead: a plan that ends on an intention
    Text("# Plan\n1. Now I'll list the files."), Stop(EndTurn),
    // the instructor, at before_plan
    Text("plan skips auth"), Stop(EndTurn),
    // the navigator, at which_tool
    NavigatorAnswer(choice: "ls", p: 0.95), Stop(EndTurn),
    // the lead again, with the advice and the tool hint in front of it
    ToolCall(name: "ls", input: {"path": "."}), Stop(ToolUse),
    Text("done"),
]"##;

fn run(home: &Xdg, extra: &[&str]) -> std::process::Output {
    let script = home.path().join("script.ron");
    fs::write(&script, SCRIPT).unwrap();
    command(home.path())
        .args(["run", "--json", "--script"])
        .arg(&script)
        .args(extra)
        .arg("plan the work")
        .output()
        .unwrap()
}

#[test]
fn both_events_show_up_in_the_json_output() {
    let home = xdg_temp();
    let out = run(
        &home,
        &["--instructor", "fake-large", "--navigator", "fake-small"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let lines = ndjson(&out);
    for l in &lines {
        assert_valid("run-event", l);
    }
    let spoke = lines
        .iter()
        .find(|l| l["type"] == "InstructorSpoke")
        .expect("InstructorSpoke");
    assert_eq!(spoke["checkpoint"], "before_plan");
    assert_eq!(spoke["advice"], "plan skips auth");
    assert!(spoke["tokens_read"].as_u64().unwrap() > 0);
    let routed = lines
        .iter()
        .find(|l| l["type"] == "NavigatorAnswered")
        .expect("NavigatorAnswered");
    assert_eq!(routed["kind"], "which_tool");
    assert_eq!(routed["choice"], "ls");
    assert_eq!(routed["verdict"], "sharp");
    assert_eq!(routed["junction"], 1);
}

#[test]
fn off_flags_leave_them_out_with_a_note() {
    let home = xdg_temp();
    // With both off the script's instructor and navigator stops go to the lead instead, so the run
    // may end differently; what matters is that neither event appears and the notes are said.
    let out = run(&home, &["--instructor", "off", "--navigator", "off"]);
    let lines = ndjson(&out);
    assert!(lines
        .iter()
        .all(|l| l["type"] != "InstructorSpoke" && l["type"] != "NavigatorAnswered"));
    let err = stderr(&out);
    assert!(err.contains("the instructor is off"), "{err}");
    assert!(err.contains("the navigator is off"), "{err}");
}
