use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_wf::install::{self, Record};
use busfactory_rigyard_wf::switch;
use tempfile::TempDir;

pub const PROJECTS: [&str; 3] = ["alpha", "beta", "gamma"];
pub const WAVE: &str = "001-parser";
pub const EXTRA: &str = "factory: rigyard: ";
pub const PATCH_FILE: &str = "../busfactory-rigyard-wf/patch/wave-factory-admit.patch";
const PLAIN: &str = "[areas.core]\npaths = [\"src/\"]\n[areas.docs]\npaths = [\"docs/\"]\n[gate]\nmin_free_gb = 0\n[[gate.a]]\nname = \"tests\"\nrun = \"echo tested\"\n";
const PROG: &str = "echo $$ > \"${0%/*}/pid-$1\"\nlog=\"$RY14_LOG\"\necho \"S $1\" >> \"$log\"\ncase \"$2\" in\n  ms) sleep \"$3\" ;;\n  until) while [ ! -e \"$3\" ]; do sleep 0.02; done ;;\nesac\necho \"E $1\" >> \"$log\"\n";
const BUILD_RS: &str = "fn main() {\n    use std::io::Write;\n    if let Some(log) = std::env::var_os(\"RY14_LOG\") {\n        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(log).unwrap();\n        writeln!(file, \"B start\").unwrap();\n    }\n    if let Some(gate) = std::env::var_os(\"RY14_BUILD_GATE\") {\n        while !std::path::Path::new(&gate).exists() {\n            std::thread::sleep(std::time::Duration::from_millis(20));\n        }\n    }\n}\n";
const MAIN_RS: &str = "fn main() {\n    use std::io::Write;\n    if let Some(log) = std::env::var_os(\"RY14_LOG\") {\n        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(log).unwrap();\n        writeln!(file, \"U up\").unwrap();\n    }\n    if let Some(gate) = std::env::var_os(\"RY14_GATE\") {\n        while !std::path::Path::new(&gate).exists() {\n            std::thread::sleep(std::time::Duration::from_millis(20));\n        }\n    }\n    println!(\"hello\");\n}\n";
const LIB_RS: &str =
    "/// ```\n/// assert_eq!(tiny::two(), 2);\n/// ```\npub fn two() -> u8 {\n    2\n}\n";
const TESTS_RS: &str = "#[test]\nfn passes() {\n    assert_eq!(tiny::two(), 2);\n}\n#[test]\n#[ignore]\nfn fails() {\n    assert_eq!(1, 2);\n}\n";

pub fn say_row(id: &str, item: &str, native: &str, rigyard: &str, verdict: &str, evidence: &str) {
    let clean = |text: &str| text.replace(['|', '\n'], " ");
    eprintln!(
        "ROW {id}|{}|{}|{}|{verdict}|{}",
        clean(item),
        clean(native),
        clean(rigyard),
        clean(evidence)
    );
}

pub fn row(id: &str, item: &str, native: &str, rigyard: &str, verdict: &str, evidence: &str) {
    say_row(id, item, native, rigyard, verdict, evidence);
    assert_ne!(
        verdict, "FAIL",
        "{id}: native: {native}; rigyard: {rigyard}"
    );
}

pub fn bin(name: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let path = exe.parent().unwrap().parent().unwrap().join(name);
    assert!(path.is_file(), "{} is not built", path.display());
    path
}

pub struct Builds {
    pub native: PathBuf,
    pub patched: PathBuf,
}

pub fn builds() -> Option<Builds> {
    let found = (
        std::env::var_os("RIGYARD_WF_NATIVE"),
        std::env::var_os("RIGYARD_WF_PATCHED"),
    );
    if let (Some(native), Some(patched)) = found {
        return Some(Builds {
            native: native.into(),
            patched: patched.into(),
        });
    }
    assert!(
        std::env::var_os("RIGYARD_WF_REQUIRE").is_none(),
        "RIGYARD_WF_NATIVE and RIGYARD_WF_PATCHED have to be set"
    );
    eprintln!("UNPROVEN no pinned Wave Factory builds were given");
    None
}

pub fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(90);
    while Instant::now() < end {
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("gave up waiting for {what}");
}

pub fn settle(seconds: u64) {
    std::thread::sleep(Duration::from_secs(seconds));
}

pub fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn oom_kills() -> Option<u64> {
    let text = fs::read_to_string("/proc/vmstat").ok()?;
    let line = text.lines().find(|l| l.starts_with("oom_kill "))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

pub fn peak(lines: &[String]) -> usize {
    let (mut running, mut most) = (0usize, 0usize);
    for line in lines {
        if line.starts_with("S ") {
            running += 1;
            most = most.max(running);
        } else if line.starts_with("E ") {
            running = running.saturating_sub(1);
        }
    }
    most
}

pub struct Sampler {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<usize>,
}

impl Sampler {
    pub fn start(log: PathBuf) -> Sampler {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut most = 0;
            while !flag.load(Ordering::SeqCst) {
                let ended: Vec<String> = fs::read_to_string(&log)
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| l.strip_prefix("E ").map(str::to_string))
                    .collect();
                let mut now = 0;
                for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
                    let name = entry.file_name();
                    if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                        continue;
                    }
                    let comm = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
                    if comm.trim() != "sh" {
                        continue;
                    }
                    let line = fs::read(entry.path().join("cmdline")).unwrap_or_default();
                    let line = String::from_utf8_lossy(&line).into_owned();
                    let mut words = line.split('\0');
                    let tag = words
                        .by_ref()
                        .find(|w| w.ends_with("ry14-prog.sh"))
                        .and_then(|_| words.next());
                    if tag.is_some_and(|t| !ended.iter().any(|e| e == t)) {
                        now += 1;
                    }
                }
                most = most.max(now);
                std::thread::sleep(Duration::from_millis(2));
            }
            most
        });
        Sampler { stop, handle }
    }

    pub fn stop(self) -> usize {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap()
    }
}

pub struct Outcome {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub out: String,
    pub err: String,
}

impl Outcome {
    pub fn said(&self) -> String {
        format!(
            "code {:?} signal {:?} out {:?} err {:?}",
            self.code, self.signal, self.out, self.err
        )
    }
}

pub struct World {
    _dir: TempDir,
    pub base: PathBuf,
    pub hooked: bool,
    pub xdg: bool,
    rustup: PathBuf,
}

impl World {
    pub fn new(builds: &Builds, hooked: bool, settings: &str, protected: &[&str]) -> World {
        World::with_xdg(builds, hooked, true, settings, protected)
    }

    pub fn with_xdg(
        builds: &Builds,
        hooked: bool,
        xdg: bool,
        settings: &str,
        protected: &[&str],
    ) -> World {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let rustup = std::env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap()).join(".rustup"));
        for folder in ["bin", "run", "cargo", "home"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        if xdg {
            for folder in ["state", "config/wave-factory"] {
                fs::create_dir_all(base.join(folder)).unwrap();
            }
        }
        fs::write(
            base.join("gitconfig"),
            "[user]\nname = alice\nemail = alice@example.com\n[init]\ndefaultBranch = main\n[core]\nexcludesFile = /dev/null\nattributesFile = /dev/null\n",
        )
        .unwrap();
        let wf = base.join("bin/wave-factory");
        fs::copy(
            if hooked {
                &builds.patched
            } else {
                &builds.native
            },
            &wf,
        )
        .unwrap();
        let world = World {
            _dir: dir,
            base,
            hooked,
            xdg,
            rustup,
        };
        for (name, body) in [
            (
                "offrig",
                "echo offrig >> \"$(dirname \"$0\")/../calls.log\"\nexit 99\n",
            ),
            (
                "ssh",
                "echo ssh >> \"$(dirname \"$0\")/../calls.log\"\nexit 99\n",
            ),
            (
                "docker",
                "echo docker >> \"$(dirname \"$0\")/../calls.log\"\nexit 99\n",
            ),
            ("sccache", "echo \"C\" >> \"$RY14_LOG\"\nexec \"$@\"\n"),
        ] {
            script(&world.base.join("bin").join(name), body);
        }
        script(&world.base.join("ry14-prog.sh"), PROG);
        script(
            &world.base.join("ry14-runner.sh"),
            "echo \"R\" >> \"$RY14_LOG\"\nexec \"$@\"\n",
        );
        for name in PROJECTS {
            world.project(name);
        }
        world.write_machine(settings, protected);
        if hooked {
            fs::copy(
                &builds.native,
                world.base.join("bin/wave-factory.unpatched"),
            )
            .unwrap();
            fs::create_dir_all(world.state()).unwrap();
            let record = Record {
                pin: install::PIN.to_string(),
                patch_sha: install::sha256_file(
                    &Path::new(env!("CARGO_MANIFEST_DIR")).join(PATCH_FILE),
                )
                .unwrap(),
                patched_sha: install::sha256_file(&wf).unwrap(),
                unpatched_sha: Some(
                    install::sha256_file(&world.base.join("bin/wave-factory.unpatched")).unwrap(),
                ),
                bin: wf,
                unpatched: Some(world.base.join("bin/wave-factory.unpatched")),
            };
            fs::write(
                world.state().join("install.json"),
                serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            for name in protected {
                switch::enable(
                    &world.state(),
                    &world.machine_toml(),
                    &world.path(name),
                    &bin("rigyard-wf-admit"),
                )
                .unwrap();
            }
        }
        world
    }

    fn project(&self, name: &str) {
        let at = self.path(name);
        for folder in ["src", "tests", "withbuild/src"] {
            fs::create_dir_all(at.join(folder)).unwrap();
        }
        let files = [
            ("wave-factory.toml", format!("[project]\nname = \"{name}\"\n{PLAIN}")),
            (
                "Cargo.toml",
                "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n".to_string(),
            ),
            ("src/lib.rs", LIB_RS.to_string()),
            ("src/main.rs", MAIN_RS.to_string()),
            ("tests/it.rs", TESTS_RS.to_string()),
            (
                "withbuild/Cargo.toml",
                "[package]\nname = \"withbuild\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n[workspace]\n".to_string(),
            ),
            ("withbuild/build.rs", BUILD_RS.to_string()),
            ("withbuild/src/lib.rs", "pub fn x() {}\n".to_string()),
            (".gitignore", "target/\n.claude/\n".to_string()),
        ];
        for (file, text) in files {
            fs::write(at.join(file), text).unwrap();
        }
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

    pub fn path(&self, name: &str) -> PathBuf {
        self.base.join(name)
    }

    pub fn bin(&self) -> PathBuf {
        self.base.join("bin/wave-factory")
    }

    pub fn home(&self) -> PathBuf {
        self.base.join("home")
    }

    pub fn state(&self) -> PathBuf {
        if self.xdg {
            self.base.join("state/rigyard/wf")
        } else {
            self.home().join(".local/state/rigyard/wf")
        }
    }

    pub fn machine_toml(&self) -> PathBuf {
        if self.xdg {
            self.base.join("config/wave-factory/machine.toml")
        } else {
            self.home().join(".config/wave-factory/machine.toml")
        }
    }

    pub fn runtime(&self) -> PathBuf {
        self.base.join("run/wave-factory")
    }

    pub fn log(&self) -> PathBuf {
        self.base.join("events.log")
    }

    pub fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.base.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    pub fn events(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.events()
            .iter()
            .filter(|l| l.starts_with(prefix))
            .count()
    }

    pub fn reset_log(&self) {
        let _ = fs::remove_file(self.log());
    }

    pub fn write_machine(&self, settings: &str, protected: &[&str]) {
        let mut text = format!("{settings}\n");
        for name in protected {
            text.push_str(&format!(
                "[[project]]\npath = \"{}\"\n",
                self.path(name).display()
            ));
        }
        fs::create_dir_all(self.machine_toml().parent().unwrap()).unwrap();
        fs::write(self.machine_toml(), text).unwrap();
    }

    pub fn ledger(&self) -> Ledger {
        Ledger::open(&self.state().join("ledger.sqlite")).unwrap()
    }

    pub fn submits(&self) -> usize {
        if !self.state().join("ledger.sqlite").exists() {
            return 0;
        }
        self.ledger()
            .events()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "SUBMIT")
            .count()
    }

    pub fn held(&self) -> usize {
        if self.hooked {
            return self.ledger().active().unwrap().len();
        }
        let Ok(entries) = fs::read_dir(self.runtime()) else {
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

    pub fn prepare(&self, command: &mut Command) {
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("GIT_")
                || name.starts_with("WAVE_FACTORY_")
                || name.starts_with("RIGYARD_")
                || name == "NEXTEST"
            {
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
        let path = std::env::var("PATH").unwrap();
        command
            .env(
                "PATH",
                format!("{}:{path}", self.base.join("bin").display()),
            )
            .env("XDG_RUNTIME_DIR", self.base.join("run"))
            .env("WAVE_FACTORY_SLICE", "app-wavefactorytest.slice")
            .env("GIT_CONFIG_GLOBAL", self.base.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("CARGO_HOME", self.base.join("cargo"))
            .env("RUSTUP_HOME", &self.rustup)
            .env("CARGO_NET_OFFLINE", "true")
            .env("RY14_LOG", self.log())
            .stdin(Stdio::null());
        if self.xdg {
            command
                .env("XDG_STATE_HOME", self.base.join("state"))
                .env("XDG_CONFIG_HOME", self.base.join("config"));
        } else {
            command
                .env_remove("XDG_STATE_HOME")
                .env_remove("XDG_CONFIG_HOME")
                .env("HOME", self.home());
        }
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

    pub fn wf(&self, project: &str, args: &[&str]) -> Command {
        let mut command = Command::new(self.bin());
        command.current_dir(self.path(project)).args(args);
        self.prepare(&mut command);
        command.env("WAVE_FACTORY_PROJECT", self.path(project));
        if self.hooked {
            command.env("WAVE_FACTORY_ADMIT", bin("rigyard-wf-admit"));
        }
        command
    }

    pub fn shell(&self, project: &str, line: &str) -> Command {
        self.wf(project, &["shell", "--", line])
    }

    pub fn prog(&self, project: &str, tag: &str, mode: &str, arg: &str) -> Command {
        let script = self.base.join("ry14-prog.sh");
        let mut command = self.wf(
            project,
            &["slot", "sh", script.to_str().unwrap(), tag, mode, arg],
        );
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command
    }

    pub fn rigyard(&self, home: Option<&Path>, args: &[&str]) -> Command {
        let mut command = Command::new(bin("rigyard"));
        command.current_dir(&self.base).args(args);
        self.prepare(&mut command);
        command
            .env("RIGYARD_LAUNCH", bin("rigyard-launch"))
            .env("RIGYARD_POLL_MS", "20");
        if let Some(home) = home {
            command.env("RIGYARD_HOME", home);
        }
        command
    }

    pub fn tool(&self, name: &str, args: &[&str]) -> Command {
        let mut command = Command::new(bin(name));
        command.current_dir(&self.base).args(args);
        self.prepare(&mut command);
        command
    }

    pub fn pid_of(&self, tag: &str) -> String {
        let file = self.base.join(format!("pid-{tag}"));
        until("the program to write its pid", || {
            fs::read_to_string(&file)
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false)
        });
        fs::read_to_string(file).unwrap().trim().to_string()
    }

    pub fn normal(&self, text: &str) -> String {
        let text = text.replace(self.base.to_str().unwrap(), "<W>");
        let mut lines = Vec::new();
        for line in text.lines() {
            match line.find("finished in ") {
                Some(at) => lines.push(format!("{}finished in <time>", &line[..at])),
                None => lines.push(line.to_string()),
            }
        }
        lines.join("\n")
    }

    pub fn outcome(&self, mut command: Command) -> Outcome {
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

    pub fn host_triple(&self) -> String {
        let out = Command::new("rustc").arg("-vV").output().unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("host: "))
            .unwrap()
            .to_string()
    }
}

pub struct Trace {
    pub exits: Vec<Option<i32>>,
    pub started: usize,
    pub ended: usize,
    pub peak_log: usize,
}

pub fn trace(world: &World, per_project: &[(&str, usize)], hold: &str) -> Trace {
    let mut children: Vec<Child> = Vec::new();
    for (project, count) in per_project {
        for n in 0..*count {
            children.push(
                world
                    .prog(project, &format!("{project}-{n}"), "ms", hold)
                    .spawn()
                    .unwrap(),
            );
        }
    }
    let exits: Vec<Option<i32>> = children
        .iter_mut()
        .map(|child| child.wait().unwrap().code())
        .collect();
    let events = world.events();
    Trace {
        exits,
        started: events.iter().filter(|l| l.starts_with("S ")).count(),
        ended: events.iter().filter(|l| l.starts_with("E ")).count(),
        peak_log: peak(&events),
    }
}
