#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::path::Path;

use busfactory_rigyard_wf::switch;
use common::*;

const KEY: &str = "WAVE_FACTORY_ADMIT";
const PROTECTED: &str =
    "{\n  \"env\": {\n    \"CLAUDE_CODE_SHELL_PREFIX\": \"/state/claude-shell\"\n  }\n}\n";

fn settings(root: &Path) -> std::path::PathBuf {
    root.join(".claude/settings.local.json")
}

fn put(root: &Path, text: &str) {
    fs::create_dir_all(root.join(".claude")).unwrap();
    fs::write(settings(root), text).unwrap();
}

fn read(root: &Path) -> String {
    fs::read_to_string(settings(root)).unwrap()
}

fn env_of(text: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(text).unwrap()["env"].clone()
}

fn setup() -> (Rig, std::path::PathBuf) {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 2", &[&alpha]);
    (rig, alpha)
}

fn enable(rig: &Rig, root: &Path) -> Result<switch::Enabled, String> {
    switch::enable(&rig.state(), &rig.machine_toml(), root, Path::new(ADMIT))
}

fn disable(rig: &Rig, root: &Path) -> Result<Vec<String>, String> {
    switch::disable(&rig.state(), &rig.machine_toml(), root)
}

#[test]
fn a_protected_file_gains_exactly_one_line_and_gets_its_bytes_back_859() {
    let (rig, alpha) = setup();
    put(&alpha, PROTECTED);
    let machine_before = fs::read(rig.machine_toml()).unwrap();
    enable(&rig, &alpha).unwrap();
    let after = read(&alpha);
    let added: Vec<_> = after
        .lines()
        .filter(|l| !PROTECTED.lines().any(|p| p == *l))
        .collect();
    assert_eq!(added.len(), 1, "{after}");
    assert!(
        added[0].contains(KEY) && added[0].contains(ADMIT),
        "{after}"
    );
    assert_eq!(after.lines().count(), PROTECTED.lines().count() + 1);
    let env = env_of(&after);
    assert_eq!(env[KEY], ADMIT);
    assert_eq!(env["CLAUDE_CODE_SHELL_PREFIX"], "/state/claude-shell");
    assert!(switch::is_on(&rig.state(), &alpha.display().to_string()));
    disable(&rig, &alpha).unwrap();
    assert_eq!(read(&alpha), PROTECTED);
    assert_eq!(fs::read(rig.machine_toml()).unwrap(), machine_before);
    assert!(!switch::is_on(&rig.state(), &alpha.display().to_string()));
}

#[test]
fn a_missing_file_is_made_and_taken_away_again_with_its_folder_859() {
    let (rig, alpha) = setup();
    assert!(!alpha.join(".claude").exists());
    enable(&rig, &alpha).unwrap();
    assert_eq!(env_of(&read(&alpha))[KEY], ADMIT);
    disable(&rig, &alpha).unwrap();
    assert!(!alpha.join(".claude").exists());
}

#[test]
fn a_file_of_other_settings_keeps_them_and_loses_the_env_it_never_had_859() {
    let (rig, alpha) = setup();
    let before = "{\n  \"permissions\": {\n    \"allow\": [\"Bash(cargo test:*)\"]\n  }\n}\n";
    put(&alpha, before);
    enable(&rig, &alpha).unwrap();
    let after = read(&alpha);
    assert!(after.contains("\"Bash(cargo test:*)\""));
    assert_eq!(env_of(&after)[KEY], ADMIT);
    disable(&rig, &alpha).unwrap();
    assert_eq!(read(&alpha), before);
}

#[test]
fn an_empty_object_and_a_one_line_file_both_come_back_byte_for_byte_859() {
    for before in [
        "{}\n",
        "{}",
        "{\"permissions\":{\"allow\":[]}}\n",
        "{ \"env\": {} }\n",
    ] {
        let (rig, alpha) = setup();
        put(&alpha, before);
        enable(&rig, &alpha).unwrap();
        assert_eq!(env_of(&read(&alpha))[KEY], ADMIT, "{before:?}");
        disable(&rig, &alpha).unwrap();
        assert_eq!(read(&alpha), before, "{before:?}");
    }
}

#[test]
fn tabs_are_used_where_the_file_uses_them_859() {
    let (rig, alpha) = setup();
    let before = "{\n\t\"env\": {\n\t\t\"A\": \"1\"\n\t}\n}\n";
    put(&alpha, before);
    enable(&rig, &alpha).unwrap();
    let after = read(&alpha);
    assert!(after.contains(&format!("\t\t\"{KEY}\"")), "{after}");
    disable(&rig, &alpha).unwrap();
    assert_eq!(read(&alpha), before);
}

#[test]
fn what_cannot_be_changed_safely_is_refused_and_nothing_is_written_859() {
    let (rig, alpha) = setup();
    for (text, why) in [
        ("not json", "not JSON"),
        ("[1, 2]", "not an object"),
        ("{\"env\": 3}", "env"),
        (
            &format!("{{\"env\": {{\"{KEY}\": \"/other\"}}}}"),
            "already",
        ),
    ] {
        put(&alpha, text);
        let error = enable(&rig, &alpha).unwrap_err();
        assert!(error.contains(why), "{text} gave {error}");
        assert_eq!(read(&alpha), text);
        assert!(!switch::is_on(&rig.state(), &alpha.display().to_string()));
        assert!(tree(&rig.state()).is_empty());
    }
    let gone = rig.dir.path().join("projects/missing");
    assert!(enable(&rig, &gone).is_err());
}

#[test]
fn a_project_that_is_not_protected_is_refused_with_the_way_to_protect_it_859() {
    let (rig, _) = setup();
    let other = rig.project("other");
    let error = enable(&rig, &other).unwrap_err();
    assert!(error.contains("machine protect"), "{error}");
    assert!(!settings(&other).exists());
}

#[test]
fn a_second_enable_is_refused_and_a_disable_without_enable_is_too_859() {
    let (rig, alpha) = setup();
    enable(&rig, &alpha).unwrap();
    assert!(enable(&rig, &alpha).unwrap_err().contains("already"));
    disable(&rig, &alpha).unwrap();
    assert!(disable(&rig, &alpha)
        .unwrap_err()
        .contains("not switched on"));
}

#[test]
fn a_change_made_in_between_survives_and_is_reported_859() {
    let (rig, alpha) = setup();
    put(&alpha, PROTECTED);
    enable(&rig, &alpha).unwrap();
    let edited = read(&alpha).replacen("\n}\n", ",\n  \"model\": \"x\"\n}\n", 1);
    fs::write(settings(&alpha), &edited).unwrap();
    let report = disable(&rig, &alpha).unwrap();
    let after = read(&alpha);
    assert!(!after.contains(KEY), "{after}");
    assert!(after.contains("\"model\": \"x\""));
    assert!(
        report
            .iter()
            .any(|l| l.contains("differs from the copy taken when it was switched on")),
        "{report:?}"
    );
}

#[test]
fn a_line_that_was_edited_by_hand_is_not_guessed_at_859() {
    let (rig, alpha) = setup();
    put(&alpha, PROTECTED);
    enable(&rig, &alpha).unwrap();
    let edited = read(&alpha).replace(ADMIT, "/somewhere/else");
    fs::write(settings(&alpha), &edited).unwrap();
    let error = disable(&rig, &alpha).unwrap_err();
    assert!(error.contains(KEY) && error.contains("by hand"), "{error}");
    assert_eq!(read(&alpha), edited);
}

#[test]
fn two_projects_switch_on_and_off_on_their_own_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    let beta = rig.project("beta");
    rig.machine("slots = 2", &[&alpha, &beta]);
    put(&alpha, PROTECTED);
    put(&beta, PROTECTED);
    enable(&rig, &alpha).unwrap();
    enable(&rig, &beta).unwrap();
    assert_eq!(switch::enabled(&rig.state()).len(), 2);
    disable(&rig, &alpha).unwrap();
    assert_eq!(read(&alpha), PROTECTED);
    assert!(read(&beta).contains(KEY));
    assert!(switch::is_on(&rig.state(), &beta.display().to_string()));
    disable(&rig, &beta).unwrap();
    assert_eq!(read(&beta), PROTECTED);
    assert_eq!(tree(&rig.state()), Vec::<String>::new());
}

#[test]
fn the_copies_taken_when_switching_on_are_kept_until_switching_off_859() {
    let (rig, alpha) = setup();
    put(&alpha, PROTECTED);
    enable(&rig, &alpha).unwrap();
    let kept = tree(&rig.state());
    assert!(
        kept.iter().any(|f| f.ends_with("settings.local.json")),
        "{kept:?}"
    );
    assert!(kept.iter().any(|f| f.ends_with("machine.toml")), "{kept:?}");
    let copy = kept
        .iter()
        .find(|f| f.ends_with("settings.local.json"))
        .unwrap();
    assert_eq!(
        fs::read_to_string(rig.state().join(copy)).unwrap(),
        PROTECTED
    );
    disable(&rig, &alpha).unwrap();
    assert!(tree(&rig.state()).is_empty());
}
