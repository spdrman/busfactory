#![allow(dead_code)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use busfactory_rigyard_journal::schema::{
    Arch, CommandSpec, DispatchIntent, EnvEntry, InputKind, InputRef, Job, Limits, Placement,
    Principal, PrincipalKind, Priority, ResourceRequest, SchemaVersion, Target, TargetKind,
    Toolchain, Trust,
};
use busfactory_rigyard_offrig::lifecycle::{probe_answer, ProbeAnswer};
use busfactory_rigyard_offrig::now_ms;
use busfactory_rigyard_offrig::store::{Error, Refusal, StartTicket, Store};
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use tempfile::TempDir;
use uuid::Uuid;

pub fn uid(n: u128) -> Uuid {
    Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000 + n)
}

pub fn job(n: u128) -> Job {
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id: uid(n),
        idempotency_key: format!("ry09-{n}"),
        submitted_ms: 1_000,
        principal: Principal {
            name: "tester".into(),
            kind: PrincipalKind::Automation,
            client: None,
        },
        trust: Trust {
            project: "busfactory".into(),
            project_trust_digest: None,
            rig: None,
        },
        wave: None,
        lane: None,
        command: CommandSpec {
            argv: vec!["append-token".into()],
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
            nano_cpus: 1_000_000_000,
            memory_bytes: 1 << 30,
            disk_bytes: None,
            pids: None,
            gpus: 0,
        },
        placement: Placement {
            platform: None,
            requires: Vec::new(),
            pinned_target: Some("ry09-rig".into()),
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

pub fn intent(n: u128) -> DispatchIntent {
    DispatchIntent {
        recorded_ms: now_ms(),
        target: Target {
            kind: TargetKind::Offrig,
            name: "ry09-rig".into(),
            arch: Some(Arch::Amd64),
            id: None,
        },
        reservation_id: Some(format!("slot-{n}")),
        host_limit: None,
    }
}

pub fn far() -> &'static Path {
    static FAR: OnceLock<TempDir> = OnceLock::new();
    let dir = FAR.get_or_init(|| tempfile::tempdir().unwrap()).path();
    for name in ["procs", "done", "reached", "go"] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    dir
}

pub fn fake_offrig() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples")
        .join("fake_offrig")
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

pub fn kill9(pid: u32) {
    kill(Pid::from_raw(i32::try_from(pid).unwrap()), Signal::SIGKILL).unwrap();
}

pub fn reached(phase: &str, attempt: Uuid) -> bool {
    let file = far().join("reached").join(format!("{phase}-{attempt}"));
    wait_until(20, || file.exists())
}

pub fn release(phase: &str, attempt: Uuid) {
    fs::write(far().join("go").join(format!("{phase}-{attempt}")), "").unwrap();
}

pub fn partition(attempt: Uuid, on: bool) {
    let file = far().join(format!("partition-{attempt}"));
    if on {
        fs::write(file, "").unwrap();
    } else {
        let _ = fs::remove_file(file);
    }
}

pub fn tokens_of(attempt: Uuid) -> usize {
    fs::read_to_string(far().join("side-effects.txt"))
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == attempt.to_string())
        .count()
}

pub fn assert_no_duplicate_tokens() {
    let text = fs::read_to_string(far().join("side-effects.txt")).unwrap_or_default();
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    let duplicates: Vec<&&str> = lines
        .windows(2)
        .filter(|w| w[0] == w[1])
        .map(|w| &w[0])
        .collect();
    assert!(
        duplicates.is_empty(),
        "duplicate tokens in the side-effect file: {duplicates:?}"
    );
}

pub fn listing(attempt: Uuid) -> String {
    if far().join(format!("partition-{attempt}")).exists() {
        return "ssh: connect to host ry09-rig port 22: Connection timed out\n".into();
    }
    let mut out = String::new();
    if let Ok(entries) = fs::read_dir(far().join("procs")) {
        for entry in entries.flatten() {
            let pid = fs::read_to_string(entry.path()).unwrap_or_default();
            out.push_str(&format!(
                "pid={} env RIGYARD_ATTEMPT_ID={}\n",
                pid.trim(),
                entry.file_name().to_string_lossy()
            ));
        }
    }
    out.push_str("RIGYARD-PROBE-COMPLETE\n");
    out
}

pub fn probe(attempt: Uuid) -> ProbeAnswer {
    probe_answer(&listing(attempt), attempt)
}

pub fn exit_code(child: &mut Child) -> i32 {
    let give_up = Instant::now() + Duration::from_secs(40);
    while Instant::now() < give_up {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().unwrap_or(-1);
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    panic!("the wrapper did not exit in 40 seconds");
}

pub fn record(id: &str, fields: &[(&str, String)]) {
    let body: Vec<String> = fields.iter().map(|(k, v)| format!("{k}={v}")).collect();
    println!("EXPERIMENT|{id}|{}", body.join("|"));
}

pub struct Lab {
    pub dir: TempDir,
    pub store: Store,
}

impl Lab {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("store")).unwrap();
        Self { dir, store }
    }

    pub fn store_dir(&self) -> PathBuf {
        self.dir.path().join("store")
    }

    pub fn reopen(&mut self) {
        self.store = Store::open(&self.store_dir()).unwrap();
    }

    pub fn dispatch(&mut self, n: u128) -> (Uuid, Uuid, StartTicket) {
        self.store.journal.submit(&job(n)).unwrap();
        let attempt = uid(n + 100_000);
        let ticket = self.store.begin(uid(n), attempt, &intent(n)).unwrap();
        (uid(n), attempt, ticket)
    }

    pub fn client_args(&self, attempt: Uuid) -> Vec<String> {
        let report = self.dir.path().join(format!("{attempt}.report.json"));
        [
            fake_offrig().to_string_lossy().into_owned(),
            "run".into(),
            "--rig".into(),
            "ry09-rig".into(),
            "--json=stream".into(),
            "--report-file".into(),
            report.to_string_lossy().into_owned(),
            "--no-daemon".into(),
            "--conflict".into(),
            "fail".into(),
            "-e".into(),
            format!("RIGYARD_ATTEMPT_ID={attempt}"),
            "--".into(),
            "cargo".into(),
            "test".into(),
        ]
        .to_vec()
    }

    pub fn wrapper_with(
        &self,
        ticket: &StartTicket,
        envs: &[(&str, &str)],
        extra: &[&str],
        client_args: &[String],
    ) -> Child {
        let id = ticket.attempt_id;
        let out = File::create(self.dir.path().join(format!("{id}.ndjson"))).unwrap();
        let err = File::create(self.dir.path().join(format!("{id}.stderr"))).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_rigyard-wrap"));
        command
            .arg("run")
            .arg("--store")
            .arg(self.store_dir())
            .args(["--attempt", &id.to_string()])
            .args(["--generation", &ticket.generation.to_string()])
            .args(["--heartbeat-ms", "100", "--grace-ms", "500"])
            .args(extra)
            .arg("--")
            .args(client_args)
            .env("RY09_FAR", far())
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err));
        for (key, value) in envs {
            command.env(key, value);
        }
        command.spawn().unwrap()
    }

    pub fn wrapper(&self, ticket: &StartTicket, envs: &[(&str, &str)], extra: &[&str]) -> Child {
        self.wrapper_with(ticket, envs, extra, &self.client_args(ticket.attempt_id))
    }

    pub fn wait_client_pid(&self, attempt: Uuid) -> u32 {
        assert!(wait_until(10, || self
            .store
            .status(attempt)
            .unwrap()
            .client_pid
            .is_some()));
        self.store.status(attempt).unwrap().client_pid.unwrap()
    }

    pub fn wait_state(&self, attempt: Uuid, state: busfactory_rigyard_offrig::lifecycle::State) {
        assert!(
            wait_until(10, || self.store.status(attempt).unwrap().state == state),
            "attempt never reached {state:?}, it is {:?}",
            self.store.status(attempt).unwrap().state
        );
    }

    pub fn second_attempt_refused(&mut self, job_n: u128) -> Refusal {
        match self
            .store
            .begin(uid(job_n), uid(job_n + 900_000), &intent(job_n))
        {
            Err(Error::Refused(refusal)) => refusal,
            other => panic!("a second attempt was not refused: {other:?}"),
        }
    }
}
