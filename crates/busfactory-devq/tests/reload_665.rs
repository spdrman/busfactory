use std::sync::Arc;

use busfactory_devq::coordinator::Coordinator;
use busfactory_devq::restart::{config_command, intent_command, start_record, write_intent, Intent};
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::fake::FakeBackend;

fn rig(text: &str) -> (tempfile::TempDir, std::path::PathBuf, Arc<Coordinator>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let state = dir.path().join("state");
    let text = format!("[server]\nstate_dir = {state:?}\n{text}");
    std::fs::write(&path, &text).unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let coordinator = Coordinator::open(DevqConfig::parse(&text).unwrap(), None, Arc::new(FakeBackend::new(clock.clone())), clock).unwrap();
    (dir, path, coordinator)
}

#[test]
fn a_reload_applies_the_new_limits_without_a_restart() {
    let (_dir, path, coordinator) = rig("[limits]\nretention_days = 3\n");
    assert_eq!(coordinator.config().limits.retention_days, 3);
    let state = coordinator.config().server.state_dir.clone();
    std::fs::write(&path, format!("[server]\nstate_dir = {state:?}\n[limits]\nretention_days = 9\n[pool]\nexpected_workers = [\"MARS\"]\n")).unwrap();
    let reloaded = coordinator.reload(Some(&path)).unwrap();
    assert_eq!(coordinator.config().limits.retention_days, 9);
    assert_eq!(coordinator.config().pool.expected_workers, ["MARS"]);
    assert_eq!(reloaded.changed, ["limits.retention_days", "pool.expected_workers"]);
}

#[test]
fn a_file_that_does_not_parse_leaves_the_running_config_alone() {
    let (_dir, path, coordinator) = rig("[limits]\nretention_days = 3\n");
    std::fs::write(&path, "[limits\nretention_days = 9\n").unwrap();
    assert!(coordinator.reload(Some(&path)).is_err());
    assert_eq!(coordinator.config().limits.retention_days, 3);
}

#[test]
fn a_server_change_is_reported_and_not_applied() {
    let (_dir, path, coordinator) = rig("");
    let state = coordinator.config().server.state_dir.clone();
    std::fs::write(&path, format!("[server]\nstate_dir = {state:?}\nlisten = \"127.0.0.1:9999\"\n")).unwrap();
    let reloaded = coordinator.reload(Some(&path)).unwrap();
    assert_eq!(reloaded.restart_needed, ["server.listen"]);
    assert_eq!(coordinator.config().server.listen, "127.0.0.1:8787");
}

#[test]
fn a_restart_with_a_reason_is_recorded_once_and_the_intent_is_used_up() {
    let dir = tempfile::tempdir().unwrap();
    let intent = Intent { who: "rom".into(), reason: "new server.reserve".into(), at_ms: 5 };
    write_intent(dir.path(), &intent).unwrap();
    let said = start_record(dir.path(), 9_000);
    assert!(said.contains("rom") && said.contains("new server.reserve"), "{said}");
    assert!(!dir.path().join("restart-intent.json").exists());
    let log = std::fs::read_to_string(dir.path().join("restarts.log")).unwrap();
    assert!(log.contains("new server.reserve"), "{log}");
}

#[test]
fn a_start_with_no_intent_is_recorded_as_from_outside_devq() {
    let dir = tempfile::tempdir().unwrap();
    let said = start_record(dir.path(), 9_000);
    assert!(said.contains("restarted from outside devq"), "{said}");
    let log = std::fs::read_to_string(dir.path().join("restarts.log")).unwrap();
    assert!(log.contains("restarted from outside devq"), "{log}");
}

#[test]
fn restart_needs_a_reason_and_reload_takes_none() {
    use busfactory_devq::cli::{Action, DevqCli};
    use clap::Parser;
    assert!(DevqCli::try_parse_from(["devq", "restart"]).is_err());
    match DevqCli::try_parse_from(["devq", "restart", "--reason", "new reserve"]).unwrap().action {
        Some(Action::Restart { reason, .. }) => assert_eq!(reason, "new reserve"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(DevqCli::try_parse_from(["devq", "reload"]).unwrap().action, Some(Action::Reload)));
}

#[test]
fn the_intent_path_is_one_argument_of_its_own_so_nothing_in_it_reaches_the_shell() {
    let hostile = std::path::Path::new("/devq/state'; touch /x; '");
    let argv = intent_command(hostile);
    assert_eq!(argv.last().unwrap(), "/devq/state'; touch /x; '/restart-intent.json");
    assert!(argv.iter().filter(|a| a.contains("touch")).count() == 1);
    let script = &argv[argv.iter().position(|a| a == "-c").unwrap() + 1];
    assert!(!script.contains("touch"), "{script}");
}

#[test]
fn the_config_is_read_from_inside_the_container_not_from_this_host() {
    assert_eq!(config_command(None), ["exec", "devq-coordinator", "cat", "/devq/config.toml"]);
    assert_eq!(
        config_command(Some(std::path::Path::new("/etc/devq.toml"))),
        ["exec", "devq-coordinator", "cat", "/etc/devq.toml"]
    );
}
