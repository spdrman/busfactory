use std::process::Command;

use busfactory_depot::guard::{update_bus, update_command};

const OLD: &str = "higara:5000/depot-guard@sha256:0000000000000000000000000000000000000000000000000000000000000000";
const NEW: &str = "higara:5000/depot-guard@sha256:1111111111111111111111111111111111111111111111111111111111111111";
const STUB: &str = include_str!("data/guard_796_docker.sh");
const FULL: &str = "image OLD
secret depot-guard-token depot-guard-token
config depot-guard-config /etc/depot/config.toml
config depot-ca /etc/depot/ca.pem
reserve-cpu 1
reserve-memory 4GiB
label depot.guard=true
";

struct Service {
    dir: tempfile::TempDir,
}

impl Service {
    fn with(spec: &str, outcome: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let stub = |name: &str, body: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        };
        stub("docker", STUB);
        stub("sleep", "#!/bin/sh\necho slept >> \"$STUB_DIR/sleeps\"\n");
        std::fs::write(dir.path().join("spec"), spec.replace("OLD", OLD)).unwrap();
        std::fs::write(dir.path().join("outcome"), outcome).unwrap();
        std::fs::write(dir.path().join("seen"), "").unwrap();
        std::fs::write(dir.path().join("avail"), "active").unwrap();
        std::fs::write(dir.path().join("nodestate"), "ready").unwrap();
        Self { dir }
    }

    fn mark(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn run(&self, command: &str) -> (bool, String) {
        self.run_in("sh", command)
    }

    fn run_in(&self, shell: &str, command: &str) -> (bool, String) {
        let path = format!(
            "{}:{}",
            self.dir.path().display(),
            std::env::var("PATH").unwrap()
        );
        let out = Command::new(shell)
            .args(["-c", command])
            .env("PATH", path)
            .env("STUB_DIR", self.dir.path())
            .output()
            .unwrap();
        (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    fn updates(&self) -> Vec<String> {
        self.read("calls")
            .lines()
            .filter(|line| line.starts_with("service update"))
            .map(str::to_owned)
            .collect()
    }

    fn polls(&self) -> usize {
        self.read("calls")
            .lines()
            .filter(|line| line.contains("UpdateStatus.State"))
            .count()
    }

    fn spec(&self) -> String {
        self.read("spec")
    }
}

fn kept(spec: &str) {
    for line in [
        "reserve-cpu 1",
        "reserve-memory 4GiB",
        "label depot.guard=true",
    ] {
        assert!(spec.lines().any(|l| l == line), "{line} is gone: {spec}");
    }
}

fn attached(spec: &str) {
    for line in [
        "secret depot-guard-token depot-guard-token",
        "config depot-guard-config /etc/depot/config.toml",
        "config depot-ca /etc/depot/ca.pem",
    ] {
        assert!(spec.lines().any(|l| l == line), "{line} is missing: {spec}");
    }
}

fn mars() -> String {
    update_bus("mars", NEW, None).unwrap()
}

#[test]
fn issue_796_a_guard_that_has_everything_gets_one_update_with_no_secret_or_config_flags() {
    let service = Service::with(FULL, "completed");
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    let updates = service.updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert!(
        !updates[0].contains("--secret") && !updates[0].contains("--config"),
        "{}",
        updates[0]
    );
    assert!(
        service.spec().contains(&format!("image {NEW}")),
        "{}",
        service.spec()
    );
    attached(&service.spec());
    kept(&service.spec());
}

#[test]
fn issue_796_a_guard_the_old_command_left_without_token_or_config_is_healed_by_running_it_again() {
    let service = Service::with(
        "image OLD\nreserve-cpu 1\nreserve-memory 4GiB\nlabel depot.guard=true\n",
        "completed",
    );
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    let updates = service.updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert!(!updates[0].contains("-rm"), "{}", updates[0]);
    attached(&service.spec());
    kept(&service.spec());
    assert!(service.spec().contains(&format!("image {NEW}")));
}

#[test]
fn issue_796_only_the_missing_config_is_added() {
    let service = Service::with(
        "image OLD\nsecret depot-guard-token depot-guard-token\nconfig depot-guard-config /etc/depot/config.toml\n",
        "completed",
    );
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    let updates = service.updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert!(
        updates[0].contains("--config-add source=depot-ca,target=/etc/depot/ca.pem"),
        "{}",
        updates[0]
    );
    assert!(
        !updates[0].contains("--secret")
            && !updates[0].contains("depot-guard-config")
            && !updates[0].contains("-rm"),
        "{}",
        updates[0]
    );
    attached(&service.spec());
}

#[test]
fn issue_796_a_config_attached_at_another_path_stops_the_command_before_anything_changes() {
    let service = Service::with(
        &FULL.replace("/etc/depot/ca.pem", "/etc/depot/other.pem"),
        "completed",
    );
    let before = service.spec();
    let (ok, said) = service.run(&mars());
    assert!(!ok, "{said}");
    assert!(
        said.contains("depot-ca") && said.contains("/etc/depot/other.pem"),
        "{said}"
    );
    assert!(service.updates().is_empty(), "{:?}", service.updates());
    assert_eq!(service.spec(), before);
}

#[test]
fn issue_796_a_refused_update_leaves_the_old_guard_with_its_token_and_config_and_prints_the_error()
{
    let service = Service::with(
        "image OLD\nsecret depot-guard-token depot-guard-token\nconfig depot-guard-config /etc/depot/config.toml\nreserve-cpu 1\nreserve-memory 4GiB\nlabel depot.guard=true\n",
        "completed",
    );
    service.mark("refuse", "config references 'depot-ca' and 'depot-ca' have a conflicting target: '/etc/depot/ca.pem'");
    let before = service.spec();
    let (ok, said) = service.run(&mars());
    assert!(!ok, "{said}");
    assert!(said.contains("have a conflicting target"), "{said}");
    assert_eq!(service.spec(), before);
    assert!(
        service
            .spec()
            .contains("secret depot-guard-token depot-guard-token"),
        "{}",
        service.spec()
    );
    assert!(
        service
            .spec()
            .contains("config depot-guard-config /etc/depot/config.toml"),
        "{}",
        service.spec()
    );
    assert!(service.spec().contains(&format!("image {OLD}")));
    assert!(!said.contains("is running"), "{said}");
}

#[test]
fn issue_796_the_command_waits_for_the_new_guard_and_says_it_runs() {
    let service = Service::with(FULL, "completed");
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    assert!(service.polls() >= 2, "{}", service.read("calls"));
    assert!(said.contains("is running"), "{said}");
}

#[test]
fn issue_796_a_new_guard_that_fails_ends_with_the_tasks_error_and_a_failure() {
    let service = Service::with(FULL, "paused");
    let (ok, said) = service.run(&mars());
    assert!(!ok, "{said}");
    assert!(said.contains("non-zero exit (201)"), "{said}");
    assert!(said.contains("update paused"), "{said}");
    assert!(!said.contains("is running"), "{said}");
}

#[test]
fn issue_796_a_guard_that_never_comes_up_is_given_up_on_after_a_limit() {
    let service = Service::with(FULL, "updating");
    let (ok, said) = service.run(&mars());
    assert!(!ok, "{said}");
    assert!(service.polls() <= 100, "{}", service.polls());
    assert!(said.contains("did not come up"), "{said}");
}

#[test]
fn issue_796_a_paused_bus_returns_at_once_and_says_the_guard_starts_on_resume() {
    let service = Service::with(FULL, "pending");
    service.mark("avail", "pause");
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    assert!(service.polls() <= 5, "{}", service.polls());
    assert!(
        said.contains("paused") && said.contains("resumed"),
        "{said}"
    );
}

#[test]
fn issue_796_the_card_probe_adds_the_socket_once_and_a_second_run_does_not_add_it_again() {
    let service = Service::with(FULL, "completed");
    let command = update_bus("mars", NEW, Some(("higara:5000/depot-gpu@sha256:aa", 1))).unwrap();
    let (ok, said) = service.run(&command);
    assert!(ok, "{said}");
    assert!(
        service.spec().contains("mount /var/run/docker.sock"),
        "{}",
        service.spec()
    );
    assert!(service.spec().contains("user 0"), "{}", service.spec());
    let (ok, said) = service.run(&command);
    assert!(ok, "{said}");
    assert_eq!(service.updates().len(), 2);
    assert!(
        !service.updates()[1].contains("--mount-add"),
        "{}",
        service.updates()[1]
    );
    kept(&service.spec());
}

#[test]
fn issue_796_join_updates_a_guard_that_exists_quietly_and_creates_one_that_does_not() {
    let command = format!(
        "{} || echo created",
        update_command(
            "depot-guard-mars",
            "--reserve-cpu 2 --reserve-memory 8GiB",
            NEW,
            true,
            None
        )
    );
    let service = Service::with(FULL, "completed");
    let (ok, said) = service.run(&command);
    assert!(ok, "{said}");
    assert_eq!(said.trim(), "", "{said}");
    assert_eq!(service.updates().len(), 1);
    assert!(
        service.updates()[0].contains("--reserve-cpu 2 --reserve-memory 8GiB"),
        "{}",
        service.updates()[0]
    );
    assert!(
        service.spec().contains("reserve-cpu 2"),
        "{}",
        service.spec()
    );

    let gone = Service::with(FULL, "completed");
    gone.mark("gone", "");
    let (ok, said) = gone.run(&command);
    assert!(ok, "{said}");
    assert!(said.contains("created"), "{said}");
    assert!(gone.updates().is_empty());
}

fn current() -> String {
    format!(
        "{}args sh -c 'busfactory depot probe --bus \"$BUS_ID\"'\nenv BUS_ID={{{{.Node.ID}}}}\nenv DEPOT_CONFIG=/etc/depot/config.toml\n",
        FULL.replace("image OLD", &format!("image {NEW}"))
    )
}

#[test]
fn issue_796_updating_to_the_image_the_guard_already_runs_is_done_when_swarm_clears_the_status() {
    let spec = current();
    let service = Service::with(&spec, "completed");
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    assert!(said.contains("is running"), "{said}");
    let updates = service.updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert!(!updates[0].contains("--env-add"), "{}", updates[0]);
    assert_eq!(service.spec(), spec.replace("OLD", OLD));
    assert!(
        service.polls() >= 4 && service.polls() <= 6,
        "{}",
        service.polls()
    );
}

#[test]
fn issue_796_only_the_env_the_guard_lacks_is_added_so_a_repeat_is_a_no_op() {
    let service = Service::with(
        &current().replace("env DEPOT_CONFIG=/etc/depot/config.toml\n", ""),
        "completed",
    );
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    let updates = service.updates();
    assert!(
        updates[0].contains("--env-add DEPOT_CONFIG=/etc/depot/config.toml"),
        "{}",
        updates[0]
    );
    assert!(!updates[0].contains("--env-add BUS_ID"), "{}", updates[0]);
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    assert!(
        !service.updates()[1].contains("--env-add"),
        "{}",
        service.updates()[1]
    );
}

#[test]
fn issue_796_an_active_bus_with_no_room_is_not_called_paused_and_ends_with_the_tasks_error() {
    let service = Service::with(FULL, "noroom");
    let (ok, said) = service.run(&mars());
    assert!(!ok, "{said}");
    assert!(said.contains("no suitable node"), "{said}");
    assert!(
        !said.contains("paused") && !said.contains("is running"),
        "{said}"
    );
}

#[test]
fn issue_796_a_drained_bus_returns_at_once_like_a_paused_one() {
    let service = Service::with(FULL, "pending");
    service.mark("avail", "drain");
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    assert!(
        said.contains("the bus is paused") && said.contains("resumed"),
        "{said}"
    );
    assert!(service.polls() <= 5, "{}", service.polls());
}

#[test]
fn issue_796_a_bus_that_is_down_fails_and_says_so() {
    let service = Service::with(FULL, "pending");
    service.mark("nodestate", "down");
    let (ok, said) = service.run(&mars());
    assert!(!ok, "{said}");
    assert!(said.contains("is down"), "{said}");
    assert!(!said.contains("the bus is paused"), "{said}");
}

fn shell_is_missing(shell: &str) -> bool {
    let missing = shell == "zsh" && Command::new(shell).args(["-c", "true"]).status().is_err();
    if missing {
        println!("skipping {shell}: it is not on PATH");
    }
    missing
}

fn stripped_guard_is_healed_by(shell: &str) {
    let service = Service::with(
        "image OLD\nreserve-cpu 1\nreserve-memory 4GiB\nlabel depot.guard=true\n",
        "completed",
    );
    let command = format!(
        "{} || echo created",
        update_command("depot-guard-mars", "", NEW, true, None)
    );
    let (ok, said) = service.run_in(shell, &command);
    assert!(ok, "{shell}: {said}");
    assert!(!said.contains("created"), "{shell}: {said}");
    assert_eq!(
        service.updates().len(),
        1,
        "{shell}: {:?}",
        service.updates()
    );
    attached(&service.spec());
    kept(&service.spec());
}

#[test]
fn issue_796_a_stripped_guard_is_healed_under_sh_bash_and_zsh() {
    for shell in ["sh", "bash", "zsh"] {
        if shell_is_missing(shell) {
            continue;
        }
        stripped_guard_is_healed_by(shell);
    }
}

#[test]
fn issue_796_the_guard_update_text_also_runs_under_bash_and_zsh() {
    for shell in ["bash", "zsh"] {
        if shell_is_missing(shell) {
            continue;
        }
        let service = Service::with(FULL, "completed");
        let (ok, said) = service.run_in(shell, &mars());
        assert!(ok, "{shell}: {said}");
        assert!(said.contains("is running"), "{shell}: {said}");
    }
}

#[test]
fn issue_796_join_shows_an_inspect_error_that_is_not_a_missing_service() {
    let command = format!(
        "{} || echo created",
        update_command("depot-guard-mars", "", NEW, true, None)
    );
    let service = Service::with(FULL, "completed");
    service.mark("transient", "");
    let (_, said) = service.run(&command);
    assert!(said.contains("DeadlineExceeded"), "{said}");
    assert!(service.updates().is_empty());
    let gone = Service::with(FULL, "completed");
    gone.mark("gone", "");
    let (_, said) = gone.run(&command);
    assert!(!said.contains("No such service"), "{said}");
}

#[test]
fn issue_796_a_constraint_in_another_letter_case_still_finds_the_bus_and_its_paused_state() {
    let service = Service::with(FULL, "pending");
    service.mark("avail", "pause");
    service.mark("constraint", "MARS");
    let (ok, said) = service.run(&mars());
    assert!(ok, "{said}");
    assert!(
        said.contains("the bus is paused") && said.contains("resumed"),
        "{said}"
    );
    assert!(!said.contains("No such node"), "{said}");
}

#[test]
fn issue_796_a_guard_whose_task_is_replaced_between_the_polls_is_not_called_running() {
    let service = Service::with(&current(), "completed");
    service.mark("churn", "");
    let (ok, said) = service.run(&mars());
    assert!(!ok, "{said}");
    assert!(!said.contains("is running"), "{said}");
    assert!(said.contains("did not come up"), "{said}");
}

#[test]
fn the_update_mounts_the_mac_volume_into_the_guard_of_a_docker_desktop_bus_943() {
    let command = update_command("g", "", NEW, true, None);
    assert!(command.contains("docker-desktop"), "{command}");
    assert!(
        command.contains("type=bind,src=/Users/Shared,dst=/host-volume,readonly"),
        "{command}"
    );
}

fn mounts_host_volume(outcome: &str, constraint: &str) -> bool {
    let service = Service::with(FULL, outcome);
    service.mark("constraint", constraint);
    service.run(&mars());
    service
        .spec()
        .lines()
        .any(|line| line == "mount /host-volume")
}

#[test]
fn issue_943_a_docker_desktop_guard_whose_task_is_pending_still_gets_the_mount() {
    assert!(mounts_host_volume("pending", "docker-desktop"));
}

#[test]
fn issue_943_a_docker_desktop_guard_whose_task_failed_still_gets_the_mount() {
    assert!(mounts_host_volume("paused", "docker-desktop"));
}

#[test]
fn issue_943_a_running_docker_desktop_guard_gets_the_mount_from_its_constraint() {
    assert!(mounts_host_volume("completed", "docker-desktop"));
}

#[test]
fn issue_943_a_guard_on_another_node_gets_no_mount() {
    assert!(!mounts_host_volume("completed", "mars"));
    assert!(!mounts_host_volume("pending", "mars"));
}
