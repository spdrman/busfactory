#![cfg(target_os = "linux")]

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_wf::switch;
use tempfile::TempDir;

const REDS_HEAD: &str = "# Known reds\n\n| test | message | class | owner | first | last | due | state |\n|---|---|---|---|---|---|---|---|\n";
const CHANGES: &str =
    "# Changes\n\n## 0.2.0\n\nReads nested lists.\n\n## 0.1.0\n\nThe first one.\n";
const TINY_TESTS: &str =
    "#[test]\nfn passes() {}\n#[test]\n#[ignore]\nfn fails() { assert_eq!(1, 2); }\n";
const WARNING: &str = "pub fn warn() { let unused = 1; }\n";
const RELEASE: &str = "[release]\nbuild = \"mkdir -p target/dist && grep ^version Cargo.toml > target/dist/tiny.txt\"\nartifacts = [\"target/dist/*.txt\"]\n";
const GREEN: &str = "[[precheck]]\nname = \"check\"\nrun = \"cargo check --offline -q\"\n[[gate.a]]\nname = \"build\"\nrun = \"cargo build --offline -q\"\n[[gate.a]]\nname = \"tests\"\nrun = \"cargo test --offline -q\"\n[[gate.b]]\nname = \"release build\"\nrun = \"cargo build --offline -q --release\"\n[[device]]\nname = \"phone\"\n";
const RED: &str = "[[gate.a]]\nname = \"tests\"\nrun = \"cargo test --offline -q --test it -- --ignored fails\"\n[[gate.a]]\nname = \"lint\"\nrun = \"cargo build --offline -q --manifest-path warn/Cargo.toml\"\n[[gate.b]]\nname = \"build\"\nrun = \"cargo build --offline -q\"\n";
const WAVE: &str = "001-parser";
const EXTRA: &str = "factory: rigyard: ";

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn build_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.parent().unwrap().parent().unwrap().to_path_buf()
}

struct Bins {
    native: PathBuf,
    patched: PathBuf,
    viewer: PathBuf,
}

fn bins() -> Option<Bins> {
    let found = (
        var("RIGYARD_WF_NATIVE"),
        var("RIGYARD_WF_PATCHED"),
        var("RIGYARD_WF_VIEWER"),
    );
    if let (Some(native), Some(patched), Some(viewer)) = found {
        return Some(Bins {
            native,
            patched,
            viewer,
        });
    }
    assert!(
        std::env::var_os("RIGYARD_WF_REQUIRE").is_none(),
        "RIGYARD_WF_NATIVE, RIGYARD_WF_PATCHED and RIGYARD_WF_VIEWER have to be set"
    );
    eprintln!("UNPROVEN no pinned Wave Factory builds were given");
    None
}

macro_rules! bins {
    () => {
        match bins() {
            Some(bins) => bins,
            None => return,
        }
    };
}

struct Outcome {
    code: Option<i32>,
    signal: Option<i32>,
    out: String,
    err: String,
}

struct World {
    dir: TempDir,
    root: PathBuf,
    bin: PathBuf,
    hooked: bool,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn hide_hex(text: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.len() >= 12 {
            out.push_str("<hex>");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_ascii_digit() || ('a'..='f').contains(&c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn hide_times(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.lines() {
        let mut line = line.to_string();
        if let Some(at) = line.find("finished in ") {
            line = format!("{}finished in <time>", &line[..at]);
        }
        if line.starts_with("factory: step ") && line.ends_with(" s") {
            if let Some(at) = line.rfind(", ") {
                line = format!("{}, <time> s", &line[..at]);
            }
        }
        if let Some(at) = line.find("alpha-") {
            let after = &line[at + 6..];
            let hash: usize = after.chars().take_while(|c| c.is_ascii_hexdigit()).count();
            line = format!("{}alpha-<hash>{}", &line[..at], &after[hash..]);
        }
        lines.push(line);
    }
    lines.join("\n")
}

impl World {
    fn new(bin: &Path, hooked: bool, config: &str) -> World {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        for folder in [
            "bin",
            "run",
            "state",
            "config/wave-factory",
            "cargo",
            "claude",
        ] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        fs::write(
            base.join("gitconfig"),
            "[user]\nname = alice\nemail = alice@example.com\n[init]\ndefaultBranch = main\n[core]\nexcludesFile = /dev/null\nattributesFile = /dev/null\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(bin, base.join("bin/wave-factory")).unwrap();
        let world = World {
            root: base.join("alpha"),
            dir,
            bin: bin.to_path_buf(),
            hooked,
        };
        fs::create_dir_all(&world.root).unwrap();
        world.git(&world.root, &["init", "--quiet"]);
        write(
            &world.root.join("wave-factory.toml"),
            &format!("[project]\nname = \"alpha\"\n[areas.core]\npaths = [\"src/\"]\n[areas.docs]\npaths = [\"docs/\"]\n[gate]\nmin_free_gb = 0\n{config}"),
        );
        write(&world.root.join("factory/KNOWN-REDS.md"), REDS_HEAD);
        write(
            &world.root.join("Cargo.toml"),
            "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        );
        write(&world.root.join("src/lib.rs"), "pub fn two() -> u8 { 2 }\n");
        write(&world.root.join("tests/it.rs"), TINY_TESTS);
        write(
            &world.root.join("warn/Cargo.toml"),
            "[package]\nname = \"warn\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        );
        write(&world.root.join("warn/src/lib.rs"), WARNING);
        write(&world.root.join("CHANGELOG.md"), CHANGES);
        write(&world.root.join(".gitignore"), "target/\n.claude/\n");
        for manifest in ["Cargo.toml", "warn/Cargo.toml"] {
            let mut lock = Command::new("cargo");
            lock.current_dir(&world.root).args([
                "generate-lockfile",
                "--offline",
                "--manifest-path",
                manifest,
            ]);
            world.prepare(&mut lock);
            assert!(lock.output().unwrap().status.success());
        }
        world.git(&world.root, &["add", "--all"]);
        world.git(&world.root, &["commit", "--quiet", "-m", "start"]);
        let lane = base.join("alpha-lane-1");
        world.git(
            &world.root,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "lane-1",
                lane.to_str().unwrap(),
            ],
        );
        let machine = format!(
            "slots = 4\nreserve_gb = 0\n[[project]]\npath = \"{}\"\n",
            world.root.display()
        );
        fs::write(base.join("config/wave-factory/machine.toml"), machine).unwrap();
        if hooked {
            switch::enable(
                &world.state(),
                &world.machine_toml(),
                &world.root,
                &build_dir().join("rigyard-wf-admit"),
            )
            .unwrap();
        }
        world
    }

    fn base(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.base().join("state/rigyard/wf")
    }

    fn machine_toml(&self) -> PathBuf {
        self.base().join("config/wave-factory/machine.toml")
    }

    fn prepare(&self, command: &mut Command) {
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
            "DBUS_SESSION_BUS_ADDRESS",
        ] {
            command.env_remove(key);
        }
        let base = self.base();
        let path = std::env::var("PATH").unwrap();
        command
            .env("PATH", format!("{}:{path}", base.join("bin").display()))
            .env("XDG_STATE_HOME", base.join("state"))
            .env("XDG_CONFIG_HOME", base.join("config"))
            .env("XDG_RUNTIME_DIR", base.join("run"))
            .env("WAVE_FACTORY_SLICE", "app-wavefactorytest.slice")
            .env("GIT_CONFIG_GLOBAL", base.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("CARGO_HOME", base.join("cargo"))
            .env("CARGO_NET_OFFLINE", "true")
            .stdin(Stdio::null());
        if self.hooked {
            command
                .env("WAVE_FACTORY_ADMIT", build_dir().join("rigyard-wf-admit"))
                .env("WAVE_FACTORY_PROJECT", &self.root);
        }
    }

    fn git(&self, at: &Path, args: &[&str]) -> String {
        let mut git = Command::new("git");
        git.current_dir(at).args(args);
        self.prepare(&mut git);
        git.env_remove("WAVE_FACTORY_ADMIT");
        let out = git.output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn wf(&self, at: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(&self.bin);
        command.current_dir(at).args(args);
        self.prepare(&mut command);
        command
    }

    fn shell(&self, at: &Path, line: &str) -> Command {
        self.wf(at, &["shell", "--", line])
    }

    fn normal(&self, text: &str) -> String {
        let text = text.replace(self.base().to_str().unwrap(), "<W>");
        let text = text.replace(self.bin.to_str().unwrap(), "<wave-factory>");
        hide_hex(&hide_times(&text))
    }

    fn outcome(&self, mut command: Command) -> Outcome {
        let out = command.output().unwrap();
        let err = self.normal(&String::from_utf8_lossy(&out.stderr));
        let err: Vec<&str> = err.lines().filter(|l| !l.starts_with(EXTRA)).collect();
        Outcome {
            code: out.status.code(),
            signal: out.status.signal(),
            out: self.normal(&String::from_utf8_lossy(&out.stdout)),
            err: err.join("\n"),
        }
    }

    fn write(&self, path: &str, text: &str) {
        write(&self.root.join(path), text);
    }

    fn commit(&self, message: &str) {
        self.git(&self.root, &["add", "--all"]);
        self.git(&self.root, &["commit", "--quiet", "-m", message]);
    }

    fn fake(&self, name: &str, script: &str) {
        let file = self.base().join("bin").join(name);
        fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn run_folder(&self, name: &str) -> PathBuf {
        fn walk(at: &Path, name: &str) -> Option<PathBuf> {
            for entry in fs::read_dir(at).ok()? {
                let path = entry.ok()?.path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|n| n == name)
                        && path.join("run.json").is_file()
                    {
                        return Some(path);
                    }
                    if let Some(found) = walk(&path, name) {
                        return Some(found);
                    }
                }
            }
            None
        }
        walk(&self.base().join("state"), name).unwrap_or_else(|| panic!("no run folder {name}"))
    }

    fn record(&self, name: &str) -> serde_json::Value {
        let text = fs::read_to_string(self.run_folder(name).join("run.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn ledger(&self) -> Ledger {
        Ledger::open(&self.state().join("ledger.sqlite")).unwrap()
    }

    fn events(&self, kind: &str) -> usize {
        self.ledger()
            .events()
            .unwrap()
            .iter()
            .filter(|e| e.kind == kind)
            .count()
    }
}

fn steps_of(record: &serde_json::Value) -> Vec<(String, String, i64, i64)> {
    record["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["name"].as_str().unwrap().to_string(),
                s["run"].as_str().unwrap().to_string(),
                s["exit"].as_i64().unwrap(),
                s["warnings"].as_i64().unwrap(),
            )
        })
        .collect()
}

struct Pair {
    native: World,
    rig: World,
}

impl Pair {
    fn new(bins: &Bins, config: &str) -> Pair {
        Pair {
            native: World::new(&bins.native, false, config),
            rig: World::new(&bins.patched, true, config),
        }
    }

    fn same(&self, label: &str, line: &str) -> Outcome {
        self.same_in(label, line, "")
    }

    fn same_in(&self, label: &str, line: &str, folder: &str) -> Outcome {
        let at = |w: &World| {
            if folder.is_empty() {
                w.root.clone()
            } else {
                w.base().join(folder)
            }
        };
        let native = self
            .native
            .outcome(self.native.shell(&at(&self.native), line));
        let rig = self.rig.outcome(self.rig.shell(&at(&self.rig), line));
        let show = |o: &Outcome| {
            format!(
                "code={:?} signal={:?}\n--- out\n{}\n--- err\n{}",
                o.code, o.signal, o.out, o.err
            )
        };
        assert_eq!(show(&native), show(&rig), "{label}: the verdicts differ");
        let last = native.out.lines().last().unwrap_or("").to_string();
        println!("VERDICT|{label}|{:?}|{last}", native.code);
        native
    }
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("gave up waiting for {what}");
}

fn rigyard(bin: &str) -> PathBuf {
    build_dir().join(bin)
}

fn verify(rig: &World, args: &[&str]) -> (Option<i32>, String) {
    let journal = rig.base().join("journal.sqlite");
    let mut command = Command::new(rigyard("rigyard-verify"));
    command
        .args(args)
        .args(["--journal", journal.to_str().unwrap()])
        .args(["--root", rig.root.to_str().unwrap()]);
    rig.prepare(&mut command);
    let out = command.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

#[test]
fn prechecks_and_lane_work_give_the_native_verdicts_through_admission_864() {
    let bins = bins!();
    let pair = Pair::new(&bins, GREEN);
    pair.same("precheck main", "wave-factory precheck");
    pair.same_in("precheck lane", "wave-factory precheck", "alpha-lane-1");
    pair.same_in(
        "lane work cargo test",
        "cargo test --offline -q",
        "alpha-lane-1",
    );
    pair.same("lane work cargo build", "cargo build --offline -q");
    let admitted = pair.rig.events("ADMIT");
    println!("EVIDENCE admissions in the hooked world: {admitted}");
    assert!(admitted >= 3, "{admitted}");
    assert_eq!(pair.rig.events("SUBMIT"), admitted);
    assert!(pair.rig.ledger().active().unwrap().is_empty());
    assert!(!pair.native.state().join("ledger.sqlite").exists());
}

#[test]
fn gate_a_and_gate_b_give_the_native_verdict_the_same_records_and_bound_receipts_864() {
    let bins = bins!();
    let pair = Pair::new(&bins, GREEN);
    let a = pair.same("gate a", &format!("wave-factory gate a --wave {WAVE}"));
    let b = pair.same("gate b", &format!("wave-factory gate b --wave {WAVE}"));
    assert_eq!(a.code, Some(0), "{}{}", a.out, a.err);
    assert_eq!(b.code, Some(0), "{}{}", b.out, b.err);
    for name in ["gate-a", "gate-b"] {
        let native = steps_of(&pair.native.record(name));
        let rig = steps_of(&pair.rig.record(name));
        assert_eq!(native, rig, "{name}: the step records differ");
        println!("RECORD|{name}|{native:?}");
    }
    assert!(pair.rig.events("ADMIT") >= 4);
    assert!(pair.rig.ledger().active().unwrap().is_empty());
    let folder = pair.rig.run_folder("gate-a");
    let bound = verify(&pair.rig, &["bind", "--run", folder.to_str().unwrap()]);
    assert_eq!(bound.0, Some(0), "{}", bound.1);
    let bundle = folder.join("rigyard-evidence.json");
    let checked = verify(
        &pair.rig,
        &["recheck", "--bundle", bundle.to_str().unwrap()],
    );
    assert_eq!(checked.0, Some(0), "{}", checked.1);
    println!("RECHECK|fresh|{}", checked.1.trim());
    let names: Vec<String> = pair.rig.record("gate-a")["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    let text = fs::read_to_string(&bundle).unwrap();
    let bundle: serde_json::Value = serde_json::from_str(&text).unwrap();
    let required: Vec<String> = bundle["binding"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        required, names,
        "the required step list is what Wave Factory ran"
    );
    pair.rig.write("src/lib.rs", "pub fn two() -> u8 { 3 }\n");
    pair.rig.commit("change");
    let stale = verify(
        &pair.rig,
        &[
            "recheck",
            "--bundle",
            folder.join("rigyard-evidence.json").to_str().unwrap(),
        ],
    );
    assert_eq!(stale.0, Some(1), "{}", stale.1);
    assert!(stale.1.contains("input_changed"), "{}", stale.1);
    println!(
        "RECHECK|after a new commit|{}",
        stale.1.trim().replace('\n', " / ")
    );
}

#[test]
fn red_and_warning_gates_are_red_in_both_and_the_bound_receipts_are_rejected_864() {
    let bins = bins!();
    let pair = Pair::new(&bins, RED);
    let a = pair.same("gate a red", &format!("wave-factory gate a --wave {WAVE}"));
    assert_eq!(a.code, Some(1), "{}{}", a.out, a.err);
    let native = steps_of(&pair.native.record("gate-a"));
    let rig = steps_of(&pair.rig.record("gate-a"));
    assert_eq!(native, rig);
    println!("RECORD|gate-a red|{native:?}");
    let folder = pair.rig.run_folder("gate-a");
    let bound = verify(&pair.rig, &["bind", "--run", folder.to_str().unwrap()]);
    assert_eq!(bound.0, Some(0), "{}", bound.1);
    let bundle = folder.join("rigyard-evidence.json");
    let checked = verify(
        &pair.rig,
        &["recheck", "--bundle", bundle.to_str().unwrap()],
    );
    assert_eq!(checked.0, Some(1), "{}", checked.1);
    assert!(checked.1.contains("run_failed"), "{}", checked.1);
    assert!(checked.1.contains("step_not_succeeded"), "{}", checked.1);
    println!("RECHECK|red gate|{}", checked.1.trim().replace('\n', " / "));
    pair.same("gate b", &format!("wave-factory gate b --wave {WAVE}"));
}

#[test]
fn a_gate_step_that_warns_is_red_in_both_and_rejected_even_with_exit_zero_864() {
    let bins = bins!();
    let config = "[[gate.a]]\nname = \"lint\"\nrun = \"cargo build --offline -q --manifest-path warn/Cargo.toml\"\n";
    let pair = Pair::new(&bins, config);
    let a = pair.same(
        "gate a warnings",
        &format!("wave-factory gate a --wave {WAVE}"),
    );
    assert_eq!(a.code, Some(1), "{}{}", a.out, a.err);
    let steps = steps_of(&pair.rig.record("gate-a"));
    let lint = steps.iter().find(|s| s.0 == "lint").unwrap();
    assert_eq!(lint.2, 0);
    assert!(lint.3 > 0);
    let folder = pair.rig.run_folder("gate-a");
    assert_eq!(
        verify(&pair.rig, &["bind", "--run", folder.to_str().unwrap()]).0,
        Some(0)
    );
    let bundle = folder.join("rigyard-evidence.json");
    let checked = verify(
        &pair.rig,
        &["recheck", "--bundle", bundle.to_str().unwrap()],
    );
    assert_eq!(checked.0, Some(1), "{}", checked.1);
    assert!(checked.1.contains("step_warnings"), "{}", checked.1);
    println!(
        "RECHECK|exit 0 with warnings|{}",
        checked.1.trim().replace('\n', " / ")
    );
}

#[test]
fn flaky_reruns_give_the_native_verdicts_864() {
    let bins = bins!();
    let pair = Pair::new(&bins, GREEN);
    let flaky = "echo x >> count; [ $(wc -l < count) != 2 ]";
    let verdict = pair.same(
        "reds rerun flaky",
        &format!("wave-factory reds rerun sh -c '{flaky}'"),
    );
    assert_eq!(verdict.code, Some(1), "{}{}", verdict.out, verdict.err);
    assert!(
        verdict.out.contains("real: green only 2 of 3"),
        "{}",
        verdict.out
    );
    let steady = pair.same(
        "reds rerun steady",
        "wave-factory reds rerun cargo test --offline -q --test it passes",
    );
    assert_eq!(steady.code, Some(0), "{}{}", steady.out, steady.err);
    assert!(steady.out.contains("load: green 3 of 3"), "{}", steady.out);
    assert!(pair.rig.events("ADMIT") >= 3);
}

#[test]
fn release_dry_gives_the_native_verdict_and_publish_without_the_owners_words_is_refused_the_same_864(
) {
    let bins = bins!();
    let config = format!("[[gate.a]]\nname = \"tests\"\nrun = \"true\"\n{RELEASE}");
    let pair = Pair::new(&bins, &config);
    for w in [&pair.native, &pair.rig] {
        let remotes = w.base().join("remotes");
        let remote = remotes.join("alice/tiny.git");
        w.fake(
            "ssh",
            &format!(
                "[ \"$1\" = -G ] && echo hostname github.example && exit 0\nfor last; do :; done\ncd '{}' && exec sh -c \"$last\"",
                remotes.display()
            ),
        );
        w.git(
            &w.root,
            &["init", "--quiet", "--bare", remote.to_str().unwrap()],
        );
        w.git(
            &w.root,
            &["remote", "add", "origin", "git@github-work:alice/tiny.git"],
        );
        w.git(&w.root, &["push", "--quiet", "origin", "main"]);
        w.fake("gh", "[ \"$1\" = --version ] && exit 0\nexit 0");
    }
    let gated = pair.same(
        "gate a for the release",
        &format!("wave-factory gate a --wave {WAVE}"),
    );
    assert_eq!(gated.code, Some(0), "{}{}", gated.out, gated.err);
    let dry = pair.same("release dry", "wave-factory release dry 0.2.0");
    assert_eq!(dry.code, Some(0), "{}{}", dry.out, dry.err);
    assert!(dry.out.contains("GREEN"), "{}", dry.out);
    let before = |w: &World| {
        (
            w.git(&w.root, &["show-ref"]),
            w.git(&w.root, &["status", "--porcelain"]),
        )
    };
    let (native_before, rig_before) = (before(&pair.native), before(&pair.rig));
    let publish = pair.same(
        "release publish without the owner's words",
        "wave-factory release publish 0.2.0",
    );
    assert_ne!(publish.code, Some(0), "{}{}", publish.out, publish.err);
    assert_eq!(
        before(&pair.native).0.lines().count(),
        native_before.0.lines().count()
    );
    assert_eq!(before(&pair.rig), rig_before);
    assert_eq!(before(&pair.native).1, native_before.1);
}

fn snapshot_machine(port: &str) -> serde_json::Value {
    let out = Command::new("curl")
        .args(["-sN", "-m", "3", &format!("http://{port}/api/live")])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let data = text
        .lines()
        .find_map(|l| l.strip_prefix("data: "))
        .unwrap_or_else(|| panic!("no snapshot frame in {text:?}"));
    let value: serde_json::Value = serde_json::from_str(data).unwrap();
    value["machine"].clone()
}

fn viewer_of(world: &World, viewer: &Path) -> (Child, String) {
    let mut command = Command::new(viewer);
    command
        .args(["--project", world.root.to_str().unwrap(), "--port", "0"])
        .args([
            "--claude-dir",
            world.base().join("claude").to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    world.prepare(&mut command);
    command.stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line
        .trim()
        .strip_prefix("wave-viewer: http://")
        .and_then(|rest| rest.strip_suffix('/'))
        .unwrap_or_else(|| panic!("the viewer said {line:?}"))
        .to_string();
    (child, port)
}

fn places(machine: &serde_json::Value, key: &str) -> Vec<(String, String)> {
    machine[key]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|p| {
                    (
                        p["who"].as_str().unwrap_or("").to_string(),
                        p["what"].as_str().unwrap_or("").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn queue_scene(world: &World, viewer: &Path) -> (serde_json::Value, serde_json::Value, String) {
    let hold = "touch held; while [ ! -e release ]; do sleep 0.05; done";
    let mut first = world.wf(&world.root, &["slot", "sh", "-c", hold]);
    first.stdout(Stdio::null()).stderr(Stdio::null());
    let mut first = first.spawn().unwrap();
    until("the first program to hold the slot", || {
        world.root.join("held").exists()
    });
    let mut second = world.wf(&world.root, &["slot", "sh", "-c", "touch second"]);
    second.stdout(Stdio::null()).stderr(Stdio::null());
    let mut second = second.spawn().unwrap();
    if world.hooked {
        until("the second program to wait in the ledger", || {
            world.events("SUBMIT") == 2 && world.events("ADMIT") == 1
        });
    } else {
        std::thread::sleep(Duration::from_millis(1500));
    }
    assert!(!world.root.join("second").exists());
    let text = {
        let mut command = world.wf(&world.root, &["machine"]);
        let out = command.output().unwrap();
        world.normal(&String::from_utf8_lossy(&out.stdout))
    };
    let (mut viewer_child, port) = viewer_of(world, viewer);
    let machine = snapshot_machine(&port);
    let _ = viewer_child.kill();
    let _ = viewer_child.wait();
    fs::write(world.root.join("release"), "").unwrap();
    first.wait().unwrap();
    second.wait().unwrap();
    assert!(world.root.join("second").exists());
    let (mut viewer_child, port) = viewer_of(world, viewer);
    let after = snapshot_machine(&port);
    let _ = viewer_child.kill();
    let _ = viewer_child.wait();
    (machine, after, text)
}

#[test]
fn the_viewer_and_machine_show_the_same_queue_in_both_modes_864() {
    let bins = bins!();
    let config = GREEN;
    let native = World::new(&bins.native, false, config);
    let rig = World::new(&bins.patched, true, config);
    for w in [&native, &rig] {
        let machine = format!(
            "slots = 1\nreserve_gb = 0\n[[project]]\npath = \"{}\"\n",
            w.root.display()
        );
        fs::write(w.machine_toml(), machine).unwrap();
    }
    let (n_machine, n_after, n_text) =
        queue_scene(&native, &bins.native.with_file_name("wave-viewer"));
    let (r_machine, r_after, r_text) = queue_scene(&rig, &bins.viewer);
    let shape = |m: &serde_json::Value| (places(m, "holding").len(), places(m, "waiting").len());
    println!(
        "VIEWER|native|holding,waiting={:?}|{}",
        shape(&n_machine),
        n_machine
    );
    println!(
        "VIEWER|rigyard|holding,waiting={:?}|{}",
        shape(&r_machine),
        r_machine
    );
    println!("MACHINE|native|{}", n_text.replace('\n', " / "));
    println!("MACHINE|rigyard|{}", r_text.replace('\n', " / "));
    assert_eq!(shape(&n_machine), (1, 1));
    assert_eq!(shape(&r_machine), (1, 1));
    assert_eq!(
        places(&n_machine, "waiting")[0].1,
        places(&r_machine, "waiting")[0].1
    );
    assert_eq!(
        places(&n_machine, "holding")[0].1,
        places(&r_machine, "holding")[0].1
    );
    assert_eq!(shape(&n_after), (0, 0));
    assert_eq!(shape(&r_after), (0, 0));
    assert_eq!(
        n_text
            .lines()
            .filter(|l| l.contains("waiting") || l.contains("holding"))
            .count(),
        r_text
            .lines()
            .filter(|l| l.contains("waiting") || l.contains("holding"))
            .count()
    );
}

fn held_by_a_device(world: &World) -> bool {
    let out = world
        .outcome(world.wf(&world.root, &["device", "status"]))
        .out;
    out.contains("phone: held by")
}

#[test]
fn a_held_device_is_held_by_one_job_and_blocks_the_next_with_a_reason_864() {
    let bins = bins!();
    let pair = Pair::new(&bins, GREEN);
    let hold = "touch held; while [ ! -e release ]; do sleep 0.05; done";
    let native_cmd = |w: &World, marker: &str, body: &str| {
        let mut c = w.wf(
            &w.root,
            &[
                "device",
                "hold",
                "phone",
                "--who",
                marker,
                "--minutes",
                "5",
                "--",
                "sh",
                "-c",
                body,
            ],
        );
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    };
    let rig_cmd = |w: &World, marker: &str, body: &str| {
        let mut c = Command::new(rigyard("rigyard-wf"));
        c.current_dir(&w.root).args([
            "device-hold",
            "--project",
            w.root.to_str().unwrap(),
            "--who",
            marker,
            "--minutes",
            "5",
            "phone",
            "--",
            "sh",
            "-c",
            body,
        ]);
        w.prepare(&mut c);
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    };
    type Maker<'a> = &'a dyn Fn(&World, &str, &str) -> Command;
    let makers: [(&World, Maker, &str); 2] = [
        (&pair.native, &native_cmd, "native"),
        (&pair.rig, &rig_cmd, "rigyard"),
    ];
    for (world, make, label) in makers {
        let mut first = make(world, "lane-a", hold).spawn().unwrap();
        until("the first hold", || world.root.join("held").exists());
        let mut second = make(world, "lane-b", "touch second").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            !world.root.join("second").exists(),
            "{label}: the second ran while the first held"
        );
        assert!(
            second.try_wait().unwrap().is_none(),
            "{label}: the second ended while the first held"
        );
        assert!(
            held_by_a_device(world),
            "{label}: the native device lock is not held"
        );
        if world.hooked {
            let hosts = world.ledger().hosts(0).unwrap();
            let held: Vec<_> = hosts.iter().flat_map(|h| h.devices_held.clone()).collect();
            assert_eq!(held.len(), 1, "{label}: {held:?}");
            assert!(held[0].0.ends_with("#phone"));
            assert_eq!(
                world.events("ADMIT"),
                1,
                "only the first is admitted while it holds"
            );
        }
        fs::write(world.root.join("release"), "").unwrap();
        assert!(first.wait().unwrap().success());
        let mut said = String::new();
        let status = second.wait().unwrap();
        second
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut said)
            .unwrap();
        assert!(status.success(), "{label}: {said}");
        assert!(world.root.join("second").exists());
        let reason = said
            .lines()
            .find(|l| l.contains("waiting for"))
            .unwrap_or("")
            .to_string();
        assert!(
            !reason.is_empty(),
            "{label}: the waiting job gave no reason: {said:?}"
        );
        println!("DEVICE|{label}|reason={}", world.normal(&reason));
        if world.hooked {
            assert!(world.ledger().active().unwrap().is_empty());
        }
    }
}

#[test]
fn approval_policy_files_and_the_merge_path_are_byte_identical_before_and_after_864() {
    let bins = bins!();
    let rig = World::new(&bins.patched, true, GREEN);
    let digest = |w: &World| -> Vec<(String, String)> {
        let files = w.git(&w.root, &["ls-files", "-s"]);
        let mut all: Vec<(String, String)> = files
            .lines()
            .map(|l| {
                (
                    l.split('\t').nth(1).unwrap().to_string(),
                    l.split(' ').nth(1).unwrap().to_string(),
                )
            })
            .collect();
        for extra in [".claude/settings.json"] {
            let bytes = fs::read(w.root.join(extra)).ok();
            all.push((extra.to_string(), format!("{:?}", bytes.map(|b| b.len()))));
        }
        all
    };
    let before = digest(&rig);
    let config_before = fs::read(rig.root.join("wave-factory.toml")).unwrap();
    rig.outcome(rig.shell(&rig.root, &format!("wave-factory gate a --wave {WAVE}")));
    rig.outcome(rig.shell(&rig.root, "wave-factory precheck"));
    assert_eq!(digest(&rig), before);
    assert_eq!(rig.git(&rig.root, &["status", "--porcelain"]), "");
    assert_eq!(
        fs::read(rig.root.join("wave-factory.toml")).unwrap(),
        config_before
    );
    let patches = [
        include_str!("../../busfactory-rigyard-wf/patch/wave-factory-admit.patch"),
        include_str!("../../busfactory-rigyard-wf/patch/wave-factory-queue-feed.patch"),
    ];
    let mut touched: Vec<String> = Vec::new();
    for patch in patches {
        for line in patch.lines() {
            if let Some(file) = line.strip_prefix("+++ b/") {
                touched.push(file.to_string());
            }
        }
    }
    touched.sort();
    touched.dedup();
    println!("PATCHED FILES|{touched:?}");
    for file in &touched {
        for approval in [
            "merge",
            "release",
            "permissions",
            "desk",
            "init",
            "config",
            "resume",
        ] {
            assert!(
                !file.contains(&format!("src/{approval}")),
                "{file} is part of the approval path"
            );
        }
    }
    assert_eq!(touched.len(), 3);
}
