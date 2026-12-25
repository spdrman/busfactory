mod common;

use serde_json::Value;

#[test]
fn init_points_at_register_on_stderr() {
    let home = busfactory_testkit::xdg_temp();
    let out = common::busfactory(home.path(), &["init"]);
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("depot run --register"), "{stderr}");
    assert!(stderr.contains("docs/depot/DRIVERS.md"), "{stderr}");
}

#[test]
fn doctor_depot_mentions_register() {
    let home = busfactory_testkit::xdg_temp();
    let token = home.path().join("client.token");
    std::fs::write(&token, "token\n").unwrap();
    let config = home.path().join("depot.toml");
    std::fs::write(
        &config,
        format!("[client]\nurl = \"http://127.0.0.1:1\"\ntoken_file = {token:?}\n"),
    )
    .unwrap();
    let out = common::command(home.path())
        .env_remove("DEPOT_CONFIG")
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .args(["--config".as_ref(), config.as_os_str()])
        .args(["--json", "doctor", "--depot"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let check = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == "register")
        .unwrap_or_else(|| panic!("no register check: {report}"));
    assert!(
        check["detail"].as_str().unwrap().contains("--register"),
        "{check}"
    );
}
