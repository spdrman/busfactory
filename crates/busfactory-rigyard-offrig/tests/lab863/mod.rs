#![allow(dead_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::model::{
    Admitted, Limits as HostLimits, Probe, ProbeResult, Status, Submission,
};
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_journal::schema::{
    CommandSpec, Digest, EnvEntry, InputKind, InputRef, Job, Limits, Placement, Principal,
    PrincipalKind, Priority, Receipt, ResourceRequest, RigTrust, SchemaVersion, Toolchain, Trust,
};
use busfactory_rigyard_offrig::dispatch::{Adapter, Dispatched, Error, Pin, RigEntry};
use busfactory_rigyard_trust::policy::Policy;
use busfactory_rigyard_trust::redact::Redactor;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

pub const GIB: u64 = 1 << 30;
pub const CPU: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Far,
    Down,
    Local,
    Absent,
    Unlisted,
}

pub fn uid(n: u128) -> Uuid {
    Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000 + n)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn fake_binary() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples")
        .join("argv_offrig")
}

pub struct Lab {
    pub dir: PathBuf,
    pub guard: Option<TempDir>,
    pub adapter: Adapter,
    pub ledger: Ledger,
    pub redactor: Redactor,
    pub root: PathBuf,
}

fn open_adapter(dir: &Path, names: Vec<String>) -> Adapter {
    let binary = dir.join("bin").join("offrig");
    let sha256 = sha256_hex(&fs::read(&binary).unwrap());
    Adapter {
        store: busfactory_rigyard_offrig::store::Store::open(&dir.join("store")).unwrap(),
        store_dir: dir.join("store"),
        wrapper: PathBuf::from(env!("CARGO_BIN_EXE_rigyard-wrap")),
        offrig: binary,
        pin: Pin {
            version: "0.11.3".into(),
            sha256,
        },
        rigs: names
            .into_iter()
            .map(|name| RigEntry {
                name,
                enabled: true,
                hosted: false,
            })
            .collect(),
        work: dir.join("work"),
        policy: Policy {
            allow_paths: vec!["**".into()],
            ..Policy::default()
        },
        verify_outputs: false,
    }
}

impl Lab {
    pub fn new(rigs: &[(&str, Mode, &str)], slots: u32) -> Self {
        let guard = tempfile::tempdir().unwrap();
        let dir = guard.path().to_path_buf();
        for sub in ["bin", "far", "root", "work"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        fs::copy(fake_binary(), dir.join("bin").join("offrig")).unwrap();
        let mut table = String::new();
        for (name, mode, _) in rigs {
            match mode {
                Mode::Far => table.push_str(&format!("{name} {}\n", dir.join("far").display())),
                Mode::Down => table.push_str(&format!("{name} down\n")),
                Mode::Local => table.push_str(&format!("{name} local\n")),
                Mode::Absent | Mode::Unlisted => {}
            }
        }
        fs::write(dir.join("bin").join("rigs"), table).unwrap();
        let names: Vec<String> = rigs
            .iter()
            .filter(|(_, mode, _)| *mode != Mode::Unlisted)
            .map(|(name, _, _)| name.to_string())
            .collect();
        let mut ledger = Ledger::open(&dir.join("admission.sqlite")).unwrap();
        let mut seen = BTreeSet::new();
        for (name, _, machine) in rigs {
            ledger
                .record_probe(
                    name,
                    &ProbeResult::Reported(Probe {
                        machine_id: machine.to_string(),
                        taken: 0,
                        nano_cpus: 8 * CPU,
                        memory_bytes: 16 * GIB,
                        gpus: 0,
                        devices: vec!["dev0".into()],
                        labels: [
                            "tty",
                            "port:8080",
                            "forward:3000",
                            "snapshot",
                            "provider:hosted",
                        ]
                        .map(String::from)
                        .to_vec(),
                    }),
                    0,
                )
                .unwrap();
            if seen.insert(machine.to_string()) {
                ledger
                    .set_limits(
                        name,
                        &HostLimits {
                            slots,
                            headroom_nano_cpus: 0,
                            headroom_memory_bytes: 0,
                            max_probe_age: 1_000_000,
                        },
                        0,
                    )
                    .unwrap();
            }
        }
        let adapter = open_adapter(&dir, names);
        Self {
            root: dir.join("root"),
            dir,
            guard: Some(guard),
            adapter,
            ledger,
            redactor: Redactor::default(),
        }
    }

    pub fn attach(dir: &Path) -> Self {
        let names = fs::read_to_string(dir.join("bin").join("rigs"))
            .unwrap()
            .lines()
            .filter_map(|line| line.split_whitespace().next().map(String::from))
            .collect();
        Self {
            dir: dir.to_path_buf(),
            guard: None,
            adapter: open_adapter(dir, names),
            ledger: Ledger::open(&dir.join("admission.sqlite")).unwrap(),
            redactor: Redactor::default(),
            root: dir.join("root"),
        }
    }

    pub fn bin(&self) -> PathBuf {
        self.dir.join("bin")
    }

    pub fn job(&self, n: u128, rig: &str, command: &[&str]) -> Job {
        Job {
            schema_version: SchemaVersion::CURRENT,
            job_id: uid(n),
            idempotency_key: format!("ry11-{n}"),
            submitted_ms: 1_000,
            principal: Principal {
                name: "tester".into(),
                kind: PrincipalKind::Automation,
                client: None,
            },
            trust: Trust {
                project: "busfactory".into(),
                project_trust_digest: Some(Digest::of(b"project")),
                rig: Some(RigTrust {
                    name: rig.into(),
                    trust_digest: Digest::of(b"rig"),
                }),
            },
            wave: None,
            lane: None,
            command: CommandSpec {
                argv: command.iter().map(|word| word.to_string()).collect(),
                cwd: ".".into(),
            },
            input: InputRef {
                kind: InputKind::Empty,
                digest: None,
                base_commit: None,
            },
            env: Vec::<EnvEntry>::new(),
            toolchain: Toolchain {
                name: "none".into(),
                channel: None,
                image_alias: None,
            },
            resources: ResourceRequest {
                nano_cpus: CPU,
                memory_bytes: GIB,
                disk_bytes: None,
                pids: None,
                gpus: 0,
            },
            placement: Placement {
                platform: None,
                requires: Vec::new(),
                pinned_target: Some(rig.into()),
                allow_fallback: false,
            },
            limits: Limits {
                queue_timeout_seconds: None,
                execution_timeout_seconds: 600,
            },
            priority: Priority::Normal,
            imported_from: None,
        }
    }

    pub fn queue(&mut self, job: &Job, attempt: u32) -> Status {
        let _ = self.adapter.store.journal.submit(job);
        self.ledger
            .submit(&Submission::from_job(job, attempt), 1)
            .unwrap();
        self.ledger.admit(1).unwrap();
        self.ledger.status(job.job_id, attempt, 1).unwrap()
    }

    pub fn admit(&mut self, job: &Job) -> Admitted {
        match self.queue(job, 1) {
            Status::Admitted(admitted) => admitted,
            other => panic!("the job was not admitted: {other:?}"),
        }
    }

    pub fn dispatch(&mut self, admitted: &Admitted, attempt: Uuid) -> Result<Dispatched, Error> {
        self.adapter
            .dispatch(&self.ledger, &self.redactor, admitted, attempt, &self.root)
    }

    pub fn run(&mut self, admitted: &Admitted, attempt: Uuid) -> i32 {
        let dispatched = self.dispatch(admitted, attempt).unwrap();
        wait(dispatched.child.expect("a wrapper was started"))
    }

    pub fn invocations(&self) -> Vec<Value> {
        fs::read_to_string(self.bin().join("invocations.ndjson"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn runs(&self) -> Vec<Value> {
        self.invocations()
            .into_iter()
            .filter(|entry| entry["kind"] == "run")
            .collect()
    }

    pub fn versions(&self) -> usize {
        self.invocations()
            .iter()
            .filter(|entry| entry["kind"] == "version")
            .count()
    }

    pub fn effects(&self) -> Vec<String> {
        fs::read_to_string(self.dir.join("far").join("side-effects.txt"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    pub fn effects_of(&self, attempt: Uuid) -> usize {
        let key = format!("attempt={attempt} ");
        self.effects()
            .iter()
            .filter(|line| line.starts_with(&key))
            .count()
    }

    pub fn local_effect_files(&self) -> Vec<PathBuf> {
        let mut files = vec![self.root.join("local-effects").join("side-effects.txt")];
        if let Ok(attempts) = fs::read_dir(self.dir.join("work")) {
            for attempt in attempts.flatten() {
                files.push(
                    attempt
                        .path()
                        .join("stage")
                        .join("local-effects")
                        .join("side-effects.txt"),
                );
            }
        }
        files.into_iter().filter(|file| file.exists()).collect()
    }

    pub fn ran_on_the_client(&self) -> bool {
        !self.local_effect_files().is_empty()
    }

    pub fn receipts(&self, attempt: Uuid) -> Vec<Receipt> {
        self.adapter.store.journal.receipts(attempt).unwrap()
    }

    pub fn listing(&self, attempt: Uuid) -> String {
        let mut out = String::new();
        if let Ok(entries) = fs::read_dir(self.dir.join("far").join("procs")) {
            for entry in entries.flatten() {
                let pid = fs::read_to_string(entry.path()).unwrap_or_default();
                out.push_str(&format!(
                    "pid={} env RIGYARD_ATTEMPT_ID={}\n",
                    pid.trim(),
                    entry.file_name().to_string_lossy()
                ));
            }
        }
        let _ = attempt;
        out.push_str("RIGYARD-PROBE-COMPLETE\n");
        out
    }
}

pub fn wait(mut child: Child) -> i32 {
    let give_up = Instant::now() + Duration::from_secs(60);
    while Instant::now() < give_up {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().unwrap_or(-1);
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    panic!("the wrapper did not exit in 60 seconds");
}

pub fn wait_until(seconds: u64, mut condition: impl FnMut() -> bool) -> bool {
    let give_up = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < give_up {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    condition()
}

pub fn cmdlines() -> Vec<String> {
    if let Ok(entries) = fs::read_dir("/proc") {
        let mut lines = Vec::new();
        for entry in entries.flatten() {
            if let Ok(bytes) = fs::read(entry.path().join("cmdline")) {
                lines.push(String::from_utf8_lossy(&bytes).replace('\0', " "));
            }
        }
        return lines;
    }
    let listing = std::process::Command::new("ps")
        .args(["-axo", "command="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&listing.stdout)
        .lines()
        .map(String::from)
        .collect()
}

pub struct Watch {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<BTreeSet<String>>,
}

pub fn watch(token: &str) -> Watch {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let token = token.to_string();
    let handle = thread::spawn(move || {
        let mut seen = BTreeSet::new();
        while !flag.load(Ordering::SeqCst) {
            for line in cmdlines() {
                if line.contains(" remote ") && line.contains(&token) {
                    seen.insert(line);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        seen
    });
    Watch { stop, handle }
}

impl Watch {
    pub fn stop(self) -> BTreeSet<String> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap()
    }
}

pub fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap().to_string())
        .collect()
}

pub fn flag_values(argv: &[String], flag: &str) -> Vec<String> {
    let end = argv
        .iter()
        .position(|word| word == "--")
        .unwrap_or(argv.len());
    argv[..end]
        .windows(2)
        .filter(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
        .collect()
}

pub fn after_separator(argv: &[String]) -> Vec<String> {
    let at = argv.iter().position(|word| word == "--").unwrap();
    argv[at + 1..].to_vec()
}
