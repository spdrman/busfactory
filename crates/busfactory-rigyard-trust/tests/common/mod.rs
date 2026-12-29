#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_journal::Journal;
use busfactory_rigyard_trust::authority::{Authority, SealedGrant};
use busfactory_rigyard_trust::gate::{Gate, Sent};
use busfactory_rigyard_trust::policy::Policy;
use busfactory_rigyard_trust::redact::Redactor;
use busfactory_rigyard_trust::stage::{Kind, Staged};
use busfactory_rigyard_trust::writeback::Change;
use busfactory_rigyard_trust::Result;
use uuid::Uuid;

pub const OPERATOR: &str = "operator-token-ry10-0001";
pub const ALICE: &str = "alice-token-ry10-000001";
pub const BOB: &str = "bob-token-ry10-00000001";
pub const GRANT_KEY: [u8; 32] = [0x11; 32];
pub const RIG_KEY: [u8; 32] = [0x22; 32];
pub const NOW: u64 = 10_000;
pub const LATER: u64 = 1_000_000;

pub mod canary {
    pub const ENV_TOKEN: &str = "ghp_RY10ENVCANARY00000000000000000001";
    pub const ENV_PLAIN: &str = "ry10-plain-canary-value-0001";
    pub const NPM: &str = "ry10npmcanary000000000001";
    pub const AWS: &str = "AKIARY10CANARY000001";
    pub const GIT_URL: &str = "ry10gitcanary000000001";
    pub const SSH: &str = "ry10sshcanarybody0000000001";
    pub const DOTENV: &str = "ry10dotenvcanary0000000001";
    pub const ARGV: &str = "ghp_RY10ARGVCANARY0000000000000000000001";
    pub const URL_DEP: &str = "ry10urlcanary00000001";
    pub const LOG: &str = "ghp_RY10LOGCANARY00000000000000000000001";
    pub const BAD_ENV: &str = "ry10-deploy-canary-value-0001";

    pub fn all() -> Vec<&'static str> {
        vec![
            ENV_TOKEN, ENV_PLAIN, NPM, AWS, GIT_URL, SSH, DOTENV, ARGV, URL_DEP, LOG, BAD_ENV,
        ]
    }
}

pub fn record(case: &str, ok: bool) {
    println!("MATRIX|{case}|{}", if ok { "PASS" } else { "FAIL" });
    assert!(ok, "{case}");
}

pub fn digest(seed: &str) -> Digest {
    Digest::of(seed.as_bytes())
}

pub fn write(root: &Path, path: &str, text: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, text).unwrap();
}

pub fn authority() -> (Authority, SealedGrant, SealedGrant) {
    let mut authority = Authority::new(GRANT_KEY);
    authority.enroll("operator", true, OPERATOR).unwrap();
    authority.enroll("alice", false, ALICE).unwrap();
    authority.enroll("bob", false, BOB).unwrap();
    authority.register_rig("build-box", RIG_KEY);
    let alice = authority
        .issue(OPERATOR, "alice", "busfactory", "build-box", NOW + LATER)
        .unwrap();
    let bob = authority
        .issue(OPERATOR, "bob", "busfactory", "build-box", NOW + LATER)
        .unwrap();
    (authority, alice, bob)
}

pub fn policy() -> Policy {
    Policy {
        allow_paths: ["src/**", "tests/**", "notes/**", "Cargo.toml", "Cargo.lock"]
            .map(String::from)
            .to_vec(),
        allow_env: ["CARGO_TERM_COLOR", "RUST_BACKTRACE"]
            .map(String::from)
            .into_iter()
            .collect(),
        ..Policy::default()
    }
}

pub fn client_env() -> Vec<(String, String)> {
    [
        ("CARGO_TERM_COLOR", "never"),
        ("GITHUB_TOKEN", canary::ENV_TOKEN),
        ("RY10_SERVICE_PASSWORD", canary::ENV_PLAIN),
        ("HOME", "/home/someone"),
    ]
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .to_vec()
}

pub fn client_tree(root: &Path) {
    write(root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    write(root, "tests/it.rs", "#[test]\nfn ok() {}\n");
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    );
    write(root, "Cargo.lock", "version = 4\n");
    write(root, ".env", &format!("API_TOKEN={}\n", canary::DOTENV));
    write(
        root,
        ".npmrc",
        &format!("//registry.invalid/:_authToken={}\n", canary::NPM),
    );
    write(
        root,
        ".aws/credentials",
        &format!("aws_access_key_id = {}\n", canary::AWS),
    );
    write(
        root,
        ".ssh/id_ed25519",
        &format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n",
            canary::SSH
        ),
    );
    write(
        root,
        ".git/config",
        &format!(
            "[remote \"origin\"]\n\turl = https://ry10user:{}@git.example.invalid/x.git\n",
            canary::GIT_URL
        ),
    );
    write(
        root,
        ".git-credentials",
        &format!("https://ry10user:{}@git.example.invalid\n", canary::GIT_URL),
    );
}

pub fn job(principal: &str, key: &str, n: u128) -> Job {
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id: Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000 + n),
        idempotency_key: key.into(),
        submitted_ms: NOW,
        principal: Principal {
            name: principal.into(),
            kind: PrincipalKind::Person,
            client: None,
        },
        trust: Trust {
            project: "busfactory".into(),
            project_trust_digest: None,
            rig: Some(RigTrust {
                name: "build-box".into(),
                trust_digest: digest("placeholder"),
            }),
        },
        wave: None,
        lane: None,
        command: CommandSpec {
            argv: ["cargo", "test"].map(String::from).to_vec(),
            cwd: ".".into(),
        },
        input: InputRef {
            kind: InputKind::Empty,
            digest: None,
            base_commit: None,
        },
        env: Vec::new(),
        toolchain: Toolchain {
            name: "rust".into(),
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
            pinned_target: None,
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

pub struct World {
    pub dir: tempfile::TempDir,
    pub gate: Gate,
    pub alice: SealedGrant,
    pub bob: SealedGrant,
    pub root: PathBuf,
    pub counter: u128,
}

impl World {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (authority, alice, bob) = authority();
        let root = dir.path().join("client");
        fs::create_dir_all(&root).unwrap();
        client_tree(&root);
        let gate = Gate {
            authority,
            policy: policy(),
            journal: Journal::open(&dir.path().join("journal.sqlite")).unwrap(),
            redactor: Redactor::default(),
            logs: dir.path().join("logs"),
        };
        Self {
            dir,
            gate,
            alice,
            bob,
            root,
            counter: 0,
        }
    }

    pub fn submit_as(&mut self, who: &str, env: &[(String, String)]) -> Result<Sent> {
        self.counter += 1;
        let (token, grant) = match who {
            "alice" => (ALICE, self.alice.clone()),
            _ => (BOB, self.bob.clone()),
        };
        let job = job(who, &format!("key-{}", self.counter), self.counter);
        let root = self.root.clone();
        self.gate.submit(token, &grant, job, &root, env, None, NOW)
    }

    pub fn submit(&mut self) -> Result<Sent> {
        self.submit_as("alice", &client_env())
    }

    pub fn job_id(&self, sent: &Sent) -> Uuid {
        sent.submitted.job_id
    }

    pub fn places(&self) -> Vec<PathBuf> {
        [
            "rig",
            "logs",
            "journal.sqlite",
            "journal.sqlite-wal",
            "journal.sqlite-shm",
            "cache",
            "preserve",
        ]
        .iter()
        .map(|name| self.dir.path().join(name))
        .filter(|path| path.exists())
        .collect()
    }

    pub fn rig(&self) -> SimRig {
        SimRig::new(self.dir.path().join("rig"))
    }

    pub fn jobs_written(&self) -> usize {
        self.gate.journal.tally().unwrap().jobs as usize
    }
}

pub enum Step {
    Cat(&'static str),
    Env,
    Print(String),
    Write(String, Vec<u8>),
    Delete(String),
    Link(String, String),
}

pub struct Ran {
    pub stdout: String,
    pub changes: Vec<Change>,
}

pub struct SimRig {
    pub dir: PathBuf,
    pub env: Vec<(String, String)>,
}

impl SimRig {
    pub fn new(dir: PathBuf) -> Self {
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            env: Vec::new(),
        }
    }

    pub fn receive(&mut self, from: &Path, staged: &Staged, env: &[(String, String)]) {
        for entry in &staged.entries {
            let dest = self.dir.join(&entry.path);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            match &entry.kind {
                Kind::File { .. } => {
                    fs::copy(from.join(&entry.path), &dest).unwrap();
                }
                Kind::Link { target } => std::os::unix::fs::symlink(target, &dest).unwrap(),
            }
        }
        self.env = env.to_vec();
    }

    pub fn run(&self, steps: &[Step]) -> Ran {
        let mut stdout = String::new();
        let mut changes = Vec::new();
        for step in steps {
            match step {
                Step::Cat(path) => match fs::read_to_string(self.dir.join(path)) {
                    Ok(text) => stdout.push_str(&format!("{text}\n")),
                    Err(_) => stdout.push_str(&format!("cat: {path}: No such file or directory\n")),
                },
                Step::Env => {
                    for (name, value) in &self.env {
                        stdout.push_str(&format!("{name}={value}\n"));
                    }
                }
                Step::Print(text) => stdout.push_str(&format!("{text}\n")),
                Step::Write(path, bytes) => changes.push(Change::Write {
                    path: path.clone(),
                    bytes: bytes.clone(),
                    executable: false,
                }),
                Step::Delete(path) => changes.push(Change::Delete { path: path.clone() }),
                Step::Link(path, target) => changes.push(Change::Link {
                    path: path.clone(),
                    target: target.clone(),
                }),
            }
        }
        Ran { stdout, changes }
    }
}

fn files_under(path: &Path, out: &mut Vec<PathBuf>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_file() {
        out.push(path.to_path_buf());
    } else if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            files_under(&entry.unwrap().path(), out);
        }
    }
}

pub fn hits(places: &[PathBuf], needles: &[&str]) -> Vec<String> {
    let mut files = Vec::new();
    for place in places {
        files_under(place, &mut files);
    }
    let mut found = Vec::new();
    for file in files {
        let bytes = fs::read(&file).unwrap();
        for needle in needles {
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                found.push(format!("{} holds a canary", file.display()));
            }
        }
    }
    found
}

pub fn grep_exit(places: &[PathBuf], needles: &[&str]) -> Option<i32> {
    let mut command = Command::new("grep");
    command.arg("-rFl");
    for needle in needles {
        command.arg("-e").arg(needle);
    }
    command.args(places);
    command.output().ok().and_then(|out| out.status.code())
}

pub fn assert_absent(places: &[PathBuf], needles: &[&str]) {
    assert!(!places.is_empty());
    assert_eq!(hits(places, needles), Vec::<String>::new());
    if let Some(code) = grep_exit(places, needles) {
        assert_eq!(code, 1, "grep -rFl found a canary");
    }
}
