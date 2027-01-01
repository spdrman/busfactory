#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;

use busfactory_rigyard_wf::install::{self, PATCH, PIN};
use sha2::{Digest, Sha256};

const RY02_PATCH_SHA256: &str = "88fdd02c1cc447b7b9df1a3028b7bc25ce3a3249b0892cfc155b4b15cc88889b";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn the_patch_carried_here_is_the_file_written_for_the_pin_859() {
    let sha = format!("{:x}", Sha256::digest(PATCH.as_bytes()));
    assert_eq!(sha, RY02_PATCH_SHA256);
    assert_eq!(PIN, "709816c7d34da9d44b962ac74896719bfb0a7aa1");
    assert!(PATCH.contains("crates/wave-factory/src/machine/slot.rs"));
    assert!(PATCH.contains("WAVE_FACTORY_ADMIT"));
    assert!(!PATCH
        .lines()
        .any(|l| l.starts_with('+') && l.trim_start_matches('+').trim_start().starts_with("//")));
}

#[test]
fn another_commit_is_refused_before_anything_is_built_or_written_859() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "--quiet"]);
    fs::write(source.join("README"), "not wave factory\n").unwrap();
    git(&source, &["add", "--all"]);
    git(&source, &["commit", "--quiet", "-m", "one"]);
    let head = git(&source, &["rev-parse", "HEAD"]);
    let bin = dir.path().join("bin/wave-factory");
    let target = dir.path().join("target");
    let state = dir.path().join("state");
    let error = install::install(&source, &bin, &target, &state).unwrap_err();
    assert!(
        error.contains(&head) && error.contains(PIN) && error.contains("refus"),
        "{error}"
    );
    assert!(!bin.exists() && !target.exists() && !state.exists());
}

#[test]
fn a_folder_that_is_no_checkout_is_refused_859() {
    let dir = tempfile::tempdir().unwrap();
    let error = install::install(
        dir.path(),
        &dir.path().join("bin/wave-factory"),
        &dir.path().join("target"),
        &dir.path().join("state"),
    )
    .unwrap_err();
    assert!(error.contains("refus"), "{error}");
}

#[test]
fn uninstall_with_nothing_installed_says_so_and_changes_nothing_859() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    assert!(install::record(&state).is_none());
    let error = install::uninstall(&state).unwrap_err();
    assert!(error.contains("nothing is installed"), "{error}");
    assert!(!state.exists());
}
