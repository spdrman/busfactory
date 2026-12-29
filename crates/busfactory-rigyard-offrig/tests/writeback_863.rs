mod lab863;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use busfactory_rigyard_offrig::dispatch::Error;
use busfactory_rigyard_trust::Refusal;
use lab863::*;
use uuid::Uuid;

fn put(root: &Path, path: &str, text: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, text).unwrap();
}

fn lab() -> Lab {
    Lab::new(&[("rig-a", Mode::Far, "m1")], 8)
}

fn staged(lab: &Lab, attempt: Uuid) -> PathBuf {
    lab.dir.join("work").join(attempt.to_string()).join("stage")
}

fn ran(lab: &mut Lab, n: u128) -> Uuid {
    let job = lab.job(n, "rig-a", &["ok", "TOKEN-PLAIN", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(n * 100 + 1);
    assert_eq!(lab.run(&admitted, attempt), 0);
    attempt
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
    let file = lab.root.join("a.txt");
    let modified = || fs::metadata(&file).unwrap().modified().unwrap();
    let before = modified();
    let job = lab.job(42, "rig-a", &["touch-only", "TOKEN-TOUCH", "50", "a.txt"]);
    let admitted = lab.admit(&job);
    let attempt = uid(4201);
    assert_eq!(lab.run(&admitted, attempt), 0);

    let applied = lab
        .adapter
        .write_back(&lab.redactor, attempt, &lab.root)
        .unwrap();
    assert!(applied.written.is_empty(), "{:?}", applied.written);
    assert_eq!(modified(), before);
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

#[test]
fn a_file_the_user_edited_during_the_run_and_the_rig_changed_too_is_a_conflict_with_both_kept_862()
{
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    let attempt = ran(&mut lab, 80);
    fs::write(staged(&lab, attempt).join("a.txt"), "remote\n").unwrap();
    fs::write(lab.root.join("a.txt"), "user\n").unwrap();
    match lab.adapter.write_back(&lab.redactor, attempt, &lab.root) {
        Err(Error::Trust(Refusal::Conflict { paths, preserved })) => {
            assert_eq!(paths, ["a.txt"]);
            assert_eq!(
                fs::read_to_string(preserved.join("a.txt.local")).unwrap(),
                "user\n"
            );
            assert_eq!(
                fs::read_to_string(preserved.join("a.txt.remote")).unwrap(),
                "remote\n"
            );
        }
        other => panic!("{:?}", other.map(|applied| applied.written)),
    }
    assert_eq!(
        fs::read_to_string(lab.root.join("a.txt")).unwrap(),
        "user\n"
    );
}

#[test]
fn a_user_edit_the_rig_did_not_touch_is_kept_while_the_rig_edit_lands_862() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    put(&lab.root, "b.txt", "BBBB\n");
    let attempt = ran(&mut lab, 81);
    fs::write(staged(&lab, attempt).join("a.txt"), "remote\n").unwrap();
    fs::write(lab.root.join("b.txt"), "user\n").unwrap();
    let applied = lab
        .adapter
        .write_back(&lab.redactor, attempt, &lab.root)
        .unwrap();
    assert_eq!(applied.written, ["a.txt"]);
    assert!(applied.deleted.is_empty(), "{:?}", applied.deleted);
    assert_eq!(
        fs::read_to_string(lab.root.join("a.txt")).unwrap(),
        "remote\n"
    );
    assert_eq!(
        fs::read_to_string(lab.root.join("b.txt")).unwrap(),
        "user\n"
    );
}

#[test]
fn a_delete_a_rename_and_a_mode_change_on_the_rig_come_back_863() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    put(&lab.root, "b.txt", "BBBB\n");
    put(&lab.root, "c.txt", "CCCC\n");
    put(&lab.root, "run.sh", "#!/bin/sh\n");
    fs::set_permissions(lab.root.join("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
    let attempt = ran(&mut lab, 82);
    let stage = staged(&lab, attempt);
    fs::remove_file(stage.join("b.txt")).unwrap();
    fs::rename(stage.join("c.txt"), stage.join("d.txt")).unwrap();
    fs::set_permissions(stage.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let applied = lab
        .adapter
        .write_back(&lab.redactor, attempt, &lab.root)
        .unwrap();
    let mut deleted = applied.deleted.clone();
    deleted.sort();
    let mut written = applied.written.clone();
    written.sort();
    assert_eq!(deleted, ["b.txt", "c.txt"]);
    assert_eq!(written, ["d.txt", "run.sh"]);
    assert_eq!(entries(&lab.root), ["a.txt", "d.txt", "run.sh"]);
    assert_eq!(
        fs::read_to_string(lab.root.join("d.txt")).unwrap(),
        "CCCC\n"
    );
    let mode = fs::metadata(lab.root.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_ne!(
        mode & 0o111,
        0,
        "run.sh lost its executable bit, mode {mode:o}"
    );
}

#[test]
fn a_file_over_the_size_limit_in_the_staged_copy_stops_the_write_back_863() {
    let mut lab = lab();
    put(&lab.root, "a.txt", "AAAA\n");
    let attempt = ran(&mut lab, 83);
    fs::write(staged(&lab, attempt).join("a.txt"), "remote\n").unwrap();
    fs::write(staged(&lab, attempt).join("big.bin"), vec![7u8; 65]).unwrap();
    lab.adapter.policy.max_file_bytes = 64;
    match lab.adapter.write_back(&lab.redactor, attempt, &lab.root) {
        Err(Error::Trust(Refusal::TooLarge(path))) => assert_eq!(path, "big.bin"),
        other => panic!("{:?}", other.map(|applied| applied.written)),
    }
    assert_eq!(entries(&lab.root), ["a.txt"]);
    assert_eq!(
        fs::read_to_string(lab.root.join("a.txt")).unwrap(),
        "AAAA\n"
    );
}
