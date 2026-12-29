use std::fs;
use std::process::Command;

use busfactory_rigyard_wf::cutover::{self, Gate};
use busfactory_rigyard_wf::install;

#[test]
fn an_install_record_written_before_the_feed_patch_field_still_loads_866() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("install.json"),
        serde_json::json!({
            "pin": install::PIN,
            "patch_sha": "x",
            "patched_sha": "y",
            "unpatched_sha": null,
            "bin": dir.path().join("bin/wave-factory"),
            "unpatched": null,
        })
        .to_string(),
    )
    .unwrap();
    let record =
        install::record(dir.path()).expect("the earlier record reads as nothing installed");
    assert_eq!(record.patched_sha, "y");
    assert_eq!(record.feed_patch_sha, "");
}

#[test]
fn the_hook_stops_while_state_is_left_in_the_earlier_folder_866() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("rigyard");
    fs::create_dir_all(state.join("wf")).unwrap();
    fs::write(state.join("wf/owner.json"), "{}").unwrap();
    match cutover::gate(&state) {
        Gate::Lost(why) => assert!(
            why.contains(&state.join("wf").display().to_string()),
            "{why}"
        ),
        _ => panic!("the hook went on with the owner file of the earlier folder left behind"),
    }
}

#[test]
fn rigyard_wf_refuses_while_state_is_left_in_the_earlier_folder_866() {
    let dir = tempfile::tempdir().unwrap();
    let earlier = dir.path().join("state/rigyard/wf");
    fs::create_dir_all(&earlier).unwrap();
    fs::write(earlier.join("install.json"), "{}").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rigyard-wf"))
        .arg("status")
        .env("XDG_STATE_HOME", dir.path().join("state"))
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .env("HOME", dir.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(&earlier.display().to_string()), "{said}");
}
