#![allow(dead_code)]
#![cfg(target_os = "linux")]

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::Ledger;
use tempfile::TempDir;

pub const ADMIT: &str = env!("CARGO_BIN_EXE_rigyard-wf-admit");
pub const CLI: &str = env!("CARGO_BIN_EXE_rigyard-wf");

pub const LONG: Duration = Duration::from_secs(30);
pub const SETTLE: Duration = Duration::from_millis(900);

pub struct Rig {
    pub dir: TempDir,
}

pub struct Admit {
    pub child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    pub raw: Vec<String>,
    pub notes: Vec<String>,
    pub granted: bool,
}

impl Rig {
    pub fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("state")).unwrap();
        fs::create_dir_all(dir.path().join("config/wave-factory")).unwrap();
        Rig { dir }
    }

    pub fn state(&self) -> PathBuf {
        self.dir.path().join("state/rigyard/wf")
    }

    pub fn machine_toml(&self) -> PathBuf {
        self.dir.path().join("config/wave-factory/machine.toml")
    }

    pub fn project(&self, name: &str) -> PathBuf {
        let root = self.dir.path().join("projects").join(name);
        fs::create_dir_all(&root).unwrap();
        root.canonicalize().unwrap()
    }

    pub fn machine(&self, settings: &str, projects: &[&Path]) {
        let mut text = format!("{settings}\n");
        for root in projects {
            text.push_str(&format!("[[project]]\npath = \"{}\"\n", root.display()));
        }
        fs::write(self.machine_toml(), text).unwrap();
    }

    pub fn on(&self, root: &Path) {
        busfactory_rigyard_wf::switch::enable(
            &self.state(),
            &self.machine_toml(),
            root,
            Path::new(ADMIT),
        )
        .unwrap();
    }

    pub fn ledger(&self) -> Ledger {
        Ledger::open(&self.state().join("ledger.sqlite")).unwrap()
    }

    pub fn active(&self) -> usize {
        self.ledger().active().unwrap().len()
    }

    pub fn events(&self, kind: &str) -> usize {
        let ledger = self.ledger();
        ledger
            .events()
            .unwrap()
            .iter()
            .filter(|e| e.kind == kind)
            .count()
    }

    pub fn dump(&self) -> String {
        let events = self.ledger().events().unwrap();
        events
            .iter()
            .map(|e| format!("{} {} {} {} {}", e.seq, e.tick, e.kind, e.subject, e.detail))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn queued(&self) -> usize {
        let count = |kind| self.events(kind);
        count("SUBMIT") - count("ADMIT") - count("CANCEL")
    }

    pub fn env(&self, command: &mut Command) {
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.dir.path())
            .env("USER", "tester")
            .env("XDG_STATE_HOME", self.dir.path().join("state"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"));
    }

    pub fn spawn(&self, root: &Path, agent: &str, what: &str, kind: &str) -> Admit {
        self.spawn_env(root, agent, what, kind, &[])
    }

    pub fn spawn_for(
        &self,
        root: &Path,
        agent: &str,
        what: &str,
        kind: &str,
        devices: &str,
    ) -> Admit {
        self.spawn_env(
            root,
            agent,
            what,
            kind,
            &[("WAVE_FACTORY_ADMIT_DEVICES", devices)],
        )
    }

    pub fn spawn_env(
        &self,
        root: &Path,
        agent: &str,
        what: &str,
        kind: &str,
        extra: &[(&str, &str)],
    ) -> Admit {
        let mut command = Command::new(ADMIT);
        self.env(&mut command);
        command.envs(extra.iter().copied());
        command
            .env("WAVE_FACTORY_PROJECT", root)
            .env("WAVE_FACTORY_AGENT", agent)
            .env("WAVE_FACTORY_ADMIT_KIND", kind)
            .env("WAVE_FACTORY_ADMIT_WHAT", what)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Admit {
            child,
            stdin,
            lines,
            raw: Vec::new(),
            notes: Vec::new(),
            granted: false,
        }
    }
}

impl Admit {
    pub fn pump(&mut self, within: Duration) {
        let end = Instant::now() + within;
        while !self.granted {
            let left = end.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    if line == "granted" {
                        self.granted = true;
                    } else if let Some(text) = line.strip_prefix("note ") {
                        self.notes.push(text.to_string());
                    }
                    self.raw.push(line);
                }
                Err(_) => break,
            }
        }
    }

    pub fn is_granted(&mut self, within: Duration) -> bool {
        self.pump(within);
        self.granted
    }

    pub fn wait_granted(&mut self) {
        assert!(self.is_granted(LONG), "never granted, said {:?}", self.raw);
    }

    pub fn still_waiting(&mut self) -> bool {
        !self.is_granted(SETTLE)
    }

    pub fn close(&mut self) {
        self.stdin.take();
    }

    pub fn ends_within(&mut self, within: Duration) -> Option<i32> {
        let end = Instant::now() + within;
        loop {
            self.pump(Duration::from_millis(10));
            if self.granted {
                std::thread::sleep(Duration::from_millis(10));
            }
            if let Some(status) = self.child.try_wait().unwrap() {
                self.pump(Duration::from_millis(50));
                return Some(status.code().unwrap_or(-1));
            }
            if Instant::now() >= end {
                return None;
            }
        }
    }

    pub fn exit(&mut self) -> i32 {
        self.close();
        self.child.wait().unwrap().code().unwrap_or(-1)
    }

    pub fn stderr(&mut self) -> String {
        let mut text = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            err.read_to_string(&mut text).unwrap();
        }
        text
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Admit {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while Instant::now() < end {
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("gave up waiting for {what}");
}

pub fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, at: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(at) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            if path.is_dir() {
                out.push(format!("{name}/"));
                walk(root, &path, out);
            } else {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}
