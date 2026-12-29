#![allow(dead_code)]

pub mod session;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

pub const SYSTEM_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

pub fn rigyard() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rigyard"))
}

pub fn launcher() -> PathBuf {
    rigyard().with_file_name("rigyard-launch")
}

pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

pub fn dump(out: &Output) -> String {
    format!(
        "status {:?}\n--- stdout\n{}\n--- stderr\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

pub fn code_of(out: &Output) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    out.status
        .code()
        .unwrap_or_else(|| 128 + out.status.signal().unwrap())
}

pub fn sha256_of(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    match fs::read(path) {
        Ok(bytes) => format!(
            "{}:{}",
            bytes.len(),
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ),
        Err(_) => "absent".into(),
    }
}

pub struct Rig {
    pub root: TempDir,
    pub path: String,
}

impl Rig {
    pub fn new() -> Rig {
        assert!(
            launcher().is_file(),
            "{} is missing: run cargo build -p busfactory-rigyard-launch first",
            launcher().display()
        );
        let root = tempfile::tempdir().unwrap();
        for sub in ["home", "work", "bin"] {
            fs::create_dir_all(root.path().join(sub)).unwrap();
        }
        Rig {
            path: SYSTEM_PATH.into(),
            root,
        }
    }

    pub fn dir(&self, sub: &str) -> PathBuf {
        self.root.path().join(sub)
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(rigyard());
        command.args(args);
        self.environ(&mut command);
        command
    }

    pub fn environ(&self, command: &mut Command) {
        command
            .env_clear()
            .env("PATH", &self.path)
            .env("HOME", self.dir("home"))
            .env("RIGYARD_HOME", self.dir("state"))
            .env("RIGYARD_TICK", "1000")
            .env("RIGYARD_CPUS", "4")
            .env("RIGYARD_MEMORY_BYTES", (8u64 << 30).to_string())
            .env("RIGYARD_POLL_MS", "20")
            .env("RIGYARD_LAUNCH", launcher())
            .current_dir(self.dir("work"));
    }

    pub fn run_with_stdin(&self, args: &[&str], input: &str) -> Output {
        use std::io::Write;
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args)
            .stdin(Stdio::null())
            .output()
            .expect("rigyard starts")
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", dump(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let text = self.ok(&all);
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{all:?}: {e}: {text}"))
    }

    pub fn json_any(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.run(&all);
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{all:?}: {e}: {}", dump(&out)))
    }

    pub fn submit(&self, extra: &[&str], argv: &[&str]) -> String {
        let mut args = vec!["submit"];
        args.extend_from_slice(extra);
        args.push("--");
        args.extend_from_slice(argv);
        self.ok(&args).trim().to_owned()
    }

    pub fn slots(&self, n: u32) {
        self.ok(&["hosts", "probe"]);
        self.ok(&["hosts", "limit", "local", "--slots", &n.to_string()]);
    }

    pub fn until(&self, id: &str, want: &str) -> Value {
        let end = Instant::now() + Duration::from_secs(90);
        loop {
            let view = self.json(&["status", id]);
            if view["state"] == want {
                return view;
            }
            assert!(
                Instant::now() < end,
                "job {id} is {} and never became {want}: {view}",
                view["state"]
            );
            sleep(Duration::from_millis(25));
        }
    }

    pub fn find(&self, argv: &[&str]) -> Option<Value> {
        let jobs = self.json(&["list"]);
        jobs.as_array()?
            .iter()
            .find(|job| job["command"] == serde_json::json!(argv))
            .cloned()
    }

    pub fn active(&self) -> Vec<String> {
        let Ok(out) = self.command(&["--json", "list"]).output() else {
            return Vec::new();
        };
        let Ok(Value::Array(jobs)) = serde_json::from_slice(&out.stdout) else {
            return Vec::new();
        };
        jobs.iter()
            .filter(|job| {
                matches!(
                    job["state"].as_str(),
                    Some("queued" | "dispatching" | "running")
                )
            })
            .filter_map(|job| job["job_id"].as_str().map(str::to_owned))
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        for id in self.active() {
            let _ = self.command(&["cancel", &id]).output();
        }
        let end = Instant::now() + Duration::from_secs(20);
        while !self.active().is_empty() && Instant::now() < end {
            sleep(Duration::from_millis(50));
        }
    }
}
