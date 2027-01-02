#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const GIT_ENV: [(&str, &str); 6] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.com"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.com"),
];

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .envs(GIT_ENV)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", said(&out));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn said(out: &Output) -> String {
    format!(
        "status {:?}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

struct Repo {
    dir: TempDir,
    remote: TempDir,
}

impl Repo {
    fn new(manifest_version: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let remote = TempDir::new().unwrap();
        git(remote.path(), &["init", "-q", "--bare"]);
        git(dir.path(), &["init", "-q"]);
        git(
            dir.path(),
            &["remote", "add", "origin", remote.path().to_str().unwrap()],
        );
        fs::create_dir_all(dir.path().join("tools")).unwrap();
        let _ = fs::copy(
            format!("{ROOT}/tools/check-version.sh"),
            dir.path().join("tools/check-version.sh"),
        );
        let repo = Self { dir, remote };
        repo.set_manifest(manifest_version);
        repo
    }

    fn set_manifest(&self, version: &str) {
        fs::write(
            self.dir.path().join("Cargo.toml"),
            format!("[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"{version}\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        self.commit();
    }

    fn commit(&self) {
        git(self.dir.path(), &["add", "-A"]);
        git(
            self.dir.path(),
            &["commit", "-q", "-m", "c", "--allow-empty"],
        );
    }

    fn check(&self, args: &[&str]) -> Output {
        Command::new("bash")
            .current_dir(self.dir.path())
            .arg("tools/check-version.sh")
            .args(args)
            .envs(GIT_ENV)
            .output()
            .unwrap()
    }

    fn tags(&self) -> String {
        git(self.dir.path(), &["tag", "--list"])
    }
}

#[test]
fn the_check_script_exists_and_is_executable_1041() {
    let script = format!("{ROOT}/tools/check-version.sh");
    let meta = fs::metadata(&script).unwrap_or_else(|_| panic!("{script} does not exist"));
    assert_eq!(meta.permissions().mode() & 0o111, 0o111);
}

#[test]
fn a_version_equal_to_the_manifest_passes_1041() {
    let repo = Repo::new("0.4.4-rc3");
    let out = repo.check(&["0.4.4-rc3"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
}

#[test]
fn a_version_that_differs_from_the_manifest_is_refused_and_names_both_1041() {
    let repo = Repo::new("0.4.4-rc3");
    let out = repo.check(&["0.4.4-rc7"]);
    assert_eq!(out.status.code(), Some(8), "{}", said(&out));
    let text = said(&out);
    assert!(
        text.contains("0.4.4-rc3") && text.contains("0.4.4-rc7"),
        "{text}"
    );
}

#[test]
fn a_malformed_version_is_refused_1041() {
    let repo = Repo::new("0.4.4-rc3");
    for bad in ["four", "v0.4.4-rc3", "0.4", ""] {
        let out = repo.check(&[bad]);
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {}", said(&out));
    }
}

#[test]
fn a_version_already_tagged_on_another_commit_is_refused_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(repo.dir.path(), &["tag", "v0.4.4-rc3"]);
    repo.commit();
    let out = repo.check(&["0.4.4-rc3"]);
    assert_eq!(out.status.code(), Some(7), "{}", said(&out));
    assert!(said(&out).contains("v0.4.4-rc3"), "{}", said(&out));
}

#[test]
fn a_version_tagged_on_the_commit_being_built_passes_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(repo.dir.path(), &["tag", "v0.4.4-rc3"]);
    let out = repo.check(&["0.4.4-rc3"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
}

#[test]
fn a_version_tagged_on_another_commit_on_the_remote_is_refused_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(repo.dir.path(), &["tag", "v0.4.4-rc3"]);
    git(repo.dir.path(), &["push", "-q", "origin", "v0.4.4-rc3"]);
    git(repo.dir.path(), &["tag", "-d", "v0.4.4-rc3"]);
    repo.commit();
    let out = repo.check(&["0.4.4-rc3"]);
    assert_eq!(out.status.code(), Some(7), "{}", said(&out));
}

#[test]
fn an_unreachable_remote_is_said_and_does_not_stop_the_check_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(
        repo.dir.path(),
        &["remote", "set-url", "origin", "/nonexistent/remote.git"],
    );
    let out = repo.check(&["0.4.4-rc3"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(said(&out).contains("not checked"), "{}", said(&out));
}

#[test]
fn next_is_rc1_when_no_tag_of_the_manifest_base_exists_1041() {
    let repo = Repo::new("0.4.4-rc3");
    let out = repo.check(&["--next"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0.4.4-rc1");
}

#[test]
fn next_counts_past_the_highest_local_tag_1041() {
    let repo = Repo::new("0.4.4-rc3");
    for tag in ["v0.4.4-rc1", "v0.4.4-rc2", "v0.4.4-rc10", "v0.4.3-rc99"] {
        git(repo.dir.path(), &["tag", tag]);
    }
    let out = repo.check(&["--next"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0.4.4-rc11");
}

#[test]
fn next_counts_tags_that_only_the_remote_has_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(repo.dir.path(), &["tag", "v0.4.4-rc5"]);
    git(repo.dir.path(), &["push", "-q", "origin", "v0.4.4-rc5"]);
    git(repo.dir.path(), &["tag", "-d", "v0.4.4-rc5"]);
    assert!(repo.remote.path().exists());
    let out = repo.check(&["--next"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0.4.4-rc6");
}

#[test]
fn next_is_a_dry_run_and_creates_no_tag_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(repo.dir.path(), &["tag", "v0.4.4-rc1"]);
    let before = repo.tags();
    let first = repo.check(&["--next"]);
    let second = repo.check(&["--next"]);
    assert_eq!(first.stdout, second.stdout, "{}", said(&second));
    assert_eq!(String::from_utf8_lossy(&first.stdout).trim(), "0.4.4-rc2");
    assert_eq!(repo.tags(), before);
}

fn tool(dir: &Path, name: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn depot_build(rc: Option<&str>, dirty: bool) -> (Output, String) {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("bin");
    let log = root.path().join("docker.log");
    tool(
        &bin,
        "docker",
        &format!(
            "echo \"$*\" >> {}\ncat > /dev/null\ntar -cf - -T /dev/null\n",
            log.display()
        ),
    );
    tool(
        &bin,
        "git",
        &format!("case \"$*\" in\n  *status*) {status}exit 0 ;;\n  *ls-remote*) exit 0 ;;\n  *--verify*) exit 1 ;;\n  *--short*) echo abc123def456 ;;\n  *) echo abc123def4560000000000000000000000000000 ;;\nesac\n", status = if dirty { "echo ' M file'; " } else { "" }),
    );
    fs::write(
        root.path().join("Cargo.toml"),
        "[workspace.package]\nversion = \"0.4.4-rc3\"\n",
    )
    .unwrap();
    let mut command = Command::new("bash");
    command
        .arg(format!("{ROOT}/tools/depot-build.sh"))
        .arg(root.path().join("dist"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("BUSFACTORY_MANIFEST", root.path().join("Cargo.toml"));
    if let Some(rc) = rc {
        command.env("BUSFACTORY_RC", rc);
    }
    let out = command.output().unwrap();
    let logged = fs::read_to_string(&log).unwrap_or_default();
    (out, logged)
}

#[test]
fn the_depot_build_refuses_a_version_that_differs_from_the_manifest_1041() {
    let (out, logged) = depot_build(Some("0.4.4-rc9"), false);
    assert_eq!(out.status.code(), Some(8), "{}", said(&out));
    assert_eq!(logged, "");
}

#[test]
fn the_depot_build_stamps_the_checked_version_and_commit_1041() {
    let (out, logged) = depot_build(Some("0.4.4-rc3"), false);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(logged.contains("BUSFACTORY_TAG=v0.4.4-rc3"), "{logged}");
    assert!(
        logged.contains("BUSFACTORY_COMMIT=abc123def456"),
        "{logged}"
    );
}

#[test]
fn the_macos_client_refuses_a_version_that_differs_from_the_manifest_1041() {
    let root = TempDir::new().unwrap();
    let manifest = root.path().join("Cargo.toml");
    fs::write(&manifest, "[workspace.package]\nversion = \"0.4.4-rc3\"\n").unwrap();
    tool(&root.path().join("bin"), "codesign", "exit 0\n");
    let out = Command::new("bash")
        .arg(format!("{ROOT}/tools/macos-client.sh"))
        .arg(root.path().join("out"))
        .arg("0.4.4-rc7")
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.path().join("bin").display()),
        )
        .env("BUSFACTORY_MANIFEST", &manifest)
        .env("BUSFACTORY_MAC_WRITE_ROOTS", root.path())
        .env("BUSFACTORY_MAC_LOCK", root.path().join("lock"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(8), "{}", said(&out));
    assert!(!root.path().join("out").exists());
}

#[test]
fn deploy_md_documents_the_check_and_the_next_version_1041() {
    let text = fs::read_to_string(format!("{ROOT}/docs/depot/DEPLOY.md")).unwrap();
    assert!(
        text.contains("tools/check-version.sh"),
        "DEPLOY.md never names the check"
    );
    assert!(text.contains("--next"), "DEPLOY.md never names --next");
}

#[test]
fn the_depot_build_refuses_a_dirty_tree_because_it_packs_the_tree_and_stamps_head_1041() {
    let (out, logged) = depot_build(Some("0.4.4-rc3"), true);
    assert_eq!(out.status.code(), Some(10), "{}", said(&out));
    assert!(said(&out).contains("uncommitted"), "{}", said(&out));
    assert_eq!(logged, "");
}

#[test]
fn next_reads_a_leading_zero_tag_as_decimal_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(repo.dir.path(), &["tag", "v0.4.4-rc08"]);
    let out = repo.check(&["--next"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0.4.4-rc9");
}

#[test]
fn next_refuses_when_the_final_release_of_the_base_is_tagged_1041() {
    let repo = Repo::new("0.4.4");
    git(repo.dir.path(), &["tag", "v0.4.4"]);
    let out = repo.check(&["--next"]);
    assert_eq!(out.status.code(), Some(9), "{}", said(&out));
    assert!(said(&out).contains("v0.4.4"), "{}", said(&out));
    assert!(String::from_utf8_lossy(&out.stdout).trim().is_empty());
}

#[test]
fn next_refuses_for_a_release_candidate_manifest_whose_final_release_is_tagged_1041() {
    let repo = Repo::new("0.4.4-rc3");
    git(repo.dir.path(), &["tag", "v0.4.4"]);
    let out = repo.check(&["--next"]);
    assert_eq!(out.status.code(), Some(9), "{}", said(&out));
}

#[test]
fn next_refuses_when_only_the_remote_has_the_final_release_tag_1041() {
    let repo = Repo::new("0.4.4");
    git(repo.dir.path(), &["tag", "v0.4.4"]);
    git(repo.dir.path(), &["push", "-q", "origin", "v0.4.4"]);
    git(repo.dir.path(), &["tag", "-d", "v0.4.4"]);
    let out = repo.check(&["--next"]);
    assert_eq!(out.status.code(), Some(9), "{}", said(&out));
}

#[test]
fn next_still_counts_from_rc1_when_the_manifest_base_is_not_released_1041() {
    let repo = Repo::new("0.4.4");
    git(repo.dir.path(), &["tag", "v0.4.3"]);
    let out = repo.check(&["--next"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0.4.4-rc1");
}

fn check_with_a_logging_git(args: &[&str]) -> String {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("bin");
    let log = root.path().join("git.log");
    tool(
        &bin,
        "git",
        &format!(
            "echo \"prompt=$GIT_TERMINAL_PROMPT ssh=$GIT_SSH_COMMAND $*\" >> {}\ncase \"$*\" in\n  *--verify*) exit 1 ;;\n  *ls-remote*|*tag*) exit 0 ;;\n  *) echo abc123 ;;\nesac\n",
            log.display()
        ),
    );
    fs::write(
        root.path().join("Cargo.toml"),
        "[workspace.package]\nversion = \"0.4.4-rc3\"\n",
    )
    .unwrap();
    let out = Command::new("bash")
        .arg(format!("{ROOT}/tools/check-version.sh"))
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("BUSFACTORY_MANIFEST", root.path().join("Cargo.toml"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    fs::read_to_string(&log).unwrap_or_default()
}

#[test]
fn every_remote_call_turns_off_the_credential_prompt_1041() {
    for args in [vec!["0.4.4-rc3"], vec!["--next"]] {
        let logged = check_with_a_logging_git(&args);
        let calls: Vec<&str> = logged.lines().filter(|l| l.contains("ls-remote")).collect();
        assert!(!calls.is_empty(), "{args:?}: {logged}");
        for call in calls {
            assert!(call.starts_with("prompt=0 "), "{args:?}: {call}");
        }
    }
}

#[test]
fn an_ssh_origin_is_capped_by_a_connect_timeout_and_batch_mode_1041() {
    let logged = check_with_a_logging_git(&["0.4.4-rc3"]);
    let call = logged.lines().find(|l| l.contains("ls-remote")).unwrap();
    assert!(call.contains("ConnectTimeout=10"), "{call}");
    assert!(call.contains("BatchMode=yes"), "{call}");
}

#[test]
fn the_build_scripts_carry_no_comments_after_the_shebang_1041() {
    for name in ["check-version.sh", "depot-build.sh", "macos-client.sh"] {
        let text = fs::read_to_string(format!("{ROOT}/tools/{name}")).unwrap();
        let comments: Vec<&str> = text
            .lines()
            .skip(1)
            .filter(|l| l.trim_start().starts_with('#'))
            .collect();
        assert!(comments.is_empty(), "{name}: {comments:?}");
    }
}

#[test]
fn deploy_md_says_next_fails_open_and_reserves_nothing_1041() {
    let text = fs::read_to_string(format!("{ROOT}/docs/depot/DEPLOY.md")).unwrap();
    assert!(text.contains("--next also carries on when origin is unreachable"));
    assert!(text.contains("nothing reserves an rc"));
    assert!(text.contains("refuses when v<base> is already tagged"));
    assert!(text.contains("refuses a tree with uncommitted changes"));
}
