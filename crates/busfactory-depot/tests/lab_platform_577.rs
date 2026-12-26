#![allow(clippy::disallowed_methods)]
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

fn lab_vars(env: &[(&str, &str)], print: &str) -> String {
    let lib = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/depot-lab/lib.sh");
    let mut command = Command::new("bash");
    command.arg("-c").arg(format!(". {lib}; {print}"));
    for name in [
        "DEPOT_LAB_PLATFORM",
        "DEPOT_LAB_PLATFORM_A",
        "DEPOT_LAB_PLATFORM_B",
    ] {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn both_buses_default_to_the_one_lab_platform() {
    let got = lab_vars(
        &[("DEPOT_LAB_PLATFORM", "linux/arm64")],
        "echo $PLATFORM_A $PLATFORM_B",
    );
    assert_eq!(got, "linux/arm64 linux/arm64");
}

#[test]
fn each_bus_can_take_its_own_platform() {
    let env = [
        ("DEPOT_LAB_PLATFORM_A", "linux/arm64"),
        ("DEPOT_LAB_PLATFORM_B", "linux/amd64"),
    ];
    assert_eq!(
        lab_vars(&env, "echo $PLATFORM_A $PLATFORM_B"),
        "linux/arm64 linux/amd64"
    );
}

#[test]
fn the_architecture_is_the_platform_without_the_os() {
    assert_eq!(
        lab_vars(&[], "arch_of linux/amd64; arch_of linux/arm64"),
        "amd64\narm64"
    );
}

#[test]
fn the_image_for_another_platform_has_its_own_tag() {
    let got = lab_vars(
        &[("DEPOT_LAB_ID", "t1")],
        "image_alias docker:29.10.1-dind linux/amd64",
    );
    assert_eq!(got, "bf-lab-t1/docker:amd64");
}

#[test]
fn pulling_another_architecture_gives_the_hosts_own_image_its_tag_back() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls");
    let docker = dir.path().join("docker");
    std::fs::write(
        &docker,
        format!(
            "#!/bin/sh\necho \"$@\" >>{log}\ncase \"$*\" in\n\"image inspect --format {{{{.Architecture}}}} img\") echo arm64;;\n\"image inspect --format {{{{.Id}}}} img\") echo sha256:original;;\n\"image inspect img\") ;;\n\"image inspect \"*) exit 1;;\nesac\n",
            log = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let lib = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/depot-lab/lib.sh");
    let out = Command::new("bash")
        .arg("-c")
        .arg(format!(". {lib}; local_image img linux/amd64"))
        .env("DEPOT_LAB_DOCKER", &docker)
        .env("DEPOT_LAB_ID", "t2")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    let pulled = calls
        .lines()
        .position(|l| l.starts_with("pull "))
        .expect("no pull");
    let restored = calls
        .lines()
        .position(|l| l == "tag sha256:original img")
        .expect("the original was not tagged back");
    assert!(restored > pulled, "{calls}");
    let _ = std::fs::remove_file("/tmp/bf-lab-t2.pulled");
}
