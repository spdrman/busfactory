use busfactory_depot::guard::{update_bus, update_command};

const ARM64: &str = "192.168.0.10:5000/depot-guard@sha256:324c0523aa976e81f8f16d3e6dcbd1a08c1ed94431f3ce518b8af4c9675bbd02";

fn every_update_detaches(command: &str) {
    let updates: Vec<&str> = command.split("docker service update").skip(1).collect();
    assert_eq!(updates.len(), 4, "{command}");
    for rest in updates {
        assert!(
            rest.starts_with(" --detach "),
            "a service update waits for its task: {command}"
        );
    }
}

#[test]
fn guard_update_on_a_paused_bus_does_not_wait_for_the_task_to_start() {
    every_update_detaches(&update_bus("mercury", ARM64, None).unwrap());
}

#[test]
fn the_guard_command_join_runs_does_not_wait_either() {
    every_update_detaches(&update_command(
        "depot-guard-mercury",
        "--reserve-cpu 1 --reserve-memory 4GiB",
        ARM64,
        true,
        None,
    ));
}

#[test]
fn a_guard_with_the_card_probe_does_not_wait_either() {
    every_update_detaches(&update_command(
        "depot-guard-mars",
        "",
        ARM64,
        false,
        Some(("192.168.0.10:5000/depot-gpu@sha256:aa", 1)),
    ));
}
