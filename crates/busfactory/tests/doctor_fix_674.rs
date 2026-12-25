mod common;

use serde_json::Value;

fn doctor(extra: &[&str]) -> (std::process::Output, Value) {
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
        .args(extra)
        .output()
        .unwrap();
    let report = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out, report)
}

#[test]
fn every_check_has_a_stable_id_and_a_fix_674() {
    let (_, report) = doctor(&[]);
    let checks = report["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("{report}"));
    assert!(!checks.is_empty());
    for c in checks {
        assert!(
            c["id"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && !id.contains(' ')),
            "{c}"
        );
        assert!(c["fix"].as_str().is_some_and(|fix| !fix.is_empty()), "{c}");
    }
    let coordinator = checks.iter().find(|c| c["id"] == "coordinator").unwrap();
    assert!(
        coordinator["fix"]
            .as_str()
            .unwrap()
            .contains("busfactory depot"),
        "{coordinator}"
    );
}

#[test]
fn fix_of_a_check_doctor_may_not_run_prints_the_command_and_fails_674() {
    let (out, _) = doctor(&["--fix", "coordinator"]);
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stdout);
    assert!(stderr.contains("run this yourself"), "{stderr}");
    assert!(stderr.contains("busfactory depot"), "{stderr}");
}

#[test]
fn fix_of_a_check_that_is_fine_or_unknown_changes_nothing_674() {
    let (out, _) = doctor(&["--fix", "register"]);
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stdout);
    assert!(stderr.contains("no check register"), "{stderr}");
    let (out, _) = doctor(&["--fix", "no-such-check"]);
    assert_ne!(out.status.code(), Some(0));
}

#[test]
fn fix_with_json_prints_a_json_result_674() {
    let (out, _) = doctor(&["--fix", "coordinator"]);
    let result: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    assert_eq!(result["id"], "coordinator");
    assert_eq!(result["applied"], false);
    assert!(
        result["fix"]
            .as_str()
            .is_some_and(|f| f.contains("busfactory depot")),
        "{result}"
    );
    assert_ne!(out.status.code(), Some(0));
}
