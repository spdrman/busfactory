use std::sync::Arc;

use busfactory_depot::client::HttpClient;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::restart::{config_command, record_intent};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;

fn rig(text: &str) -> (tempfile::TempDir, std::path::PathBuf, Arc<Coordinator>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let state = dir.path().join("state");
    let text = format!("[server]\nstate_dir = {state:?}\n{text}");
    std::fs::write(&path, &text).unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let coordinator = Coordinator::open(
        DepotConfig::parse(&text).unwrap(),
        None,
        Arc::new(FakeBackend::new(clock.clone())),
        clock,
    )
    .unwrap();
    coordinator.set_config_path(Some(path.clone()));
    (dir, path, coordinator)
}

#[test]
fn a_reload_applies_the_new_limits_without_a_restart() {
    let (_dir, path, coordinator) = rig("[limits]\nretention_days = 3\n");
    assert_eq!(coordinator.config().limits.retention_days, 3);
    let state = coordinator.config().server.state_dir.clone();
    std::fs::write(&path, format!("[server]\nstate_dir = {state:?}\n[limits]\nretention_days = 9\n[fleet]\nexpected_buses = [\"MARS\"]\n")).unwrap();
    let reloaded = coordinator.reload("coordinator").unwrap();
    assert_eq!(coordinator.config().limits.retention_days, 9);
    assert_eq!(coordinator.config().fleet.expected_buses, ["MARS"]);
    assert_eq!(
        reloaded.changed,
        ["fleet.expected_buses", "limits.retention_days"]
    );
}

#[test]
fn a_file_that_does_not_parse_leaves_the_running_config_alone() {
    let (_dir, path, coordinator) = rig("[limits]\nretention_days = 3\n");
    std::fs::write(&path, "[limits\nretention_days = 9\n").unwrap();
    assert!(coordinator.reload("coordinator").is_err());
    assert_eq!(coordinator.config().limits.retention_days, 3);
}

#[test]
fn a_server_change_is_reported_and_not_applied() {
    let (_dir, path, coordinator) = rig("");
    let state = coordinator.config().server.state_dir.clone();
    std::fs::write(
        &path,
        format!("[server]\nstate_dir = {state:?}\nlisten = \"127.0.0.1:9999\"\n"),
    )
    .unwrap();
    let reloaded = coordinator.reload("coordinator").unwrap();
    assert_eq!(reloaded.restart_needed, ["server.listen"]);
    assert_eq!(coordinator.config().server.listen, "127.0.0.1:8787");
}

#[test]
fn restart_needs_a_reason_and_reload_takes_none() {
    use busfactory_depot::cli::{Action, DepotCli};
    use clap::Parser;
    assert!(DepotCli::try_parse_from(["depot", "restart"]).is_err());
    match DepotCli::try_parse_from(["depot", "restart", "--reason", "new reserve"])
        .unwrap()
        .action
    {
        Some(Action::Restart { reason, .. }) => assert_eq!(reason, "new reserve"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        DepotCli::try_parse_from(["depot", "reload"])
            .unwrap()
            .action,
        Some(Action::Reload)
    ));
}

#[test]
fn the_config_is_read_from_inside_the_container_not_from_this_host() {
    assert_eq!(
        config_command(None),
        [
            "exec",
            "depot-coordinator",
            "sh",
            "-c",
            "cat \"${DEPOT_CONFIG:-/depot/config.toml}\""
        ]
    );
    assert_eq!(
        config_command(Some(std::path::Path::new("/etc/depot.toml"))),
        ["exec", "depot-coordinator", "cat", "/etc/depot.toml"]
    );
}

#[test]
fn a_reload_records_the_changed_and_restart_needed_keys_in_the_audit() {
    let (_dir, path, coordinator) = rig("[limits]\nretention_days = 3\n");
    let state = coordinator.config().server.state_dir.clone();
    std::fs::write(&path, format!("[server]\nstate_dir = {state:?}\nlisten = \"127.0.0.1:9999\"\n[limits]\nretention_days = 9\n")).unwrap();
    coordinator.reload("coordinator").unwrap();
    let entry = coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "config_reload")
        .unwrap();
    assert_eq!(
        entry.detail["changed"],
        serde_json::json!(["limits.retention_days"])
    );
    assert_eq!(
        entry.detail["restart_needed"],
        serde_json::json!(["server.listen"])
    );
}

#[tokio::test]
async fn an_audit_that_cannot_be_reached_does_not_stop_a_restart_it_only_warns() {
    let mut config = DepotConfig::default();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("token"), "t\n").unwrap();
    config.client.url = "http://127.0.0.1:1".into();
    config.client.token_file = Some(dir.path().join("token"));
    let client = HttpClient::connect(&config).unwrap();
    let warning = record_intent(&client, "new reserve").await.unwrap();
    assert!(warning.contains("not recorded"), "{warning}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_role_set_while_the_config_reloads_is_never_lost_from_the_running_config() {
    use busfactory_depot::auth::Principal;
    use busfactory_depot::roster::RoleChange;
    use busfactory_depot_core::config::Role;
    let (_dir, _path, coordinator) = rig("");
    let reloading = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let reloader = {
        let (coordinator, reloading) = (coordinator.clone(), reloading.clone());
        std::thread::spawn(move || {
            while reloading.load(std::sync::atomic::Ordering::Relaxed) {
                coordinator.reload("coordinator").unwrap();
            }
        })
    };
    let operator = Principal {
        name: "rom".into(),
        operator: true,
    };
    let names: Vec<String> = (0..150).map(|i| format!("bus-{i}")).collect();
    for name in &names {
        coordinator
            .set_role(
                &operator,
                name,
                &RoleChange {
                    role: Role::Control,
                    why: "race".into(),
                },
            )
            .await
            .unwrap();
    }
    reloading.store(false, std::sync::atomic::Ordering::Relaxed);
    reloader.join().unwrap();
    let config = coordinator.config();
    let held: Vec<String> = config.bus_roles().map(|(name, _)| name).collect();
    let lost: Vec<&String> = names.iter().filter(|n| !held.contains(n)).collect();
    assert!(
        lost.is_empty(),
        "{} roles lost, first {:?}",
        lost.len(),
        lost.first()
    );
}
