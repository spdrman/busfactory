mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_rigyard-verify");
const GATE: &str = "[project]\nname = \"fixture\"\n[[gate.a]]\nname = \"tests\"\nrun = \"true\"\n";

struct Rig {
    dir: tempfile::TempDir,
    root: PathBuf,
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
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

impl Rig {
    fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "--quiet", "-b", "main"]);
        fs::write(root.join("wave-factory.toml"), GATE).unwrap();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "--all"]);
        git(&root, &["commit", "--quiet", "-m", "start"]);
        Rig { dir, root }
    }

    fn run_folder(&self, name: &str, start: u64) -> PathBuf {
        let folder = self.dir.path().join("results/001-parser").join(name);
        fs::create_dir_all(&folder).unwrap();
        let commit = git(&self.root, &["rev-parse", "HEAD"]);
        let steps = ["known reds", "notes", "tests"]
            .iter()
            .map(|n| {
                format!(
                "{{\"name\":\"{n}\",\"run\":\"run {n}\",\"exit\":0,\"seconds\":0.5,\"warnings\":0}}"
            )
            })
            .collect::<Vec<_>>()
            .join(",");
        fs::write(
            folder.join("run.json"),
            format!(
                "{{\"part\":\"a\",\"commit\":\"{commit}\",\"branch\":\"main\",\"dirty\":false,\"wave\":\"001-parser\",\"start\":{start},\"end\":{},\"exit\":0,\"steps\":[{steps}]}}",
                start + 5000
            ),
        )
        .unwrap();
        folder
    }

    fn journal(&self) -> PathBuf {
        self.dir.path().join("journal.sqlite")
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(CLI)
            .args(args)
            .args(["--journal", self.journal().to_str().unwrap()])
            .args(["--root", self.root.to_str().unwrap()])
            .args(["--toolchain", "rustc=1.99.1"])
            .output()
            .unwrap()
    }

    fn bind(&self, folder: &Path) -> Output {
        self.cli(&["bind", "--run", folder.to_str().unwrap()])
    }

    fn recheck(&self, folder: &Path) -> Output {
        let bundle = folder.join("rigyard-evidence.json");
        self.cli(&["recheck", "--bundle", bundle.to_str().unwrap()])
    }
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn bind_writes_the_bundle_next_to_the_run_and_recheck_holds_864() {
    let rig = Rig::new();
    let folder = rig.run_folder("gate-a", 1_700_000_000_000);
    let bound = rig.bind(&folder);
    assert!(bound.status.success(), "{}", said(&bound));
    assert!(folder.join("rigyard-evidence.json").is_file());
    let checked = rig.recheck(&folder);
    assert_eq!(checked.status.code(), Some(0), "{}", said(&checked));
    assert!(said(&checked).contains("holds"));
}

#[test]
fn a_new_commit_after_the_run_is_rejected_with_its_reason_864() {
    let rig = Rig::new();
    let folder = rig.run_folder("gate-a", 1_700_000_000_000);
    assert!(rig.bind(&folder).status.success());
    fs::write(rig.root.join("a.txt"), "two\n").unwrap();
    git(&rig.root, &["add", "--all"]);
    git(&rig.root, &["commit", "--quiet", "-m", "change"]);
    let checked = rig.recheck(&folder);
    assert_eq!(checked.status.code(), Some(1), "{}", said(&checked));
    assert!(
        said(&checked).contains("input_changed"),
        "{}",
        said(&checked)
    );
}

#[test]
fn an_edit_that_was_never_committed_is_rejected_864() {
    let rig = Rig::new();
    let folder = rig.run_folder("gate-a", 1_700_000_000_000);
    assert!(rig.bind(&folder).status.success());
    fs::write(rig.root.join("a.txt"), "edited\n").unwrap();
    let checked = rig.recheck(&folder);
    assert_eq!(checked.status.code(), Some(1));
    assert!(
        said(&checked).contains("worktree_dirty"),
        "{}",
        said(&checked)
    );
}

#[test]
fn a_later_run_folder_makes_the_earlier_one_stale_864() {
    let rig = Rig::new();
    let folder = rig.run_folder("gate-a", 1_700_000_000_000);
    assert!(rig.bind(&folder).status.success());
    rig.run_folder("gate-a-2", 1_700_000_900_000);
    let checked = rig.recheck(&folder);
    assert_eq!(checked.status.code(), Some(1));
    assert!(
        said(&checked).contains("not_latest_run"),
        "{}",
        said(&checked)
    );
    assert!(said(&checked).contains("gate-a-2"));
}

#[test]
fn a_changed_gate_policy_is_rejected_by_the_adapter_864() {
    let rig = Rig::new();
    let folder = rig.run_folder("gate-a", 1_700_000_000_000);
    assert!(rig.bind(&folder).status.success());
    fs::write(
        rig.root.join("wave-factory.toml"),
        GATE.replace("run = \"true\"", "run = \"false\""),
    )
    .unwrap();
    git(&rig.root, &["add", "--all"]);
    git(&rig.root, &["commit", "--quiet", "-m", "gate"]);
    let checked = rig.recheck(&folder);
    assert_eq!(checked.status.code(), Some(1));
    let text = said(&checked);
    assert!(text.contains("policy_changed"), "{text}");
    assert!(text.contains("input_changed"), "{text}");
}

#[test]
fn binding_twice_and_binding_what_never_ended_are_refused_864() {
    let rig = Rig::new();
    let folder = rig.run_folder("gate-a", 1_700_000_000_000);
    assert!(rig.bind(&folder).status.success());
    assert_eq!(rig.bind(&folder).status.code(), Some(2));
    let open = rig.run_folder("gate-a-2", 1_700_000_900_000);
    let text = fs::read_to_string(open.join("run.json")).unwrap();
    let open_text = text.replace("\"exit\":0,\"steps\"", "\"exit\":null,\"steps\"");
    let open_text = open_text.replace(
        &format!("\"end\":{},", 1_700_000_905_000u64),
        "\"end\":null,",
    );
    fs::write(open.join("run.json"), open_text).unwrap();
    assert_eq!(rig.bind(&open).status.code(), Some(2));
}
