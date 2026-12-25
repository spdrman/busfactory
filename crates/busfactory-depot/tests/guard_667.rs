use std::collections::BTreeMap;
use std::process::Command;

use busfactory_depot::guard::{choose_image, material_command, update_command};
use busfactory_depot::setup_config::SetupSettings;
use busfactory_depot_core::bus::Arch;

const AMD64: &str = "higara:5000/depot-guard@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ARM64: &str = "higara:5000/depot-guard@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn root(path: &str) -> String {
    format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"))
}

fn images() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("amd64".to_owned(), AMD64.to_owned()),
        ("arm64".to_owned(), ARM64.to_owned()),
    ])
}

#[test]
fn guard_update_is_a_depot_action_with_a_bus_and_an_optional_image_667() {
    use busfactory_depot::cli::{Action, DepotCli, GuardAction};
    use clap::Parser;
    let cli =
        DepotCli::try_parse_from(["depot", "guard", "update", "mars", "--image", AMD64]).unwrap();
    match cli.action {
        Some(Action::Guard(GuardAction::Update { bus, image, .. })) => {
            assert_eq!((bus.as_str(), image.as_deref()), ("mars", Some(AMD64)))
        }
        other => panic!("{other:?}"),
    }
    let cli = DepotCli::try_parse_from(["depot", "guard", "update", "mars"]).unwrap();
    match cli.action {
        Some(Action::Guard(GuardAction::Update { image, .. })) => assert_eq!(image, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_in_place_update_swaps_image_command_env_secret_and_configs_without_touching_the_seat_reservation_667(
) {
    let command = update_command("depot-guard-mars", "", AMD64, false, None);
    assert!(command.contains(&format!("--image {AMD64}")), "{command}");
    assert!(
        command.contains("busfactory depot probe --bus"),
        "{command}"
    );
    assert!(
        command.contains("--env-add BUS_ID={{.Node.ID}}"),
        "{command}"
    );
    for wanted in [
        "need secret depot-guard-token depot-guard-token",
        "need config depot-guard-config /etc/depot/config.toml",
        "need config depot-ca /etc/depot/ca.pem",
        "g=depot-guard-mars",
    ] {
        assert!(command.contains(wanted), "{wanted}: {command}");
    }
    assert!(!command.contains("-rm"), "{command}");
    assert!(
        !command.contains("--reserve-cpu") && !command.contains("service create"),
        "{command}"
    );
    assert!(
        !command.contains("/dev/null"),
        "an update the operator runs shows its errors: {command}"
    );
}

#[test]
fn the_update_join_runs_keeps_its_seat_reservation_and_stays_quiet_667() {
    let command = update_command(
        "depot-guard-mars",
        "--reserve-cpu 1 --reserve-memory 4GiB",
        AMD64,
        true,
        None,
    );
    assert!(
        command.contains("--reserve-cpu 1 --reserve-memory 4GiB --image"),
        "{command}"
    );
    assert!(command.contains("\"$g\" >/dev/null 2>&1"), "{command}");
}

#[test]
fn setup_creates_the_guard_secret_and_both_configs_once_from_the_managers_own_files_667() {
    let command = material_command("/srv/depot", "higara");
    assert!(
        command.contains("docker secret inspect depot-guard-token")
            && command.contains("docker secret create depot-guard-token"),
        "{command}"
    );
    assert!(
        command.contains("/srv/depot/state/guard.token")
            || command.contains("/d/state/guard.token"),
        "{command}"
    );
    assert!(
        command.contains("docker config inspect depot-ca")
            && command.contains("docker config create depot-ca"),
        "{command}"
    );
    assert!(command.contains("/d/tls/ca.crt"), "{command}");
    assert!(
        command.contains("docker config inspect depot-guard-config")
            && command.contains("docker config create depot-guard-config"),
        "{command}"
    );
    assert!(
        command.contains("url = \"https://higara:8787\""),
        "{command}"
    );
    assert!(
        command.contains("token_file = \"/run/secrets/depot-guard-token\""),
        "{command}"
    );
    assert!(
        command.contains("ca_file = \"/etc/depot/ca.pem\""),
        "{command}"
    );
    let inspect = command.find("docker secret inspect").unwrap();
    let create = command.find("docker secret create").unwrap();
    assert!(
        inspect < create,
        "the secret is only created when it is missing: {command}"
    );
}

#[test]
fn an_image_comes_from_the_flag_then_the_buses_architecture_then_the_single_image_667() {
    const SINGLE: &str = "registry:5000/depot-guard@sha256:cccc";
    let single = Some(SINGLE);
    assert_eq!(
        choose_image(Some(ARM64), &images(), single, Some(Arch::Amd64)).unwrap(),
        ARM64
    );
    assert_eq!(
        choose_image(None, &images(), single, Some(Arch::Arm64)).unwrap(),
        ARM64
    );
    assert_eq!(
        choose_image(None, &images(), single, Some(Arch::Amd64)).unwrap(),
        AMD64
    );
    assert_eq!(
        choose_image(None, &BTreeMap::new(), single, Some(Arch::Amd64)).unwrap(),
        SINGLE
    );
    let none = choose_image(None, &BTreeMap::new(), None, Some(Arch::Amd64)).unwrap_err();
    assert!(
        none.contains("--image") && none.contains("guard_images"),
        "{none}"
    );
    let unknown = choose_image(None, &images(), None, None).unwrap_err();
    assert!(unknown.contains("--image"), "{unknown}");
}

#[test]
fn an_image_that_is_not_a_plain_reference_is_refused_before_a_command_is_built_667() {
    assert!(choose_image(Some("img; touch /tmp/pwned"), &images(), None, None).is_err());
}

#[test]
fn setup_toml_lists_one_guard_image_per_architecture_pinned_by_digest_667() {
    let base = "address = \"10.0.0.1\"\ncoordinator_image = \"i\"\nbuild_root = \"/src\"\n";
    let ok = SetupSettings::parse(&format!(
        "{base}[guard_images]\namd64 = \"{AMD64}\"\narm64 = \"{ARM64}\"\n"
    ))
    .unwrap();
    assert_eq!(ok.guard_images, images());
    let unpinned = SetupSettings::parse(&format!(
        "{base}[guard_images]\namd64 = \"higara:5000/depot-guard:1\"\n"
    ))
    .unwrap_err();
    assert!(
        unpinned.contains("amd64") && unpinned.contains("digest"),
        "{unpinned}"
    );
    let odd =
        SetupSettings::parse(&format!("{base}[guard_images]\nriscv = \"{AMD64}\"\n")).unwrap_err();
    assert!(odd.contains("riscv"), "{odd}");
    assert!(SetupSettings::parse(base).unwrap().guard_images.is_empty());
}

#[test]
fn the_guard_image_runs_the_busfactory_binary_as_an_unprivileged_user_and_builds_for_one_architecture_667(
) {
    let file = std::fs::read_to_string(root("docker/depot-guard/Dockerfile")).unwrap();
    let copy = file.find("COPY .cargo").expect("COPY .cargo");
    let build = file
        .find("cargo build --release --locked -p busfactory")
        .expect("cargo build");
    assert!(copy < build);
    assert!(
        file.contains("ARG BASE=") && file.contains("ARG RUNTIME="),
        "{file}"
    );
    assert!(file.contains("/usr/local/bin/busfactory"));
    assert!(file.contains("USER 10001:10001"));
    assert!(!file.contains("ENTRYPOINT") && !file.contains("sleep infinity"));
}

fn recipe(args: &[&str]) -> (bool, String) {
    let out = Command::new("sh")
        .arg(root("tools/depot-guard-image.sh"))
        .args(args)
        .current_dir(root(""))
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

#[test]
fn the_recipe_builds_for_the_named_architecture_and_does_not_push_unless_asked_667() {
    let (ok, said) = recipe(&["--dry-run", "arm64", "higara:5000"]);
    assert!(ok, "{said}");
    assert!(said.contains("docker build --platform linux/arm64 -f docker/depot-guard/Dockerfile -t higara:5000/depot-guard:arm64 ."), "{said}");
    assert!(!said.contains("docker push"), "{said}");
    let (ok, said) = recipe(&["--dry-run", "--push", "amd64", "higara:5000"]);
    assert!(ok, "{said}");
    assert!(
        said.contains("docker push higara:5000/depot-guard:amd64"),
        "{said}"
    );
    assert!(
        said.contains("RepoDigests"),
        "the digest to approve is printed: {said}"
    );
}

#[test]
fn the_recipe_refuses_an_architecture_it_does_not_know_667() {
    let (ok, said) = recipe(&["--dry-run", "riscv", "higara:5000"]);
    assert!(!ok, "{said}");
    assert!(said.contains("amd64") && said.contains("arm64"), "{said}");
}

fn run_with_fake_docker(command: &str, missing: &str) -> (bool, String) {
    let dir = tempfile::tempdir().unwrap();
    let docker = dir.path().join("docker");
    std::fs::write(
        &docker,
        format!("#!/bin/sh\necho \"$*\" >> {log}\ncase \"$*\" in *\"{missing}\"*) exit 1;; *UpdateStatus.State*) echo completed started-1;; *UpdateStatus.StartedAt*) echo started-0;; \"service ls\"*) echo depot-registry; echo depot-guard-higara; echo depot-guard-mars;; esac\nexit 0\n", log = dir.path().join("calls").display()),
    )
    .unwrap();
    std::os::unix::fs::PermissionsExt::set_mode(
        &mut std::fs::metadata(&docker).unwrap().permissions(),
        0o755,
    );
    std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap()
    );
    let out = Command::new("sh")
        .args(["-c", command])
        .env("PATH", path)
        .output()
        .unwrap();
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap_or_default();
    (
        out.status.success(),
        format!(
            "{}{}\n{calls}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn guard_update_changes_nothing_when_the_secret_or_a_config_is_missing_667() {
    let command = busfactory_depot::guard::update_bus("mars", AMD64, None).unwrap();
    for (missing, name) in [
        ("secret inspect depot-guard-token", "depot-guard-token"),
        ("config inspect depot-ca", "depot-ca"),
        ("config inspect depot-guard-config", "depot-guard-config"),
    ] {
        let (ok, said) = run_with_fake_docker(&command, missing);
        assert!(!ok, "{said}");
        assert!(said.contains(name) && said.contains("setup"), "{said}");
        assert!(
            !said.contains("service update"),
            "the guard was touched: {said}"
        );
    }
    let (ok, said) = run_with_fake_docker(&command, "nothing-is-missing");
    assert!(ok, "{said}");
    assert!(said.contains("service update"), "{said}");
}

#[test]
fn a_guard_that_runs_the_card_probe_gets_root_the_engine_socket_and_the_probe_flags_658() {
    let command = update_command(
        "depot-guard-mars",
        "",
        AMD64,
        false,
        Some(("192.168.0.10:5000/depot-gpu@sha256:aa", 1)),
    );
    assert!(command.contains("--user 0 --image"), "{command}");
    assert!(
        command.contains("--mount-add type=bind,src=/var/run/docker.sock,dst=/var/run/docker.sock"),
        "{command}"
    );
    assert!(command.contains("--bus \\\"\\$BUS_ID\\\" --gpu-image 192.168.0.10:5000/depot-gpu@sha256:aa --gpu-expect 1'"), "{command}");
    let plain = update_command("depot-guard-mars", "", AMD64, false, None);
    assert!(
        !plain.contains("docker.sock")
            && !plain.contains("--gpu-image")
            && !plain.contains("--user"),
        "{plain}"
    );
    assert!(busfactory_depot::guard::update_bus("mars", AMD64, Some(("bad image;rm", 1))).is_err());
}

#[test]
fn guard_update_finds_the_guard_join_made_when_given_the_swarm_hostname_667() {
    let command = busfactory_depot::guard::update_bus("MARS", AMD64, None).unwrap();
    let (ok, said) = run_with_fake_docker(&command, "nothing-is-missing");
    assert!(ok, "{said}");
    let update = said
        .lines()
        .find(|l| l.starts_with("service update") && l.contains("--image"))
        .unwrap_or_default();
    assert!(
        update.ends_with(" depot-guard-mars"),
        "the update has to reach the service join made: {said}"
    );
    assert!(!said.contains("depot-guard-MARS"), "{said}");
}

#[test]
fn guard_update_says_so_and_touches_nothing_when_the_bus_has_no_guard_667() {
    let command = busfactory_depot::guard::update_bus("jupiter", AMD64, None).unwrap();
    let (ok, said) = run_with_fake_docker(&command, "nothing-is-missing");
    assert!(!ok, "{said}");
    assert!(
        said.contains("depot-guard-jupiter") && said.contains("join"),
        "{said}"
    );
    assert!(!said.contains("service update"), "{said}");
}
