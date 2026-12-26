#![allow(clippy::disallowed_methods)]
//! #415: a luggage is the worktree the client is in, as it is on disk now, and nothing else.

#![cfg(unix)]

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use busfactory_depot_core::luggage::{pack, unpack, EntryKind, LuggageLimits, PackOptions, Packed};
use busfactory_depot_core::ErrorCode;
use tempfile::TempDir;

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
        ])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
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

fn put(dir: &Path, path: &str, content: &str) {
    let full = dir.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

/// A temp directory holding `repo`, with one commit.
fn fixture() -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    put(&repo, ".gitignore", "target/\nsecret.txt\n*.log\n");
    put(&repo, "src/lib.rs", "committed\n");
    put(&repo, "src/gone.rs", "to be deleted\n");
    put(&repo, "tools/run.sh", "#!/bin/sh\n");
    fs::set_permissions(repo.join("tools/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "first"]);
    (tmp, repo)
}

fn paths(packed: &Packed) -> Vec<&str> {
    packed
        .manifest
        .entries
        .iter()
        .map(|e| e.path.as_str())
        .collect()
}

/// Packs `root` and extracts the result into `<tmp>/<name>`, as a bus would receive it.
fn round_trip(tmp: &TempDir, root: &Path, name: &str) -> (Packed, PathBuf) {
    let archive = tmp.path().join(format!("{name}.tar.zst"));
    let packed = pack(root, &archive, &PackOptions::default()).expect("pack");
    let dest = tmp.path().join(name);
    let digest = packed.manifest.digest();
    unpack(
        &archive,
        &packed.manifest,
        &digest,
        Some(&dest),
        &LuggageLimits::default(),
    )
    .expect("unpack");
    (packed, dest)
}

fn read(dir: &Path, path: &str) -> String {
    fs::read_to_string(dir.join(path)).unwrap()
}

#[test]
fn the_bus_gets_the_tree_as_it_is_on_disk() {
    let (tmp, repo) = fixture();
    put(&repo, "src/lib.rs", "modified, not committed\n");
    fs::remove_file(repo.join("src/gone.rs")).unwrap();
    put(&repo, "src/new.rs", "untracked\n");
    put(&repo, "target/debug/out", "build output");
    put(&repo, "build.log", "ignored");
    put(&repo, "forced.log", "ignored but tracked");
    git(&repo, &["add", "-f", "forced.log"]);
    symlink("src/lib.rs", repo.join("lib-link")).unwrap();

    let (packed, dest) = round_trip(&tmp, &repo, "out");

    assert_eq!(
        paths(&packed),
        [
            ".gitignore",
            "forced.log",
            "lib-link",
            "src/lib.rs",
            "src/new.rs",
            "tools/run.sh"
        ]
    );
    assert_eq!(read(&dest, "src/lib.rs"), "modified, not committed\n");
    assert_eq!(read(&dest, "src/new.rs"), "untracked\n");
    assert!(!dest.join("src/gone.rs").exists());
    assert!(!dest.join(".git").exists());
    assert_eq!(
        fs::read_link(dest.join("lib-link")).unwrap(),
        Path::new("src/lib.rs")
    );
    assert_ne!(
        fs::metadata(dest.join("tools/run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    assert_eq!(
        fs::metadata(dest.join("src/lib.rs"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
}

#[test]
fn secrets_stay_home_whether_git_ignores_them_or_not() {
    let (tmp, repo) = fixture();
    put(&repo, "secret.txt", "ignored by git");
    put(&repo, ".env", "TOKEN=1");
    put(&repo, "app/.ENV.local", "TOKEN=2");
    put(&repo, ".env.example", "TOKEN=");
    put(&repo, "deploy/id_ed25519", "key");
    put(&repo, ".aws/credentials", "key");
    put(&repo, "tracked.pem", "committed by mistake");
    git(&repo, &["add", "-f", "tracked.pem"]);

    let (packed, dest) = round_trip(&tmp, &repo, "out");

    assert!(dest.join(".env.example").exists());
    for secret in [
        "secret.txt",
        ".env",
        "app/.ENV.local",
        "deploy/id_ed25519",
        ".aws/credentials",
        "tracked.pem",
    ] {
        assert!(!dest.join(secret).exists(), "{secret} was sent");
    }
    // What a pattern removed is reported; what git ignores is not part of the tree at all.
    assert_eq!(
        packed.excluded,
        [
            ".aws/credentials",
            ".env",
            "app/.ENV.local",
            "deploy/id_ed25519",
            "tracked.pem"
        ]
    );
}

#[test]
fn configured_exclusions_are_added_and_can_bring_a_file_back() {
    let (tmp, repo) = fixture();
    put(&repo, "notes/private.md", "x");
    put(&repo, "testdata/fixture.pem", "not a secret");
    let exclude = ["notes/".to_string(), "!testdata/fixture.pem".to_string()];
    let options = PackOptions {
        exclude: &exclude,
        ..Default::default()
    };

    let packed = pack(&repo, &tmp.path().join("a"), &options).unwrap();

    assert!(paths(&packed).contains(&"testdata/fixture.pem"));
    assert!(!paths(&packed).contains(&"notes/private.md"));
}

#[test]
fn a_linked_worktree_sends_its_own_files_not_the_main_checkout() {
    let (tmp, repo) = fixture();
    let linked = tmp.path().join("linked");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            linked.to_str().unwrap(),
        ],
    );
    put(&linked, "src/lib.rs", "from the linked worktree\n");
    put(&linked, "only-linked.rs", "x");
    put(&repo, "src/lib.rs", "from the main checkout\n");
    put(&repo, "only-main.rs", "x");

    // Two drivers submitting at the same moment.
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| round_trip(&tmp, &linked, "a"));
        let b = s.spawn(|| round_trip(&tmp, &repo, "b"));
        (a.join().unwrap(), b.join().unwrap())
    });

    assert_eq!(read(&a.1, "src/lib.rs"), "from the linked worktree\n");
    assert!(a.1.join("only-linked.rs").exists() && !a.1.join("only-main.rs").exists());
    assert!(
        !a.1.join(".git").exists(),
        "a linked worktree's .git is a file; it must not be sent"
    );
    assert_eq!(read(&b.1, "src/lib.rs"), "from the main checkout\n");
    assert!(b.1.join("only-main.rs").exists() && !b.1.join("only-linked.rs").exists());
    assert_ne!(a.0.manifest.digest(), b.0.manifest.digest());
}

#[test]
fn a_worktree_nested_inside_the_checkout_is_not_swept_up() {
    let (tmp, repo) = fixture();
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "nested", "wt/nested"],
    );
    put(&repo, "wt/nested/theirs.rs", "x");

    let packed = pack(&repo, &tmp.path().join("a"), &PackOptions::default()).unwrap();

    assert!(
        paths(&packed).iter().all(|p| !p.starts_with("wt/")),
        "{:?}",
        paths(&packed)
    );
    assert_eq!(packed.excluded, ["wt/nested/"]);
}

#[test]
fn a_checked_out_submodule_is_part_of_the_tree() {
    let (tmp, repo) = fixture();
    let (_lib_tmp, lib) = fixture();
    git(
        &repo,
        &[
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "vendor/lib",
        ],
    );
    put(&repo, "vendor/lib/src/lib.rs", "edited in the submodule\n");

    let (_, dest) = round_trip(&tmp, &repo, "out");

    assert_eq!(
        read(&dest, "vendor/lib/src/lib.rs"),
        "edited in the submodule\n"
    );
    assert!(!dest.join("vendor/lib/.git").exists());
}

#[test]
fn git_variables_from_a_hook_do_not_redirect_the_listing() {
    // Set for a child process, so this does not race the other tests' environment.
    const CHILD: &str = "LUGGAGE_415_CHILD";
    if let Ok(root) = std::env::var(CHILD) {
        let tmp = tempfile::tempdir().unwrap();
        let packed = pack(
            Path::new(&root),
            &tmp.path().join("a"),
            &PackOptions::default(),
        )
        .unwrap();
        assert!(paths(&packed).contains(&"mine.rs"));
        assert!(!paths(&packed).contains(&"theirs.rs"));
        return;
    }
    let (_a, mine) = fixture();
    let (_b, theirs) = fixture();
    put(&mine, "mine.rs", "x");
    put(&theirs, "theirs.rs", "x");
    git(&theirs, &["add", "theirs.rs"]);
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "git_variables_from_a_hook_do_not_redirect_the_listing",
        ])
        .env(CHILD, &mine)
        .env("GIT_DIR", theirs.join(".git"))
        .env("GIT_WORK_TREE", &theirs)
        .env("GIT_INDEX_FILE", theirs.join(".git/index"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_tracked_directory_swapped_for_a_link_does_not_read_through_it() {
    let (tmp, repo) = fixture();
    let outside = tmp.path().join("outside");
    put(&outside, "lib.rs", "outside the workspace");
    put(&outside, "gone.rs", "outside the workspace");
    fs::remove_dir_all(repo.join("src")).unwrap();
    // A link to a sibling inside the tree, and the index still lists `src/lib.rs`.
    put(&repo, "moved/lib.rs", "inside");
    symlink("moved", repo.join("src")).unwrap();

    let (packed, _) = round_trip(&tmp, &repo, "out");
    assert!(paths(&packed).contains(&"src") && !paths(&packed).contains(&"src/lib.rs"));

    fs::remove_file(repo.join("src")).unwrap();
    symlink(&outside, repo.join("src")).unwrap();
    let error = pack(&repo, &tmp.path().join("b"), &PackOptions::default()).unwrap_err();
    assert_eq!(error.code, ErrorCode::LuggageInvalid, "{error}");
}

#[test]
fn links_that_leave_the_workspace_are_refused_at_packing() {
    for target in ["/etc/passwd", "../outside", "src/../../outside"] {
        let (tmp, repo) = fixture();
        symlink(target, repo.join("escape")).unwrap();
        let archive = tmp.path().join("a");
        let error = pack(&repo, &archive, &PackOptions::default()).unwrap_err();
        assert_eq!(error.code, ErrorCode::LuggageInvalid, "{target}");
        assert!(error.message.contains("escape"), "{error}");
        assert!(!archive.exists());
    }
}

#[test]
fn a_special_file_is_refused() {
    let (tmp, repo) = fixture();
    fs::remove_file(repo.join("src/lib.rs")).unwrap();
    assert!(Command::new("mkfifo")
        .arg(repo.join("src/lib.rs"))
        .status()
        .unwrap()
        .success());
    let error = pack(&repo, &tmp.path().join("a"), &PackOptions::default()).unwrap_err();
    assert_eq!(error.code, ErrorCode::LuggageInvalid);
    assert!(error.message.contains("special file"), "{error}");
}

#[test]
fn an_edit_during_packing_is_noticed() {
    let (tmp, repo) = fixture();
    let archive = tmp.path().join("a");

    // Edited once, after the file went in: the second try gets the new content.
    let seen = Cell::new(0);
    let once = |path: &str| {
        if path == "src/lib.rs" && seen.replace(seen.get() + 1) == 0 {
            put(&repo, "src/lib.rs", "edited while packing, longer\n");
        }
    };
    let packed = pack(
        &repo,
        &archive,
        &PackOptions {
            progress: Some(&once),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(seen.get(), 2);
    let dest = tmp.path().join("out");
    unpack(
        &archive,
        &packed.manifest,
        &packed.manifest.digest(),
        Some(&dest),
        &LuggageLimits::default(),
    )
    .unwrap();
    assert_eq!(read(&dest, "src/lib.rs"), "edited while packing, longer\n");

    // Edited every time: it gives up and leaves nothing.
    let tries = Cell::new(0);
    let always = |path: &str| {
        if path == "src/lib.rs" {
            tries.set(tries.get() + 1);
            put(&repo, &format!("new-{}.rs", tries.get()), "x");
        }
    };
    let archive = tmp.path().join("b");
    let error = pack(
        &repo,
        &archive,
        &PackOptions {
            progress: Some(&always),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::LuggageChanged);
    assert!(error.retryable);
    assert_eq!(tries.get(), 3);
    assert!(!archive.exists());
}

#[test]
fn the_same_content_gives_the_same_luggage() {
    let (tmp, repo) = fixture();
    let linked = tmp.path().join("linked");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "same",
            linked.to_str().unwrap(),
        ],
    );
    let a = pack(&repo, &tmp.path().join("a"), &PackOptions::default()).unwrap();
    // Another directory, other timestamps.
    let b = pack(&linked, &tmp.path().join("b"), &PackOptions::default()).unwrap();
    assert_eq!(a.manifest.digest(), b.manifest.digest());
    assert_eq!(
        fs::read(tmp.path().join("a")).unwrap(),
        fs::read(tmp.path().join("b")).unwrap()
    );

    put(&linked, "src/lib.rs", "different\n");
    let c = pack(&linked, &tmp.path().join("c"), &PackOptions::default()).unwrap();
    assert_ne!(a.manifest.digest(), c.manifest.digest());
}

#[test]
fn quotas_stop_the_pack() {
    let (tmp, repo) = fixture();
    for limits in [
        LuggageLimits {
            max_bytes: 4,
            ..Default::default()
        },
        LuggageLimits {
            max_entries: 1,
            ..Default::default()
        },
    ] {
        let archive = tmp.path().join("a");
        let error = pack(
            &repo,
            &archive,
            &PackOptions {
                limits,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::PayloadTooLarge);
        assert!(!archive.exists());
    }
}

#[test]
fn the_archive_is_never_written_into_the_tree_or_over_a_file() {
    let (tmp, repo) = fixture();
    let error = pack(&repo, &repo.join("a.tar.zst"), &PackOptions::default()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    put(tmp.path(), "keep", "mine");
    pack(&repo, &tmp.path().join("keep"), &PackOptions::default()).unwrap_err();
    assert_eq!(read(tmp.path(), "keep"), "mine");
}

#[test]
fn a_directory_outside_git_is_walked_with_the_same_exclusions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("plain");
    put(&dir, ".gitignore", "skip.txt\n");
    put(&dir, "main.rs", "x");
    put(&dir, ".hidden/config", "x");
    put(&dir, "skip.txt", "x");
    put(&dir, ".env", "x");
    put(&dir, "target/debug/out", "x");
    put(&dir, "web/node_modules/pkg/index.js", "x");

    let (packed, _) = round_trip(&tmp, &dir, "out");

    assert_eq!(paths(&packed), [".gitignore", ".hidden/config", "main.rs"]);
    assert!(matches!(
        packed.manifest.entries[2].kind,
        EntryKind::File {
            size: 1,
            executable: false,
            ..
        }
    ));
}

#[test]
fn a_long_path_and_a_long_link_target_survive() {
    let (tmp, repo) = fixture();
    let long = format!("{0}/{0}/file.rs", "d".repeat(120));
    put(&repo, &long, "deep");
    symlink(&long, repo.join("long-link")).unwrap();

    let (_, dest) = round_trip(&tmp, &repo, "out");

    assert_eq!(read(&dest, &long), "deep");
    assert_eq!(read(&dest, "long-link"), "deep");
}
