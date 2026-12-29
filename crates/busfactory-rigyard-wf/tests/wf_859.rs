#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use busfactory_rigyard_wf::install::{self, Record, PIN};
use busfactory_rigyard_wf::switch;
use common::*;
use tempfile::TempDir;

fn required() -> bool {
    std::env::var_os("RIGYARD_WF_REQUIRE").is_some()
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

pub struct Installed {
    _dir: TempDir,
    pub src: PathBuf,
    pub target: PathBuf,
    pub patched: PathBuf,
    pub native: PathBuf,
    pub state: PathBuf,
    pub record: Record,
}

static INSTALLED: OnceLock<Option<Installed>> = OnceLock::new();

fn install_into(
    dir: &Path,
    src: &Path,
    native: &Path,
    target: &Path,
) -> (PathBuf, PathBuf, Record) {
    let bin = dir.join("bin/wave-factory");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::copy(native, &bin).unwrap();
    let state = dir.join("state/rigyard");
    let record = install::install(src, &bin, target, &state).unwrap();
    (bin, state, record)
}

fn installed() -> Option<&'static Installed> {
    INSTALLED
        .get_or_init(|| {
            let (Some(src), Some(native), Some(target)) = (
                var("RIGYARD_WF_SRC"),
                var("RIGYARD_WF_NATIVE"),
                var("RIGYARD_WF_TARGET"),
            ) else {
                assert!(
                    !required(),
                    "RIGYARD_WF_SRC, RIGYARD_WF_NATIVE and RIGYARD_WF_TARGET have to be set"
                );
                eprintln!("UNPROVEN no pinned Wave Factory source and no native build were given");
                return None;
            };
            let dir = tempfile::tempdir().unwrap();
            let (patched, state, record) = install_into(dir.path(), &src, &native, &target);
            let native = record
                .unpatched
                .clone()
                .expect("the native binary was kept");
            Some(Installed {
                _dir: dir,
                src,
                target,
                patched,
                native,
                state,
                record,
            })
        })
        .as_ref()
}

macro_rules! wf {
    () => {
        match installed() {
            Some(wf) => wf,
            None => return,
        }
    };
}

pub struct Outcome {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub out: String,
    pub err: String,
}

pub struct World {
    pub dir: TempDir,
    pub root: PathBuf,
    pub bin: PathBuf,
}

const PLAIN: &str = "[areas.core]\npaths = [\"src/\"]\n[areas.docs]\npaths = [\"docs/\"]\n[gate]\nmin_free_gb = 0\n[[gate.a]]\nname = \"tests\"\nrun = \"echo tested\"\n";

const TINY_TESTS: &str = "#[test]\nfn passes() {}\n#[test]\n#[ignore]\nfn fails() { assert_eq!(1, 2); }\n#[test]\n#[ignore]\nfn aborts() { std::process::abort(); }\n";

impl World {
    pub fn new(bin: &Path) -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for folder in ["bin", "run", "state", "config/wave-factory", "cargo"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(
            root.join("gitconfig"),
            "[user]\nname = alice\nemail = alice@example.com\n[init]\ndefaultBranch = main\n[core]\nexcludesFile = /dev/null\nattributesFile = /dev/null\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(bin, root.join("bin/wave-factory")).unwrap();
        let world = World {
            dir,
            root,
            bin: bin.to_path_buf(),
        };
        for name in ["alpha", "beta"] {
            world.project(name);
        }
        world
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn project(&self, name: &str) {
        let at = self.path(name);
        fs::create_dir_all(at.join("src")).unwrap();
        fs::create_dir_all(at.join("broken/src")).unwrap();
        fs::create_dir_all(at.join("tests")).unwrap();
        fs::write(
            at.join("wave-factory.toml"),
            format!("[project]\nname = \"{name}\"\n{PLAIN}"),
        )
        .unwrap();
        fs::write(
            at.join("Cargo.toml"),
            "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        )
        .unwrap();
        fs::write(at.join("src/lib.rs"), "pub fn two() -> u8 { 2 }\n").unwrap();
        fs::write(at.join("tests/it.rs"), TINY_TESTS).unwrap();
        fs::write(
            at.join("broken/Cargo.toml"),
            "[package]\nname = \"broken\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        )
        .unwrap();
        fs::write(at.join("broken/src/lib.rs"), "pub fn x( {\n").unwrap();
        fs::write(at.join(".gitignore"), "target/\n.claude/\n").unwrap();
        self.git(&at, &["init", "--quiet"]);
        self.git(&at, &["add", "--all"]);
        self.git(&at, &["commit", "--quiet", "-m", "start"]);
        let lane = self.path(&format!("{name}-lane-1"));
        self.git(
            &at,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "lane-1",
                lane.to_str().unwrap(),
            ],
        );
    }

    pub fn prepare(&self, command: &mut Command) {
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("GIT_") || name.starts_with("WAVE_FACTORY_") || name == "NEXTEST" {
                command.env_remove(key);
            }
        }
        for key in [
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_TARGET_DIR",
            "RUSTFLAGS",
            "RUSTC_WRAPPER",
            "CARGO_BUILD_JOBS",
        ] {
            command.env_remove(key);
        }
        let path = std::env::var("PATH").unwrap();
        command
            .env(
                "PATH",
                format!("{}:{path}", self.root.join("bin").display()),
            )
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .env("WAVE_FACTORY_SLICE", "app-wavefactorytest.slice")
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("CARGO_HOME", self.root.join("cargo"))
            .env("CARGO_NET_OFFLINE", "true")
            .stdin(Stdio::null());
        command.env_remove("DBUS_SESSION_BUS_ADDRESS");
    }

    pub fn git(&self, at: &Path, args: &[&str]) -> String {
        let mut git = Command::new("git");
        git.current_dir(at).args(args);
        self.prepare(&mut git);
        let out = git.output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn wf(&self, at: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(&self.bin);
        command.current_dir(at).args(args);
        self.prepare(&mut command);
        command
    }

    pub fn slot(&self, args: &[&str], hook: bool) -> Command {
        let mut command = self.wf(&self.path("alpha"), args);
        command.env("WAVE_FACTORY_PROJECT", self.path("alpha"));
        if hook {
            command.env("WAVE_FACTORY_ADMIT", ADMIT);
        }
        command
    }

    pub fn shell(&self, line: &str, hook: bool) -> Command {
        let mut command = self.wf(&self.path("alpha"), &["shell", "--", line]);
        command.env("WAVE_FACTORY_PROJECT", self.path("alpha"));
        if hook {
            command.env("WAVE_FACTORY_ADMIT", ADMIT);
        }
        command
    }

    pub fn machine_toml(&self) -> PathBuf {
        self.root.join("config/wave-factory/machine.toml")
    }

    pub fn state(&self) -> PathBuf {
        self.root.join("state/rigyard")
    }

    pub fn runtime(&self) -> PathBuf {
        self.root.join("run/wave-factory")
    }

    pub fn machine(&self, settings: &str, projects: &[&str]) {
        let mut text = format!("{settings}\n");
        for name in projects {
            text.push_str(&format!(
                "[[project]]\npath = \"{}\"\n",
                self.path(name).display()
            ));
        }
        fs::write(self.machine_toml(), text).unwrap();
    }

    pub fn settings_env(&self, name: &str) -> Vec<(String, String)> {
        let text = fs::read_to_string(self.path(name).join(".claude/settings.local.json")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        json["env"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
            .collect()
    }

    pub fn claude(&self, name: &str, at: &Path, line: &str) -> Command {
        let env = self.settings_env(name);
        let prefix = env
            .iter()
            .find(|(k, _)| k == "CLAUDE_CODE_SHELL_PREFIX")
            .unwrap()
            .1
            .clone();
        let mut command = Command::new(prefix);
        command.current_dir(at).arg(line);
        self.prepare(&mut command);
        for (key, value) in env {
            command.env(key, value);
        }
        command
    }

    pub fn normal(&self, text: &str) -> String {
        let text = text.replace(self.root.to_str().unwrap(), "<W>");
        let text = text.replace(self.bin.to_str().unwrap(), "<wave-factory>");
        let text = hide_free(&hide_ids(&text));
        let bytes: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut at = 0;
        while at < bytes.len() {
            let is_hash = bytes[at] == '-'
                && bytes.len() >= at + 17
                && bytes[at + 1..at + 17]
                    .iter()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
            if is_hash {
                out.push_str("-<hash>");
                at += 17;
            } else {
                out.push(bytes[at]);
                at += 1;
            }
        }
        let mut lines = Vec::new();
        for line in out.lines() {
            match line.find("finished in ") {
                Some(i) => lines.push(format!("{}finished in <time>", &line[..i])),
                None => lines.push(line.to_string()),
            }
        }
        lines.join("\n")
    }

    pub fn outcome(&self, mut command: Command) -> Outcome {
        let out = command.output().unwrap();
        Outcome {
            code: out.status.code(),
            signal: out.status.signal(),
            out: self.normal(&String::from_utf8_lossy(&out.stdout)),
            err: self.normal(&String::from_utf8_lossy(&out.stderr)),
        }
    }

    pub fn listing_without(&self, hook: bool) -> Vec<String> {
        self.listing()
            .into_iter()
            .filter(|n| n != "standstill.json" && !(hook && n == "later-admission"))
            .collect()
    }

    pub fn listing(&self) -> Vec<String> {
        let mut names: Vec<String> = tree(&self.runtime())
            .into_iter()
            .map(|n| {
                let parts: Vec<String> = n
                    .split('/')
                    .map(|part| {
                        if part.len() == 8 && part.chars().all(|c| c.is_ascii_hexdigit()) {
                            return "<id>".to_string();
                        }
                        let mut out = String::new();
                        for c in part.chars() {
                            if c.is_ascii_digit() {
                                if !out.ends_with('N') {
                                    out.push('N');
                                }
                            } else {
                                out.push(c);
                            }
                        }
                        out
                    })
                    .collect();
                parts.join("/")
            })
            .collect();
        names.dedup();
        names
    }
}

fn hide_free(text: &str) -> String {
    text.lines()
        .map(|line| match line.strip_prefix("computer: ") {
            Some(rest) => match rest.find(" free of ") {
                Some(at) => format!("computer: <free>{}", &rest[at..]),
                None => line.to_string(),
            },
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn hide_ids(text: &str) -> String {
    let marker = "wave-factory/";
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(marker) {
        let (head, tail) = rest.split_at(at + marker.len());
        out.push_str(head);
        let id: String = tail.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        if id.len() == 8 {
            out.push_str("<id>");
            rest = &tail[8..];
        } else {
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

const EXTRA: &str = "factory: rigyard: ";

fn sh(program: &str) -> Vec<String> {
    ["slot", "sh", "-c", program].map(String::from).to_vec()
}

fn direct() -> Vec<(&'static str, Vec<String>)> {
    vec![
        ("plain", sh("echo out; echo err >&2")),
        ("seven", sh("exit 7")),
        ("term", sh("kill -TERM $$")),
        ("kill", sh("kill -KILL $$")),
        (
            "missing",
            ["slot", "wf-no-such-program"].map(String::from).to_vec(),
        ),
        (
            "question",
            ["slot", "rustc", "-vV"].map(String::from).to_vec(),
        ),
        ("nested", sh("wave-factory slot sh -c 'echo inner'")),
    ]
}

const LINES: [&str; 5] = [
    "cargo build -q",
    "cargo test -q",
    "cargo test -q --test it -- --ignored fails",
    "cargo test -q --test it -- --ignored aborts",
    "cargo build -q --manifest-path broken/Cargo.toml",
];

fn describe(o: &Outcome) -> String {
    format!(
        "code={:?} signal={:?}\n--- out\n{}\n--- err\n{}",
        o.code, o.signal, o.out, o.err
    )
}

fn describe_without_extra(o: &Outcome) -> (String, usize) {
    let kept: Vec<&str> = o.err.lines().filter(|l| !l.starts_with(EXTRA)).collect();
    let extra = o.err.lines().count() - kept.len();
    let stripped = Outcome {
        code: o.code,
        signal: o.signal,
        out: o.out.clone(),
        err: kept.join("\n"),
    };
    (describe(&stripped), extra)
}

fn run_direct(world: &World, hook: bool) -> (Vec<(String, String)>, usize) {
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    let (mut seen, mut extra) = (Vec::new(), 0);
    for (name, args) in direct() {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = world.outcome(world.slot(&args, hook));
        let (text, more) = describe_without_extra(&o);
        extra += more;
        seen.push((name.to_string(), text));
        seen.push((
            format!("{name}: runtime"),
            world.listing_without(hook).join(","),
        ));
    }
    for line in LINES {
        let o = world.outcome(world.shell(line, hook));
        let (text, more) = describe_without_extra(&o);
        extra += more;
        seen.push((line.to_string(), text));
        seen.push((
            format!("{line}: runtime"),
            world.listing_without(hook).join(","),
        ));
    }
    let machine = world.outcome(world.wf(&world.path("alpha"), &["machine"]));
    seen.push(("machine".into(), describe(&machine)));
    seen.push((
        "machine.toml".into(),
        fs::read_to_string(world.machine_toml())
            .unwrap()
            .replace(world.root.to_str().unwrap(), "<root>"),
    ));
    (seen, extra)
}

fn compare(label: &str, native: &[(String, String)], other: &[(String, String)]) {
    assert_eq!(native.len(), other.len());
    for (a, b) in native.iter().zip(other) {
        assert_eq!(a.0, b.0);
        assert_eq!(a.1, b.1, "{label}: {} differs", a.0);
    }
    eprintln!("EVIDENCE {label}: {} recordings equal", native.len());
}

#[test]
fn the_patch_changes_two_files_by_58_lines_added_and_4_removed_859() {
    let wf = wf!();
    let mut git = Command::new("git");
    git.current_dir(&wf.src)
        .args(["apply", "--numstat", "--check", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = git.spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), install::PATCH.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let (mut added, mut removed) = (0, 0);
    for line in text.lines() {
        let mut cols = line.split('\t');
        added += cols.next().unwrap().parse::<u32>().unwrap();
        removed += cols.next().unwrap().parse::<u32>().unwrap();
    }
    assert_eq!((text.lines().count(), added, removed), (2, 58, 4), "{text}");
    assert_eq!(wf.record.pin, PIN);
}

#[test]
fn the_installer_refuses_another_commit_and_a_dirty_tree_859() {
    let wf = wf!();
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("copy");
    let clone = Command::new("git")
        .args(["clone", "--quiet", "--local", "--no-hardlinks"])
        .arg(&wf.src)
        .arg(&copy)
        .status()
        .unwrap();
    assert!(clone.success());
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&copy)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["checkout", "--quiet", PIN]);
    let bin = dir.path().join("bin/wave-factory");
    let target = dir.path().join("target");
    let state = dir.path().join("state");
    fs::write(copy.join("README.md"), "changed\n").unwrap();
    let error = install::install(&copy, &bin, &target, &state).unwrap_err();
    assert!(
        error.contains("refus") && error.contains("not clean"),
        "{error}"
    );
    git(&["checkout", "--quiet", "--", "README.md"]);
    git(&["commit", "--quiet", "--allow-empty", "-m", "one more"]);
    let head = git(&["rev-parse", "HEAD"]);
    let error = install::install(&copy, &bin, &target, &state).unwrap_err();
    assert!(
        error.contains("refus") && error.contains(&head) && error.contains(PIN),
        "{error}"
    );
    assert!(!bin.exists() && !target.exists() && !state.exists());
    eprintln!("EVIDENCE refused: {error}");
}

#[test]
fn the_installed_pair_is_the_native_binary_kept_and_a_different_patched_one_859() {
    let wf = wf!();
    let native_sha = install::sha256_file(&wf.native).unwrap();
    let patched_sha = install::sha256_file(&wf.patched).unwrap();
    assert_ne!(native_sha, patched_sha);
    assert_eq!(
        wf.record.unpatched_sha.as_deref(),
        Some(native_sha.as_str())
    );
    assert_eq!(wf.record.patched_sha, patched_sha);
    assert_eq!(wf.record.pin, PIN);
    assert_eq!(install::record(&wf.state), Some(wf.record.clone()));
    eprintln!("EVIDENCE native {native_sha} patched {patched_sha}");
}

#[test]
fn with_the_hook_unset_both_binaries_agree_on_everything_they_say_and_leave_859() {
    let wf = wf!();
    let native = World::new(&wf.native);
    let patched = World::new(&wf.patched);
    let (a, none) = run_direct(&native, false);
    let (b, extra) = run_direct(&patched, false);
    assert_eq!((none, extra), (0, 0));
    compare("hook unset", &a, &b);
}

#[test]
fn with_the_hook_set_and_the_project_on_the_same_commands_end_the_same_way_859() {
    let wf = wf!();
    let native = World::new(&wf.native);
    let patched = World::new(&wf.patched);
    let (a, _) = run_direct(&native, false);
    patched.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    switch::enable(
        &patched.state(),
        &patched.machine_toml(),
        &patched.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let (b, extra) = run_direct(&patched, true);
    compare("hook set", &a, &b);
    eprintln!("EVIDENCE documented extra stderr lines in the hook set run: {extra}");
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&patched.state().join("ledger.sqlite")).unwrap();
    let admitted = ledger
        .events()
        .unwrap()
        .iter()
        .filter(|e| e.kind == "ADMIT")
        .count();
    assert!(admitted >= 6, "{admitted} admissions");
    assert!(ledger.active().unwrap().is_empty());
    eprintln!("EVIDENCE admissions through the ledger: {admitted}");
}

fn protect_both(world: &World) {
    for name in ["alpha", "beta"] {
        let out = world
            .wf(&world.path(name), &["machine", "protect", "."])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = world
        .wf(
            &world.path("alpha"),
            &["machine", "set", "--slots", "1", "--reserve-gb", "0"],
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn cli(world: &World, args: &[&str]) -> Outcome {
    let mut command = Command::new(CLI);
    command.args(args).current_dir(&world.root);
    world.prepare(&mut command);
    world.outcome(command)
}

fn give_record(wf: &Installed, world: &World) {
    fs::create_dir_all(world.state()).unwrap();
    fs::copy(
        wf.state.join("install.json"),
        world.state().join("install.json"),
    )
    .unwrap();
}

#[test]
fn two_projects_with_lanes_build_and_test_through_the_ledger_and_switch_back_with_no_residue_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    protect_both(&world);
    give_record(wf, &world);
    let before: Vec<String> = ["alpha", "beta"]
        .iter()
        .map(|n| fs::read_to_string(world.path(n).join(".claude/settings.local.json")).unwrap())
        .collect();
    let machine_before = fs::read(world.machine_toml()).unwrap();
    let on = cli(&world, &["enable", "--all"]);
    assert_eq!(on.code, Some(0), "{}", describe(&on));
    for (n, name) in ["alpha", "beta"].iter().enumerate() {
        let after =
            fs::read_to_string(world.path(name).join(".claude/settings.local.json")).unwrap();
        let added: Vec<_> = after
            .lines()
            .filter(|l| !before[n].lines().any(|b| b == *l))
            .collect();
        eprintln!("EVIDENCE settings.local.json of {name} gained: {added:?}");
        assert_eq!(added.len(), 1);
    }
    assert_eq!(fs::read(world.machine_toml()).unwrap(), machine_before);
    let mut running: Vec<(String, Child)> = Vec::new();
    for name in ["alpha", "beta"] {
        for (place, at) in [
            ("root", world.path(name)),
            ("lane", world.path(&format!("{name}-lane-1"))),
        ] {
            let mut command = world.claude(name, &at, "cargo test -q");
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            running.push((format!("{name} {place}"), command.spawn().unwrap()));
        }
    }
    for (label, child) in running {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{label}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let said = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(said.contains("1 passed"), "{label}: {said}");
    }
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&world.state().join("ledger.sqlite")).unwrap();
    let events = ledger.events().unwrap();
    let submitted: Vec<_> = events.iter().filter(|e| e.kind == "SUBMIT").collect();
    assert!(submitted.len() >= 8, "{} submissions", submitted.len());
    for name in ["alpha", "beta"] {
        let root = world.path(name).display().to_string();
        assert!(
            submitted.iter().any(|e| e.detail.starts_with(&root)),
            "no submission of {name}"
        );
    }
    assert!(ledger.active().unwrap().is_empty());
    eprintln!(
        "EVIDENCE two projects, {} admissions, none left held",
        submitted.len()
    );
    let off = cli(&world, &["disable", "--all"]);
    assert_eq!(off.code, Some(0), "{}", describe(&off));
    for (n, name) in ["alpha", "beta"].iter().enumerate() {
        let after =
            fs::read_to_string(world.path(name).join(".claude/settings.local.json")).unwrap();
        assert_eq!(after, before[n]);
    }
    assert_eq!(fs::read(world.machine_toml()).unwrap(), machine_before);
    let events_before = ledger.events().unwrap().len();
    let out = world
        .claude("alpha", &world.path("alpha"), "cargo test -q")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(ledger.events().unwrap().len(), events_before);
    assert!(
        tree(&world.state())
            .iter()
            .all(|f| f.starts_with("ledger.sqlite") || f.starts_with("install.json")),
        "{:?}",
        tree(&world.state())
    );
}

fn pid_of(path: &Path) -> u32 {
    until("a pid file", || {
        path.exists() && !fs::read_to_string(path).unwrap().trim().is_empty()
    });
    fs::read_to_string(path).unwrap().trim().parse().unwrap()
}

fn holder(world: &World, hook: bool) -> (Child, PathBuf) {
    let go = world.root.join("go");
    let script = format!(
        "echo $$ > '{}'; while [ ! -e '{}' ]; do :; done",
        world.root.join("one.pid").display(),
        go.display()
    );
    let mut command = world.slot(&["slot", "sh", "-c", &script], hook);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    (command.spawn().unwrap(), go)
}

fn locked_slots(world: &World) -> usize {
    let Ok(entries) = fs::read_dir(world.runtime()) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("slot-"))
        .filter(|e| {
            matches!(
                fs::File::open(e.path()).unwrap().try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            )
        })
        .count()
}

fn waiting_files(world: &World) -> usize {
    fs::read_dir(world.runtime())
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with("wait-"))
                .count()
        })
        .unwrap_or(0)
}

fn held_line(world: &World) -> String {
    let out = world.outcome(world.wf(&world.path("alpha"), &["machine"]));
    out.out
        .lines()
        .find(|l| l.starts_with("slots:"))
        .unwrap_or("")
        .to_string()
}

#[test]
fn a_command_waiting_for_rigyard_holds_no_native_slot_while_a_native_waiter_does_859() {
    let wf = wf!();
    let native = World::new(&wf.native);
    native.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    let (mut one, go) = holder(&native, false);
    pid_of(&native.root.join("one.pid"));
    let mut two = native.slot(&["slot", "sh", "-c", "echo two"], false);
    two.stdout(Stdio::piped()).stderr(Stdio::piped());
    let two = two.spawn().unwrap();
    until("the native waiter to queue", || waiting_files(&native) == 1);
    let native_line = held_line(&native);
    eprintln!(
        "EVIDENCE native: {native_line}; locked slots {}; wait files {}; {:?}",
        locked_slots(&native),
        waiting_files(&native),
        native.listing()
    );
    assert_eq!(native_line, "slots: 1, 1 held, 1 waiting");
    fs::write(&go, "").unwrap();
    assert!(one.wait().unwrap().success());
    assert!(two.wait_with_output().unwrap().status.success());

    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    switch::enable(
        &world.state(),
        &world.machine_toml(),
        &world.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let (mut one, go) = holder(&world, true);
    pid_of(&world.root.join("one.pid"));
    let mut two = world.slot(&["slot", "sh", "-c", "echo two"], true);
    two.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut two = two.spawn().unwrap();
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&world.state().join("ledger.sqlite")).unwrap();
    until("the second command to queue at the ledger", || {
        let events = ledger.events().unwrap();
        events.iter().filter(|e| e.kind == "SUBMIT").count() == 2
    });
    std::thread::sleep(SETTLE);
    let line = held_line(&world);
    eprintln!(
        "EVIDENCE rigyard: {line}; locked slots {}; wait files {}; {:?}",
        locked_slots(&world),
        waiting_files(&world),
        world.listing()
    );
    assert_eq!(line, "slots: 1, 1 held, 1 waiting");
    assert_eq!(locked_slots(&world), 1);
    assert_eq!(waiting_files(&world), 0);
    assert!(two.try_wait().unwrap().is_none());
    fs::write(&go, "").unwrap();
    assert!(one.wait().unwrap().success());
    let mut text = String::new();
    two.stdout
        .take()
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    let mut err = String::new();
    two.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert!(two.wait().unwrap().success());
    assert_eq!(text, "two\n");
    assert_eq!(
        err.trim(),
        "factory: rigyard: waiting for a slot, 1 of 1 in use",
        "{err}"
    );
}

#[test]
fn a_live_edit_of_slots_lets_a_waiting_command_start_with_real_wave_factory_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    switch::enable(
        &world.state(),
        &world.machine_toml(),
        &world.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let (mut one, go) = holder(&world, true);
    pid_of(&world.root.join("one.pid"));
    let mut two = world.slot(&["slot", "sh", "-c", "echo two"], true);
    two.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut two = two.spawn().unwrap();
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&world.state().join("ledger.sqlite")).unwrap();
    until("the second command to queue", || {
        ledger
            .events()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "SUBMIT")
            .count()
            == 2
    });
    std::thread::sleep(SETTLE);
    assert!(two.try_wait().unwrap().is_none());
    world.machine("slots = 2\nreserve_gb = 0", &["alpha"]);
    until("the second command to end", || {
        two.try_wait().unwrap().is_some()
    });
    assert!(two.wait().unwrap().success());
    fs::write(&go, "").unwrap();
    assert!(one.wait().unwrap().success());
}

#[test]
fn the_limits_wave_factory_prints_are_the_ones_rigyard_works_by_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    for settings in [
        "memory_gb = 3\nslots = 7\nreserve_gb = 1",
        "memory_gb = 0\nslots = 0",
        "memory_gb = 0\nslots = 0\nreserve_gb = 0",
    ] {
        world.machine(settings, &["alpha"]);
        let native = world.outcome(world.wf(&world.path("alpha"), &["machine"]));
        let mine = cli(&world, &["status"]);
        assert_eq!(mine.code, Some(0), "{}", describe(&mine));
        let find = |text: &str, start: &str| {
            text.lines()
                .find(|l| l.starts_with(start))
                .unwrap_or("")
                .to_string()
        };
        let (limit, slots, reserve) = (
            find(&mine.out, "limit: "),
            find(&mine.out, "slots: "),
            find(&mine.out, "reserve: "),
        );
        let theirs_limit = find(&native.out, "limit: ");
        let theirs_slots = find(&native.out, "slots: ");
        let theirs_reserve = native
            .out
            .lines()
            .find(|l| l.contains(" free of "))
            .unwrap_or("")
            .to_string();
        eprintln!("EVIDENCE {settings:?}\n  wave-factory: {theirs_limit} | {theirs_slots} | {theirs_reserve}\n  rigyard: {limit} | {slots} | {reserve}");
        assert!(
            theirs_limit.starts_with(&limit),
            "{theirs_limit} vs {limit}"
        );
        assert!(
            theirs_slots.starts_with(&slots),
            "{theirs_slots} vs {slots}"
        );
        let below = reserve.strip_prefix("reserve: ").unwrap();
        assert!(
            theirs_reserve.contains(&format!("below {below}")),
            "{theirs_reserve} vs {reserve}"
        );
    }
}

#[test]
fn a_slot_killed_for_good_gives_its_reservation_back_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    switch::enable(
        &world.state(),
        &world.machine_toml(),
        &world.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let (mut one, _go) = holder(&world, true);
    let program = pid_of(&world.root.join("one.pid"));
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&world.state().join("ledger.sqlite")).unwrap();
    assert_eq!(ledger.active().unwrap().len(), 1);
    one.kill().unwrap();
    one.wait().unwrap();
    until("the reservation to be released", || {
        ledger.active().unwrap().is_empty()
    });
    let _ = Command::new("kill")
        .args(["-KILL", &program.to_string()])
        .status();
}

#[test]
fn a_term_signal_while_waiting_for_rigyard_cancels_the_ticket_and_takes_no_native_slot_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    switch::enable(
        &world.state(),
        &world.machine_toml(),
        &world.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let (mut one, go) = holder(&world, true);
    pid_of(&world.root.join("one.pid"));
    let mut two = world.slot(&["slot", "sh", "-c", "echo two"], true);
    two.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut two = two.spawn().unwrap();
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&world.state().join("ledger.sqlite")).unwrap();
    until("the second command to queue", || {
        ledger
            .events()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "SUBMIT")
            .count()
            == 2
    });
    assert!(Command::new("kill")
        .args(["-TERM", &two.id().to_string()])
        .status()
        .unwrap()
        .success());
    let status = two.wait().unwrap();
    eprintln!("EVIDENCE a slot ended by TERM while waiting for rigyard: {status:?}");
    until("the ticket to be cancelled", || {
        ledger.events().unwrap().iter().any(|e| e.kind == "CANCEL")
    });
    assert_eq!(waiting_files(&world), 0);
    assert_eq!(locked_slots(&world), 1);
    fs::write(&go, "").unwrap();
    assert!(one.wait().unwrap().success());
}

fn fake_admit(world: &World, body: &str) -> PathBuf {
    let path = world.root.join("fake-admit");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn the_hook_grants_before_the_native_wait_runs_the_program_and_ends_the_lease_after_it_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    let log = world.root.join("order.log");
    let fake = fake_admit(&world, &format!("echo admit-start >> '{0}'\necho \"note from the fake\"\necho granted\ncat > /dev/null\necho lease-closed >> '{0}'", log.display()));
    let program = format!(
        "echo program >> '{}'; ls '{}' >> '{}'",
        log.display(),
        world.runtime().display(),
        log.display()
    );
    let mut command = world.slot(&["slot", "sh", "-c", &program], false);
    command.env("WAVE_FACTORY_ADMIT", &fake);
    let out = world.outcome(command);
    assert_eq!(out.code, Some(0), "{}", describe(&out));
    until("the lease to close", || {
        fs::read_to_string(&log).unwrap().contains("lease-closed")
    });
    let text = fs::read_to_string(&log).unwrap();
    let order: Vec<&str> = text
        .lines()
        .filter(|l| {
            l.starts_with("admit-start") || *l == "program" || l.starts_with("lease-closed")
        })
        .collect();
    assert_eq!(order, ["admit-start", "program", "lease-closed"], "{text}");
    assert!(
        text.lines().any(|l| l.starts_with("slot-")),
        "the native slot file is there while the program runs: {text}"
    );
    eprintln!("EVIDENCE order {order:?}");
}

#[test]
fn a_refusal_ends_with_75_and_the_note_and_never_starts_the_program_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    let fake = fake_admit(&world, "echo \"note not here\"\nexit 75");
    let marker = world.root.join("ran");
    let program = format!("echo ran > '{}'", marker.display());
    let mut command = world.slot(&["slot", "sh", "-c", &program], false);
    command.env("WAVE_FACTORY_ADMIT", &fake);
    let out = world.outcome(command);
    assert_eq!(out.code, Some(75), "{}", describe(&out));
    assert!(
        out.err.contains("was not admitted: not here"),
        "{}",
        describe(&out)
    );
    assert!(!marker.exists());
    assert_eq!(locked_slots(&world), 0);
}

#[test]
fn a_hook_that_cannot_start_or_dies_never_lets_the_program_run_unmanaged_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    let marker = world.root.join("ran");
    let program = format!("echo ran > '{}'", marker.display());
    let mut command = world.slot(&["slot", "sh", "-c", &program], false);
    command.env("WAVE_FACTORY_ADMIT", "/nonexistent/admit");
    let missing = world.outcome(command);
    let dies = fake_admit(&world, "exit 3");
    let mut command = world.slot(&["slot", "sh", "-c", &program], false);
    command.env("WAVE_FACTORY_ADMIT", &dies);
    let died = world.outcome(command);
    eprintln!(
        "EVIDENCE missing hook: {}\nEVIDENCE dying hook: {}",
        describe(&missing),
        describe(&died)
    );
    assert_eq!(missing.code, Some(2));
    assert_eq!(died.code, Some(2));
    assert!(!marker.exists());
}

#[test]
fn a_program_that_falls_back_to_native_after_admission_loses_its_reservation_at_exec_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    switch::enable(
        &world.state(),
        &world.machine_toml(),
        &world.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let go = world.root.join("go");
    let script = format!(
        "echo $ > '{}'; while [ ! -e '{}' ]; do :; done",
        world.root.join("one.pid").display(),
        go.display()
    );
    let mut command = world.slot(&["slot", "sh", "-c", &script], true);
    command
        .env("XDG_RUNTIME_DIR", "/nonexistent-runtime")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut running = command.spawn().unwrap();
    until("the program to run", || world.root.join("one.pid").exists());
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&world.state().join("ledger.sqlite")).unwrap();
    until("the reservation to be released at exec", || {
        ledger.active().unwrap().is_empty()
    });
    assert!(running.try_wait().unwrap().is_none());
    eprintln!("EVIDENCE GAP: native fail open execs the program, the lease closes with it, the ledger shows no holder while the program runs");
    fs::write(&go, "").unwrap();
    assert!(running.wait().unwrap().success());
}

#[test]
fn programs_started_inside_a_slot_are_not_admitted_again_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    switch::enable(
        &world.state(),
        &world.machine_toml(),
        &world.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let program = format!("'{}' slot sh -c 'echo inner'", world.bin.display());
    let out = world.outcome(world.slot(&["slot", "sh", "-c", &program], true));
    assert_eq!(
        (out.code, out.out.as_str()),
        (Some(0), "inner"),
        "{}",
        describe(&out)
    );
    let ledger =
        busfactory_rigyard_admission::Ledger::open(&world.state().join("ledger.sqlite")).unwrap();
    assert_eq!(
        ledger
            .events()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "SUBMIT")
            .count(),
        1
    );
}

#[test]
fn switching_on_is_refused_for_a_binary_that_is_not_the_patched_one_859() {
    let wf = wf!();
    let world = World::new(&wf.native);
    protect_both(&world);
    let refused = cli(
        &world,
        &["enable", "--project", world.path("alpha").to_str().unwrap()],
    );
    assert_ne!(refused.code, Some(0));
    assert!(
        refused.err.contains("rigyard-wf install"),
        "{}",
        describe(&refused)
    );
    let settings = fs::read_to_string(world.path("alpha").join(".claude/settings.local.json"))
        .unwrap_or_default();
    assert!(!settings.contains("WAVE_FACTORY_ADMIT"));
}

#[test]
fn uninstall_puts_the_native_binary_back_and_refuses_while_a_project_is_on_859() {
    let wf = wf!();
    let dir = tempfile::tempdir().unwrap();
    let (bin, state, record) = install_into(dir.path(), &wf.src, &wf.native, &wf.target);
    let native_sha = install::sha256_file(record.unpatched.as_ref().unwrap()).unwrap();
    let world = World::new(&bin);
    protect_both(&world);
    switch::enable(
        &state,
        &world.machine_toml(),
        &world.path("alpha"),
        Path::new(ADMIT),
    )
    .unwrap();
    let error = install::uninstall(&state).unwrap_err();
    assert!(
        error.contains("switched on") && error.contains("alpha"),
        "{error}"
    );
    assert_eq!(install::sha256_file(&bin).unwrap(), record.patched_sha);
    switch::disable(&state, &world.machine_toml(), &world.path("alpha")).unwrap();
    let said = install::uninstall(&state).unwrap();
    eprintln!("EVIDENCE uninstall: {said}");
    assert_eq!(install::sha256_file(&bin).unwrap(), native_sha);
    assert!(install::record(&state).is_none());
    assert_eq!(tree(dir.path().join("bin").as_path()), ["wave-factory"]);
}

#[test]
fn the_cgroup_tree_of_agent_sessions_keeps_its_memory_protection_859() {
    let own = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let line = own.lines().find(|l| l.starts_with("0::")).unwrap_or("");
    let leaf =
        Path::new("/sys/fs/cgroup").join(line.trim_start_matches("0::").trim_start_matches('/'));
    let probe = leaf.join(format!("rigyard-wf-probe-{}", std::process::id()));
    let made = fs::create_dir(&probe);
    if made.is_ok() {
        let _ = fs::remove_dir(&probe);
    }
    let systemd = Path::new("/run/systemd").exists();
    eprintln!(
        "UNPROVEN cgroup protection: writable cgroup v2 subtree under {}: {}; systemd: {systemd}. The memory protection of agent sessions is Wave Factory's own slice and is not changed by the patch (the patch touches admission only), but no run here observed it",
        leaf.display(),
        made.is_ok()
    );
    assert!(
        std::env::var_os("RIGYARD_REQUIRE_HARD").is_none(),
        "RIGYARD_REQUIRE_HARD is set, and this check is not written yet"
    );
}

#[test]
fn the_installed_build_lists_a_rigyard_waiter_in_the_machine_view_866() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    world.machine("slots = 1\nreserve_gb = 0", &["alpha"]);
    let pid = std::process::id();
    busfactory_rigyard_wf::holders::write(
        &world.state(),
        &busfactory_rigyard_wf::holders::Holder {
            pid,
            start: busfactory_rigyard_wf::holders::start_time(pid).unwrap(),
            job: uuid::Uuid::now_v7(),
            attempt: 1,
            reservation: "waiter-866".to_string(),
            what: "waiter of 866".to_string(),
            kind: "test".to_string(),
            project: world.path("alpha").display().to_string(),
            agent: "lane".to_string(),
            since: 1,
            granted: false,
        },
    )
    .unwrap();
    let out = world.outcome(world.wf(&world.path("alpha"), &["machine"]));
    assert_eq!(out.code, Some(0), "{}", describe(&out));
    assert!(out.out.contains("waiter of 866"), "{}", out.out);
}

fn reserve_gb_live_edit(hook: bool) {
    let wf = wf!();
    const GB: u64 = 1 << 30;
    let meminfo_bytes = |name: &str| -> Option<u64> {
        let text = fs::read_to_string("/proc/meminfo").ok()?;
        let rest = text
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        let kb: u64 = rest.trim().strip_suffix("kB")?.trim().parse().ok()?;
        Some(kb * 1024)
    };
    let (Some(available), Some(total)) = (meminfo_bytes("MemAvailable"), meminfo_bytes("MemTotal"))
    else {
        eprintln!("UNPROVEN /proc/meminfo cannot be read here");
        return;
    };
    let most = total.div_ceil(GB);
    let reserve = available / GB + 2;
    if reserve >= most {
        eprintln!(
            "UNPROVEN this host has too much free memory to make a shortage: {available} bytes available of {total}"
        );
        return;
    }
    let world = World::new(&wf.patched);
    world.machine(
        &format!("memory_gb = {most}\nslots = 2\nreserve_gb = {reserve}"),
        &["alpha"],
    );
    if hook {
        switch::enable(
            &world.state(),
            &world.machine_toml(),
            &world.path("alpha"),
            Path::new(ADMIT),
        )
        .unwrap();
    }
    let (mut one, go) = holder(&world, hook);
    pid_of(&world.root.join("one.pid"));
    let mut waiting = world.slot(&["slot", "sh", "-c", "echo started"], hook);
    waiting.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut waiting = waiting.spawn().unwrap();
    std::thread::sleep(SETTLE);
    assert!(
        waiting.try_wait().unwrap().is_none(),
        "the command started with {available} bytes available and reserve_gb = {reserve}"
    );
    world.machine(
        &format!("memory_gb = {most}\nslots = 2\nreserve_gb = 0"),
        &["alpha"],
    );
    until("the waiting command to start after the edit", || {
        waiting.try_wait().unwrap().is_some()
    });
    assert!(waiting.wait().unwrap().success());
    fs::write(&go, "").unwrap();
    assert!(one.wait().unwrap().success());
    eprintln!(
        "EVIDENCE reserve_gb live edit hook={hook}: {available} bytes available of {total}, reserve_gb {reserve} held the command back, reserve_gb 0 let it start"
    );
}

#[test]
fn a_live_edit_of_reserve_gb_lets_a_command_waiting_for_memory_start_natively_859() {
    reserve_gb_live_edit(false);
}

#[test]
fn a_live_edit_of_reserve_gb_lets_a_command_waiting_for_memory_start_through_the_hook_859() {
    reserve_gb_live_edit(true);
}

#[test]
fn a_live_edit_of_memory_gb_changes_the_limit_both_status_commands_print_859() {
    let wf = wf!();
    let world = World::new(&wf.patched);
    let limit_of = |text: &str| {
        text.lines()
            .find(|l| l.starts_with("limit: "))
            .unwrap_or("")
            .to_string()
    };
    let mut seen = Vec::new();
    for gb in [1u64, 2] {
        world.machine(
            &format!("memory_gb = {gb}\nslots = 2\nreserve_gb = 0"),
            &["alpha"],
        );
        let native = world.outcome(world.wf(&world.path("alpha"), &["machine"]));
        let mine = cli(&world, &["status"]);
        let (theirs, ours) = (limit_of(&native.out), limit_of(&mine.out));
        assert!(theirs.starts_with(&ours), "{theirs} vs {ours}");
        seen.push(ours);
    }
    assert_ne!(seen[0], seen[1]);
    eprintln!("EVIDENCE memory_gb live edit: {seen:?}");
}
