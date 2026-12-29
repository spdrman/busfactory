mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use busfactory_rigyard_verify::facts::{gate_policy, read, required_steps, toolchain_here};
use common::toolchain;

const OWN: &str = "[project]\nname = \"x\"\n[[gate.a]]\nname = \"tests\"\nrun = \"cargo test\"\n[[gate.a]]\nname = \"lint\"\nrun = \"cargo clippy\"\n[[gate.b]]\nname = \"speed\"\nrun = \"cargo bench\"\n";

const MAIN: &str = "[project]\nname = \"x\"\n[[gate.a]]\nname = \"tests\"\nrun = \"cargo test\"\n[[gate.a]]\nname = \"audit\"\nrun = \"cargo audit\"\n[[gate.a]]\nname = \"renamed lint\"\nrun = \"cargo clippy\"\n";

fn names(list: Vec<String>) -> Vec<&'static str> {
    list.into_iter()
        .map(|s| &*Box::leak(s.into_boxed_str()))
        .collect()
}

#[test]
fn part_a_runs_the_factorys_own_steps_first_then_the_gates_864() {
    let steps = required_steps(OWN, None, "a").unwrap();
    assert_eq!(names(steps), ["known reds", "notes", "tests", "lint"]);
}

#[test]
fn part_b_has_only_the_gates_steps_864() {
    let steps = required_steps(OWN, None, "b").unwrap();
    assert_eq!(names(steps), ["speed"]);
}

#[test]
fn steps_that_mains_gate_has_and_this_one_lacks_still_count_as_wave_factory_runs_them_864() {
    let steps = required_steps(OWN, Some(MAIN), "a").unwrap();
    assert_eq!(
        names(steps),
        ["known reds", "notes", "tests", "lint", "audit (as on main)"]
    );
}

#[test]
fn a_part_that_does_not_exist_is_refused_864() {
    assert!(required_steps(OWN, None, "c").is_err());
}

#[test]
fn the_policy_changes_with_a_step_command_and_with_mains_gate_but_not_with_other_keys_864() {
    let base = gate_policy(OWN, None).unwrap();
    assert_eq!(base, gate_policy(OWN, None).unwrap());
    let command = OWN.replace("cargo clippy", "cargo clippy -D warnings");
    assert_ne!(base, gate_policy(&command, None).unwrap());
    assert_ne!(base, gate_policy(OWN, Some(MAIN)).unwrap());
    let other = format!("{OWN}[areas.core]\npaths = [\"src/\"]\n");
    assert_eq!(base, gate_policy(&other, None).unwrap());
    let spaced = OWN.replace("name = \"tests\"", "name   =   \"tests\"");
    assert_eq!(base, gate_policy(&spaced, None).unwrap());
}

#[test]
fn the_toolchain_is_named_by_the_compiler_that_answers_864() {
    let here = toolchain_here();
    assert_eq!(here.name, "rustc");
    assert!(here.channel.as_deref().is_some_and(|c| c.contains('.')));
    assert_eq!(here, toolchain_here());
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "--quiet", "-b", "main"]);
    fs::write(root.join("wave-factory.toml"), OWN).unwrap();
    fs::write(root.join("a.txt"), "one\n").unwrap();
    git(root, &["add", "--all"]);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "start",
        ],
    );
    dir
}

#[test]
fn the_input_is_the_committed_tree_so_a_new_message_keeps_it_and_a_new_file_changes_it_864() {
    let dir = repo();
    let root = dir.path();
    let first = read(root, "a", toolchain()).unwrap();
    assert!(first.clean);
    assert_eq!(first.commit, git(root, &["rev-parse", "HEAD"]));
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--amend",
            "-m",
            "other words",
        ],
    );
    let amended = read(root, "a", toolchain()).unwrap();
    assert_ne!(amended.commit, first.commit);
    assert_eq!(amended.input, first.input);
    fs::write(root.join("a.txt"), "two\n").unwrap();
    git(root, &["add", "--all"]);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "change",
        ],
    );
    let changed = read(root, "a", toolchain()).unwrap();
    assert_ne!(changed.input, first.input);
}

#[test]
fn a_modified_or_new_file_makes_the_worktree_unclean_864() {
    let dir = repo();
    let root = dir.path();
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    assert!(!read(root, "a", toolchain()).unwrap().clean);
    git(root, &["checkout", "--quiet", "--", "a.txt"]);
    assert!(read(root, "a", toolchain()).unwrap().clean);
    fs::write(root.join("new.txt"), "x\n").unwrap();
    assert!(!read(root, "a", toolchain()).unwrap().clean);
}

#[test]
fn a_worktree_of_the_project_reads_mains_gate_from_the_main_checkout_864() {
    let dir = repo();
    let root = dir.path();
    fs::write(root.join("wave-factory.toml"), MAIN).unwrap();
    git(root, &["add", "--all"]);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "main gate",
        ],
    );
    let lane = root.join("lane-1");
    git(
        root,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "lane-1",
            lane.to_str().unwrap(),
            "HEAD~1",
        ],
    );
    let facts = read(&lane, "a", toolchain()).unwrap();
    assert_eq!(
        names(facts.steps),
        ["known reds", "notes", "tests", "lint", "audit (as on main)"]
    );
}
