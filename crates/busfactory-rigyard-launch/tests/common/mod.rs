#![allow(dead_code)]
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use busfactory_rigyard_admission::model::{Request, Submission, Who};
use busfactory_rigyard_journal::schema::Priority;
use busfactory_rigyard_launch::report::Report;
use busfactory_rigyard_launch::spec::{LaunchSpec, Level};
use tempfile::TempDir;
use uuid::Uuid;

pub const CPU: u64 = 1_000_000_000;
pub const MIB: u64 = 1 << 20;
pub const GIB: u64 = 1 << 30;

const INHERITED_PARALLELISM: [&str; 6] = [
    "CARGO_BUILD_JOBS",
    "RUST_TEST_THREADS",
    "NEXTEST_TEST_THREADS",
    "MAKEFLAGS",
    "CARGO_MAKEFLAGS",
    "MFLAGS",
];

pub fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_rigyard-launch")
}

pub fn jid(n: u128) -> Uuid {
    Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000 + n)
}

pub struct Launch {
    pub dir: TempDir,
    pub job: Uuid,
    flags: Vec<(String, String)>,
    command: Vec<String>,
    env: Vec<(String, String)>,
    env_remove: Vec<String>,
}

pub struct Done {
    pub dir: TempDir,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub report: Report,
}

impl Launch {
    pub fn new(cpus_nano: u64, command: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let job = Uuid::now_v7();
        let flags = vec![
            ("--job".into(), job.to_string()),
            ("--attempt".into(), "1".into()),
            ("--reservation".into(), format!("res-{job}")),
            ("--cpus-nano".into(), cpus_nano.to_string()),
            ("--memory-bytes".into(), (4 * GIB).to_string()),
            ("--min-level".into(), "reduced".into()),
            (
                "--cgroup-mount".into(),
                dir.path().join("no-cgroup").display().to_string(),
            ),
            (
                "--workdir".into(),
                dir.path().join("work").display().to_string(),
            ),
            (
                "--report".into(),
                dir.path().join("report.json").display().to_string(),
            ),
        ];
        fs::create_dir_all(dir.path().join("work")).unwrap();
        Self {
            dir,
            job,
            flags,
            command: command.iter().map(|s| s.to_string()).collect(),
            env: Vec::new(),
            env_remove: Vec::new(),
        }
    }

    pub fn fixture(cpus_nano: u64, mode: &str) -> Self {
        let command = fixture();
        let refs: Vec<&str> = command.iter().map(String::as_str).collect();
        Self::new(cpus_nano, &refs).env("RIGYARD_FIXTURE", mode)
    }

    pub fn flag(mut self, key: &str, value: &str) -> Self {
        self.flags.retain(|(k, _)| k != key);
        self.flags.push((key.into(), value.into()));
        self
    }

    pub fn memory(self, bytes: u64) -> Self {
        self.flag("--memory-bytes", &bytes.to_string())
    }

    pub fn pids(self, max: u32) -> Self {
        self.flag("--pids-max", &max.to_string())
    }

    pub fn min(self, level: &str) -> Self {
        self.flag("--min-level", level)
    }

    pub fn system_cgroup(self) -> Self {
        self.flag("--cgroup-mount", "/sys/fs/cgroup")
    }

    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn env_remove(mut self, key: &str) -> Self {
        self.env_remove.push(key.into());
        self
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn report_path(&self) -> PathBuf {
        self.path("report.json")
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(bin());
        cmd.arg("run");
        for (k, v) in &self.flags {
            cmd.arg(k).arg(v);
        }
        cmd.arg("--").args(&self.command);
        for k in INHERITED_PARALLELISM
            .iter()
            .map(|k| k.to_string())
            .chain(self.env_remove.clone())
        {
            cmd.env_remove(k);
        }
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd
    }

    pub fn spawn(&self) -> Child {
        self.command()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    pub fn run(self) -> Done {
        let out = self.command().stdin(Stdio::null()).output().unwrap();
        let text = fs::read_to_string(self.report_path()).unwrap_or_else(|e| {
            panic!(
                "no report ({e}), exit {:?}, stderr: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            )
        });
        Done {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            report: serde_json::from_str(&text).unwrap(),
            dir: self.dir,
        }
    }
}

pub fn fixture() -> Vec<String> {
    let exe = std::env::current_exe().unwrap().display().to_string();
    vec![
        exe,
        "--exact".into(),
        "fixture_entry_858".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ]
}

pub fn alive(pid: i32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            let after = stat.rsplit_once(')').map(|(_, rest)| rest).unwrap_or("");
            after.trim_start().chars().next() != Some('Z')
        }
        Err(_) => false,
    }
}

pub fn read_pids(path: &Path) -> Vec<i32> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

pub fn wait_until(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..3000 {
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    done()
}

pub fn wait_for_pids(path: &Path, count: usize) -> Vec<i32> {
    assert!(
        wait_until(|| read_pids(path).len() >= count),
        "fixture wrote {} of {count} pids",
        read_pids(path).len()
    );
    read_pids(path)
}

pub fn submission(n: u128, cpus: u64, memory: u64) -> Submission {
    Submission {
        job_id: jid(n),
        attempt: 1,
        who: Who {
            project: "p".into(),
            principal: "u".into(),
            agent: "a".into(),
        },
        priority: Priority::Normal,
        request: Request {
            nano_cpus: cpus,
            memory_bytes: memory,
            slots: 1,
            gpus: 0,
            devices: Vec::new(),
            requires: Vec::new(),
            host: None,
        },
    }
}

pub fn env_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub fn spec(nano: u64) -> LaunchSpec {
    LaunchSpec {
        job_id: jid(1),
        attempt: 1,
        reservation_id: "r".into(),
        nano_cpus: nano,
        memory_bytes: GIB,
        pids_max: None,
        min_level: Level::Reduced,
        command: vec!["true".into()],
        cwd: None,
        ledger: None,
        now: 0,
        workdir: PathBuf::from("/nonexistent"),
        cgroup_mount: PathBuf::from("/nonexistent"),
        proc_dir: PathBuf::from("/proc"),
        grace_samples: 10,
    }
}

pub fn note(label: &str, done: &Done) {
    let r = &done.report;
    eprintln!(
        "EVIDENCE {label}: level={} jobs={} ending={:?} samples={} peak_procs={} peak_threads={} peak_rss_bytes={} by_comm={:?} connections={} stragglers={:?} leftover={}",
        r.level,
        r.jobs,
        r.ending,
        r.peaks.samples,
        r.peaks.procs,
        r.peaks.threads,
        r.peaks.rss_bytes,
        r.peaks.by_comm,
        r.connections.len(),
        r.stragglers,
        r.leftover
    );
}
