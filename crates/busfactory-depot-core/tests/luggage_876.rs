#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;

use busfactory_depot_core::luggage::{pack, PackOptions, Packed};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn packed_repo_with_npmrc(npmrc: &str) -> Packed {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("package.json"), "{}\n").unwrap();
    fs::write(repo.join(".npmrc"), npmrc).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "first"]);
    pack(
        &repo,
        &tmp.path().join("a.tar.zst"),
        &PackOptions::default(),
    )
    .unwrap()
}

fn has(packed: &Packed, path: &str) -> bool {
    packed.manifest.entries.iter().any(|e| e.path == path)
}

const REFERENCES_ONLY: &str = "@acme:registry=https://npm.acme.example/\n//npm.acme.example/:_authToken=${PV_NPM_TOKEN?}\nregistry=https://registry.npmjs.org/\n";

#[test]
fn a_tracked_npmrc_that_only_names_environment_variables_arrives_876() {
    let packed = packed_repo_with_npmrc(REFERENCES_ONLY);
    assert!(has(&packed, ".npmrc"), "{:?}", packed.excluded);
    assert!(packed.excluded.is_empty(), "{:?}", packed.excluded);
}

#[test]
fn a_plain_reference_without_the_question_mark_arrives_too_876() {
    let packed = packed_repo_with_npmrc("//npm.acme.example/:_authToken=${TOKEN}\n");
    assert!(has(&packed, ".npmrc"), "{:?}", packed.excluded);
}

#[test]
fn a_real_token_in_an_npmrc_is_still_left_out_876() {
    let packed = packed_repo_with_npmrc("//npm.acme.example/:_authToken=npm_abcdef0123456789\n");
    assert!(!has(&packed, ".npmrc"));
    assert_eq!(packed.excluded, [".npmrc"]);
}

#[test]
fn one_literal_token_among_references_leaves_the_whole_file_out_876() {
    let packed = packed_repo_with_npmrc(
        "//a.example/:_authToken=${A_TOKEN}\n//b.example/:_authToken=npm_abcdef0123456789\n",
    );
    assert!(!has(&packed, ".npmrc"));
}

#[test]
fn a_reference_stuck_to_a_literal_is_still_a_literal_876() {
    let packed = packed_repo_with_npmrc("//a.example/:_authToken=abc${A_TOKEN}\n");
    assert!(!has(&packed, ".npmrc"));
}

#[test]
fn a_password_or_basic_auth_value_must_be_a_reference_too_876() {
    for line in [
        "//a.example/:_password=aHVudGVyMg==\n",
        "//a.example/:_auth=dXNlcjpwYXNz\n",
        "registry=https://user:pass@a.example/\n",
    ] {
        let packed = packed_repo_with_npmrc(line);
        assert!(!has(&packed, ".npmrc"), "{line}");
    }
}

#[test]
fn other_secret_files_are_not_opened_up_by_the_npmrc_rule_876() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join(".env"), "TOKEN=${TOKEN}\n").unwrap();
    fs::write(repo.join(".netrc"), "password ${PASSWORD}\n").unwrap();
    fs::write(repo.join("key.pem"), "${KEY}\n").unwrap();
    git(&repo, &["add", "-A", "-f"]);
    git(&repo, &["commit", "-qm", "first"]);
    let packed = pack(
        &repo,
        &tmp.path().join("a.tar.zst"),
        &PackOptions::default(),
    )
    .unwrap();
    assert!(
        packed.manifest.entries.is_empty(),
        "{:?}",
        packed.manifest.entries
    );
}

#[test]
fn a_plain_directory_with_three_files_arrives_with_three_876() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    fs::create_dir_all(tree.join("sub")).unwrap();
    for name in ["a", "b", "sub/c"] {
        fs::write(tree.join(name), name).unwrap();
    }
    let packed = pack(
        &tree,
        &tmp.path().join("a.tar.zst"),
        &PackOptions::default(),
    )
    .unwrap();
    assert_eq!(packed.manifest.entries.len(), 3);
}
