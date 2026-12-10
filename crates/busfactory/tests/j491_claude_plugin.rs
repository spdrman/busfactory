//! #491: the Claude Code plugin docs say which calls take the controller slot, and the release check for the
//! plugin cannot pass by skipping its capability cross-check in CI.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn line_with<'a>(text: &'a str, needle: &str) -> &'a str {
    text.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("no line contains {needle:?}"))
}

#[test]
fn j491_mcp_md_names_the_transcript_and_panels_as_slot_takers() {
    let text = read("docs/MCP.md");
    let line = line_with(&text, "One controller at a time");
    let takes = line.split("never do").next().unwrap_or(line);
    for name in ["session_transcript", "panel"] {
        assert!(takes.contains(name), "the slot sentence in docs/MCP.md does not name {name}: {line}");
    }
}

#[test]
fn j491_the_skill_does_not_call_the_transcript_free_and_names_it_as_a_slot_taker() {
    let text = read("integrations/claude-code/busfactory/skills/busfactory-mcp/SKILL.md");
    let free = line_with(&text, "Reading is free");
    assert!(!free.contains("session_transcript"), "the skill lists session_transcript as a free read: {free}");
    let slot = line_with(&text, "Only one client controls");
    for name in ["session_transcript", "panel"] {
        assert!(slot.contains(name), "the slot sentence in the skill does not name {name}: {slot}");
    }
}

#[test]
fn j491_the_wrapper_turns_globbing_off_before_it_splits_the_caps() {
    let text = read("integrations/claude-code/busfactory/bin/bf-mcp.sh");
    let set_f = text.lines().position(|l| l.trim() == "set -f").expect("bf-mcp.sh has no set -f");
    let split = text.lines().position(|l| l.starts_with("for c in")).expect("no cap loop");
    assert!(set_f < split, "set -f must come before the loop that splits BUSFACTORY_MCP_CAPS");
}

#[test]
fn j491_release_verify_runs_the_plugin_check_after_the_build_with_the_binary() {
    let text = read(".github/workflows/release-verify.yml");
    let build = text.find("cargo build --workspace").expect("no cargo build step");
    let check = text.find("check-claude-plugin.sh").expect("no plugin check step");
    assert!(check > build, "the plugin check runs before the build, so it has no binary to cross-check");
    let line = line_with(&text, "check-claude-plugin.sh");
    assert!(line.contains("BUSFACTORY_BIN=target/debug/busfactory"), "the check does not get the built binary: {line}");
}

#[test]
fn j491_the_check_fails_instead_of_skipping_when_ci_is_set_and_there_is_no_binary() {
    let script = root().join("tools/release-gate/check-claude-plugin.sh");
    let run = |ci: bool| {
        let mut cmd = Command::new("sh");
        cmd.arg(&script).env("BUSFACTORY_BIN", "/nonexistent/busfactory").env_remove("CI");
        if ci {
            cmd.env("CI", "1");
        }
        cmd.output().expect("run the check")
    };
    let local = run(false);
    let out = String::from_utf8_lossy(&local.stdout);
    assert!(local.status.success() && out.contains("SKIP"), "without CI the check still skips: {out}");
    let ci = run(true);
    let out = String::from_utf8_lossy(&ci.stdout);
    assert_eq!(ci.status.code(), Some(1), "with CI set a skipped cross-check must fail: {out}");
    assert!(out.contains("FAIL"), "the failure says why: {out}");
}
