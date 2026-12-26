use std::time::Instant;

mod common;

use busfactory_core::attach::Attachments;
use busfactory_core::mcp_caps::ALL;
use busfactory_tui::{commands, remote, Theme};
use common::*;

fn rig() -> Rig {
    let mut r = Rig::new(session(), (120, 40), Theme::recording());
    r.ui.attach = Attachments::new(true, true);
    r
}

fn type_line(r: &mut Rig, line: &str) -> Result<String, String> {
    let out = remote::keyboard(
        line,
        &mut r.app,
        &mut r.ui,
        Instant::now(),
        &mut |app, m| app.step(m),
    )
    .expect("a /mcp line is the keyboard's");
    r.settle();
    out
}

#[test]
fn slash_mcp_allow_all_says_it_covers_what_a_later_version_adds() {
    let mut r = rig();
    let said = type_line(&mut r, "/mcp allow all").unwrap();
    assert!(said.contains("added later"), "{said}");
    let status = type_line(&mut r, "/mcp status").unwrap();
    assert!(status.contains("nothing is off"), "{status}");
    assert!(status.contains("all: on"), "{status}");
}

#[test]
fn slash_mcp_deny_all_turns_everything_off_and_status_lists_it() {
    let mut r = rig();
    type_line(&mut r, "/mcp allow all").unwrap();
    type_line(&mut r, "/mcp deny all").unwrap();
    let status = type_line(&mut r, "/mcp status").unwrap();
    assert!(
        status.contains(&format!("{0} of {0} capabilities are off", ALL.len())),
        "{status}"
    );
}

#[test]
fn slash_mcp_status_names_what_is_still_off() {
    let mut r = rig();
    type_line(&mut r, "/mcp allow write").unwrap();
    let status = type_line(&mut r, "/mcp status").unwrap();
    assert!(
        status.contains(&format!(
            "{} of {} capabilities are off",
            ALL.len() - 1,
            ALL.len()
        )),
        "{status}"
    );
}

#[test]
fn slash_mcp_allow_all_for_one_client_is_refused_and_changes_nothing() {
    let mut r = rig();
    let refused = type_line(&mut r, "/mcp allow all editor").unwrap_err();
    assert!(refused.contains("/mcp allow all"), "{refused}");
    let status = type_line(&mut r, "/mcp status").unwrap();
    assert!(
        status.contains(&format!("{0} of {0} capabilities are off", ALL.len())),
        "{status}"
    );
}

#[test]
fn the_usage_line_names_all() {
    let usage = commands::parse_mcp("bogus").unwrap_err();
    assert!(usage.contains("Capabilities: all, write"), "{usage}");
}

#[test]
fn slash_mcp_save_after_allow_all_writes_all_and_nothing_else() {
    let mut r = rig();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    r.ui.config_file = Some(file.clone());
    type_line(&mut r, "/mcp allow all").unwrap();
    let said = type_line(&mut r, "/mcp save").unwrap();
    assert!(said.contains("mcp_allow = [all]"), "{said}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("mcp_allow = [\"all\"]"), "{text}");
}

#[test]
fn slash_mcp_save_after_denying_one_writes_the_names_not_all() {
    let mut r = rig();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    r.ui.config_file = Some(file.clone());
    type_line(&mut r, "/mcp allow all").unwrap();
    type_line(&mut r, "/mcp deny tools").unwrap();
    type_line(&mut r, "/mcp save").unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("\"all\""), "{text}");
    assert!(!text.contains("\"tools\""), "{text}");
    assert!(text.contains("\"write\""), "{text}");
}
