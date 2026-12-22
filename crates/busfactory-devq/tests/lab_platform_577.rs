#![cfg(unix)]

use std::process::Command;

fn lab_vars(env: &[(&str, &str)], print: &str) -> String {
    let lib = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/devq-lab/lib.sh");
    let mut command = Command::new("bash");
    command.arg("-c").arg(format!(". {lib}; {print}"));
    for name in ["DEVQ_LAB_PLATFORM", "DEVQ_LAB_PLATFORM_A", "DEVQ_LAB_PLATFORM_B"] {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn both_nodes_default_to_the_one_lab_platform() {
    let got = lab_vars(&[("DEVQ_LAB_PLATFORM", "linux/arm64")], "echo $PLATFORM_A $PLATFORM_B");
    assert_eq!(got, "linux/arm64 linux/arm64");
}

#[test]
fn each_node_can_take_its_own_platform() {
    let env = [("DEVQ_LAB_PLATFORM_A", "linux/arm64"), ("DEVQ_LAB_PLATFORM_B", "linux/amd64")];
    assert_eq!(lab_vars(&env, "echo $PLATFORM_A $PLATFORM_B"), "linux/arm64 linux/amd64");
}

#[test]
fn the_architecture_is_the_platform_without_the_os() {
    assert_eq!(lab_vars(&[], "arch_of linux/amd64; arch_of linux/arm64"), "amd64\narm64");
}

#[test]
fn a_node_whose_platform_matches_the_local_image_uses_the_image_as_it_is() {
    let got = lab_vars(&[], "dk() { echo arm64; }; arch_matches() { [ \"$(dk image inspect --format x \"$1\")\" = \"$(arch_of \"$2\")\" ]; }; arch_matches img linux/arm64 && echo same");
    assert_eq!(got, "same");
}

#[test]
fn the_image_for_another_platform_has_its_own_tag() {
    let got = lab_vars(&[("DEVQ_LAB_ID", "t1")], "image_alias docker:29.10.1-dind linux/amd64");
    assert_eq!(got, "bf-lab-t1/docker:amd64");
}
