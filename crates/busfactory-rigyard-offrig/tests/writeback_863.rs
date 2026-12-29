mod lab863;

use std::fs;
use std::path::Path;

use busfactory_rigyard_offrig::dispatch::Error;
use busfactory_rigyard_trust::Refusal;
use lab863::*;

fn put(root: &Path, path: &str, text: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, text).unwrap();
}

fn mtime(path: &Path) -> std::time::SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

fn lab() -> Lab {
    Lab::new(&[("rig-a", Mode::Far, "m1")], 8)
}

fn entries(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|item| item.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

#[test]
fn a_same_size_edit_inside_one_timestamp_tick_is_written_back_by_digest_863() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    put(&lab.root, "b.txt", "untouched\n");
    let job = lab.job(
        41,
        "rig-a",
        &["edit-keep", "TOKEN-TICK", "50", "a.txt", "BBBB\n"],
    );
    let admitted = lab.admit(&job);
    let attempt = uid(4101);
    assert_eq!(lab.run(&admitted, attempt), 0);
    let staged_file = lab
        .dir
        .join("work")
        .join(attempt.to_string())
        .join("stage")
        .join("a.txt");
    assert_eq!(fs::read_to_string(&staged_file).unwrap(), "BBBB\n");
    assert_eq!(
        fs::metadata(&staged_file).unwrap().len(),
        "AAAA\n".len() as u64
    );

    let applied = lab
        .adapter
        .write_back(&lab.redactor, attempt, &lab.root)
        .unwrap();
    println!(
        "APPLIED|written={:?} skipped={:?}",
        applied.written, applied.skipped
    );
    assert_eq!(applied.written, ["a.txt"]);
    assert_eq!(
        fs::read_to_string(lab.root.join("a.txt")).unwrap(),
        "BBBB\n"
    );
    assert_eq!(
        fs::read_to_string(lab.root.join("b.txt")).unwrap(),
        "untouched\n"
    );
}

#[test]
fn a_file_that_only_changed_its_timestamp_is_not_written_back_863() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    let before = mtime(&lab.root.join("a.txt"));
    let job = lab.job(42, "rig-a", &["touch-only", "TOKEN-TOUCH", "50", "a.txt"]);
    let admitted = lab.admit(&job);
    let attempt = uid(4201);
    assert_eq!(lab.run(&admitted, attempt), 0);

    let applied = lab
        .adapter
        .write_back(&lab.redactor, attempt, &lab.root)
        .unwrap();
    assert!(applied.written.is_empty(), "{:?}", applied.written);
    assert_eq!(mtime(&lab.root.join("a.txt")), before);
}

#[test]
fn a_deny_listed_path_written_by_the_rig_is_refused_and_nothing_is_applied_862() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    for (at, path) in [".git/hooks/pre-commit", ".env", ".ssh/authorized_keys"]
        .into_iter()
        .enumerate()
    {
        let n = 50 + at as u128;
        let job = lab.job(
            n,
            "rig-a",
            &["plant", "TOKEN-DENY", "50", path, "#!/bin/sh\n"],
        );
        let admitted = lab.admit(&job);
        let attempt = uid(n * 100 + 1);
        assert_eq!(lab.run(&admitted, attempt), 0);
        match lab.adapter.write_back(&lab.redactor, attempt, &lab.root) {
            Err(Error::Trust(Refusal::DeniedPath(refused))) => assert_eq!(refused, path),
            other => panic!("{path}: {:?}", other.map(|applied| applied.written)),
        }
        assert!(!lab.root.join(path).exists(), "{path} was written");
    }
    assert_eq!(entries(&lab.root), ["a.txt"]);
}

#[test]
fn a_symlink_that_leaves_the_worktree_and_comes_from_the_rig_is_refused_862() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    for (at, target) in ["/etc/passwd", "../../outside"].into_iter().enumerate() {
        let n = 60 + at as u128;
        let job = lab.job(
            n,
            "rig-a",
            &["plant-link", "TOKEN-LINK", "50", "escape", target],
        );
        let admitted = lab.admit(&job);
        let attempt = uid(n * 100 + 1);
        assert_eq!(lab.run(&admitted, attempt), 0);
        match lab.adapter.write_back(&lab.redactor, attempt, &lab.root) {
            Err(Error::Trust(Refusal::SymlinkEscape(refused))) => assert_eq!(refused, "escape"),
            other => panic!("{target}: {:?}", other.map(|applied| applied.written)),
        }
        assert!(fs::symlink_metadata(lab.root.join("escape")).is_err());
    }
    assert_eq!(entries(&lab.root), ["a.txt"]);
}

#[test]
fn an_offrig_staging_leftover_in_the_staged_directory_is_not_written_back_861() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    let job = lab.job(70, "rig-a", &["leave-stage", "TOKEN-LEFT", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(7001);
    assert_eq!(lab.run(&admitted, attempt), 0);

    let applied = lab
        .adapter
        .write_back(&lab.redactor, attempt, &lab.root)
        .unwrap();
    assert!(applied.written.is_empty(), "{:?}", applied.written);
    assert_eq!(entries(&lab.root), ["a.txt"]);
}

#[test]
fn a_client_killed_in_write_back_is_never_written_back_861() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    let job = lab.job(71, "rig-a", &["die-writeback", "TOKEN-DIED", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(7101);
    let _ = lab.run(&admitted, attempt);

    match lab.adapter.write_back(&lab.redactor, attempt, &lab.root) {
        Err(Error::NotSettled(_)) => {}
        other => panic!("{:?}", other.map(|applied| applied.written)),
    }
    assert_eq!(entries(&lab.root), ["a.txt"]);
}
