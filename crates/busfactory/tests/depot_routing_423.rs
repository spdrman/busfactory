//! #423: the binary wires `[tools] depot_switchboard` into the drivers' `bash` tool, and with no fleet to
//! reach the command fails instead of running here.

#![cfg(unix)]

mod common;

use std::fs;

use busfactory_testkit::xdg_temp;
use common::{command, stderr};

#[test]
fn a_routed_command_with_no_fleet_never_runs_locally() {
    let home = xdg_temp();
    let config = home.path().join(".config/busfactory");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "[[tools.depot_switchboard]]\nmatch = \"touch *\"\nprofile = \"unit-test\"\n",
    )
    .unwrap();
    let script = home.path().join("bash.ron");
    fs::write(
        &script,
        r#"[ToolCall(name: "bash", input: {"command": "touch built > routed.log 2>&1"}), Stop(ToolUse), Text("done")]"#,
    )
    .unwrap();
    // Nothing listens on port 1, so the test never reaches a fleet the machine happens to run.
    let fleet = home.path().join("depot.toml");
    let token = home.path().join("token");
    fs::write(&token, "not-a-real-token-0000\n").unwrap();
    fs::write(
        &fleet,
        format!("[client]\nurl = \"http://127.0.0.1:1\"\ntoken_file = {token:?}\n"),
    )
    .unwrap();
    let out = command(home.path())
        .env("BUSFACTORY_I_KNOW", "1")
        .env("DEPOT_CONFIG", &fleet)
        .args([
            "run",
            "--json",
            "--driver",
            "general",
            "--permission-mode",
            "bypass",
            "--script",
        ])
        .arg(&script)
        .arg("hi")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    // The redirection happened here and caught the depot client's complaint, so the call went to
    // this binary's `depot run`; `touch` itself never ran.
    let log = fs::read_to_string(home.path().join("proj/routed.log")).unwrap();
    assert!(log.contains("depot:") && !log.contains("Usage:"), "{log}");
    println!("{log}");
    assert!(!home.path().join("proj/built").exists());
}
