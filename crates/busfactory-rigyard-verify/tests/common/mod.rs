#![allow(dead_code)]

use std::path::PathBuf;

use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_journal::Journal;
use busfactory_rigyard_verify::bind::bind;
use busfactory_rigyard_verify::bundle::Bundle;
use busfactory_rigyard_verify::facts::Facts;
use busfactory_rigyard_verify::recheck::{recheck, Rejection, Verdict};
use busfactory_rigyard_verify::run::{RunRecord, StepRecord};
use tempfile::TempDir;
use uuid::Uuid;

pub const START: u64 = 1_700_000_000_000;
pub const BOUND_AT: u64 = 1_700_000_100_000;
pub const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub struct Fx {
    pub dir: TempDir,
    pub path: PathBuf,
    pub journal: Journal,
}

impl Fx {
    pub fn new() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let journal = Journal::open(&path).unwrap();
        Fx { dir, path, journal }
    }

    pub fn bound(&mut self) -> Bundle {
        bind(
            &mut self.journal,
            &record(),
            "gate-a",
            &facts(),
            "tester",
            BOUND_AT,
        )
        .unwrap()
    }

    pub fn bound_again(&mut self) -> Bundle {
        let mut run = record();
        run.start += 1;
        bind(
            &mut self.journal,
            &run,
            "gate-a-2",
            &facts(),
            "tester",
            BOUND_AT,
        )
        .unwrap()
    }

    pub fn check(&self, bundle: &Bundle, now: &Facts, latest: Option<&str>) -> Verdict {
        recheck(&self.journal, bundle, now, latest)
    }

    pub fn fresh(&self, bundle: &Bundle) -> Verdict {
        self.check(bundle, &facts(), Some("gate-a"))
    }
}

pub fn toolchain() -> Toolchain {
    Toolchain {
        name: "rustc".into(),
        channel: Some("1.99.1 abc123".into()),
        image_alias: None,
    }
}

pub fn facts() -> Facts {
    Facts {
        project: "fixture".into(),
        input: Digest::of(b"tree-1"),
        commit: COMMIT.into(),
        clean: true,
        policy: Digest::of(b"policy-1"),
        steps: ["known reds", "notes", "tests", "lint"]
            .map(String::from)
            .to_vec(),
        toolchain: toolchain(),
    }
}

pub fn step(name: &str, exit: i32, warnings: usize) -> StepRecord {
    StepRecord {
        name: name.into(),
        run: format!("run {name}"),
        exit,
        seconds: 1.5,
        warnings,
    }
}

pub fn record() -> RunRecord {
    RunRecord {
        part: "a".into(),
        commit: COMMIT.into(),
        branch: Some("main".into()),
        dirty: false,
        wave: "001-parser".into(),
        start: START,
        end: Some(START + 9_000),
        exit: Some(0),
        steps: ["known reds", "notes", "tests", "lint"]
            .iter()
            .map(|name| step(name, 0, 0))
            .collect(),
    }
}

pub fn reseal(mut bundle: Bundle, change: impl FnOnce(&mut Bundle)) -> Bundle {
    change(&mut bundle);
    bundle.digest = None;
    bundle.seal().unwrap()
}

pub fn rejected(verdict: &Verdict) -> &[Rejection] {
    match verdict {
        Verdict::Rejected(reasons) => reasons,
        Verdict::Holds => &[],
    }
}

pub fn has(verdict: &Verdict, wanted: impl Fn(&Rejection) -> bool) -> bool {
    rejected(verdict).iter().any(wanted)
}

pub fn matrix(case: &str, verdict: &Verdict) {
    let codes: Vec<&str> = rejected(verdict).iter().map(Rejection::code).collect();
    println!("MATRIX|{case}|{}", codes.join(","));
}

pub fn manual_job(key: &str) -> Job {
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id: Uuid::now_v7(),
        idempotency_key: key.into(),
        submitted_ms: START,
        principal: Principal {
            name: "tester".into(),
            kind: PrincipalKind::Automation,
            client: Some("wave-factory".into()),
        },
        trust: Trust {
            project: "fixture".into(),
            project_trust_digest: None,
            rig: None,
        },
        wave: Some("001-parser".into()),
        lane: None,
        command: CommandSpec {
            argv: ["sh", "-c", "run tests"].map(String::from).to_vec(),
            cwd: ".".into(),
        },
        input: InputRef {
            kind: InputKind::Tree,
            digest: Some(facts().input),
            base_commit: Some(COMMIT.into()),
        },
        env: Vec::new(),
        toolchain: toolchain(),
        resources: ResourceRequest {
            nano_cpus: 0,
            memory_bytes: 0,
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
            execution_timeout_seconds: 3600,
        },
        priority: Priority::Normal,
        imported_from: None,
    }
}

pub fn local_intent() -> DispatchIntent {
    DispatchIntent {
        recorded_ms: START,
        target: Target {
            kind: TargetKind::Local,
            name: "wave-factory".into(),
            arch: None,
            id: None,
        },
        reservation_id: None,
        host_limit: None,
    }
}

pub fn launch() -> LaunchFacts {
    LaunchFacts {
        launched_ms: START,
        handle: None,
        image_digest: None,
        applied_limits: None,
    }
}

pub fn succeeded() -> Evidence {
    Evidence {
        started_ms: Some(START),
        ended_ms: Some(START + 1_000),
        outcome: Outcome {
            class: OutcomeClass::Succeeded,
            unknown_reason: None,
            end_evidence: EndEvidence::RuntimeReport,
            command_exit_code: Some(0),
            signal: None,
            raw_exit: None,
            oom: OomEvidence::None,
            error_code: None,
            message: None,
        },
        usage: Usage::default(),
        artifacts: Artifacts::default(),
        logs: Vec::new(),
    }
}
