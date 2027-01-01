#![allow(dead_code)]

use busfactory_rigyard_journal::canon::body_digest;
use busfactory_rigyard_journal::schema::*;
use serde_json::Value;
use uuid::Uuid;

pub fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000 + n)
}

pub fn digest(seed: &str) -> Digest {
    Digest::of(seed.as_bytes())
}

pub fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for key in keys {
                out.insert(key.clone(), sorted(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

pub fn pretty(value: &Value) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(&sorted(value)).unwrap()
    )
}

pub fn job_full() -> Job {
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id: id(1),
        idempotency_key: "wave-7-lane-2-check".into(),
        submitted_ms: 1_000,
        principal: Principal {
            name: "alice".into(),
            kind: PrincipalKind::Automation,
            client: Some("wave-factory".into()),
        },
        trust: Trust {
            project: "busfactory".into(),
            project_trust_digest: Some(digest("project-trust")),
            rig: Some(RigTrust {
                name: "build-box".into(),
                trust_digest: digest("rig-trust"),
            }),
        },
        wave: Some("wave-7".into()),
        lane: Some("lane-2".into()),
        command: CommandSpec {
            argv: ["cargo", "test", "-p", "busfactory-depot-core"]
                .map(String::from)
                .to_vec(),
            cwd: ".".into(),
        },
        input: InputRef {
            kind: InputKind::Tree,
            digest: Some(digest("tree")),
            base_commit: Some("a773aaf17ece85e9f49323e526e1b73f50576d1f".into()),
        },
        env: vec![
            EnvEntry {
                name: "CARGO_TERM_COLOR".into(),
                value: Some("never".into()),
                redacted: false,
            },
            EnvEntry {
                name: "REGISTRY_TOKEN".into(),
                value: None,
                redacted: true,
            },
        ],
        toolchain: Toolchain {
            name: "rust".into(),
            channel: Some("1.89".into()),
            image_alias: Some("rust".into()),
        },
        resources: ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 << 30,
            disk_bytes: Some(20 << 30),
            pids: Some(4096),
            gpus: 0,
        },
        placement: Placement {
            platform: Some(Arch::Arm64),
            requires: vec!["bench".into()],
            pinned_target: Some("host-a".into()),
            allow_fallback: false,
        },
        limits: Limits {
            queue_timeout_seconds: Some(1800),
            execution_timeout_seconds: 3600,
        },
        priority: Priority::High,
        imported_from: None,
    }
}

pub fn job_with(key: &str, n: u128) -> Job {
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id: id(n),
        idempotency_key: key.into(),
        submitted_ms: 1_000 + n as u64,
        principal: Principal {
            name: "bob".into(),
            kind: PrincipalKind::Person,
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
            argv: vec!["true".into()],
            cwd: ".".into(),
        },
        input: InputRef {
            kind: InputKind::Empty,
            digest: None,
            base_commit: None,
        },
        env: Vec::new(),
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

pub fn local_target() -> Target {
    Target {
        kind: TargetKind::Local,
        name: "this-host".into(),
        arch: Some(Arch::Amd64),
        id: None,
    }
}

pub fn intent_local() -> DispatchIntent {
    DispatchIntent {
        recorded_ms: 2_000,
        target: local_target(),
        reservation_id: Some("slot-1".into()),
        host_limit: Some(HostLimit {
            scope: "this-host".into(),
            generation: 3,
            limit_in_force: 2,
            running_before: 1,
        }),
    }
}

pub fn intent_offrig() -> DispatchIntent {
    DispatchIntent {
        recorded_ms: 2_000,
        target: Target {
            kind: TargetKind::Offrig,
            name: "remote-rig".into(),
            arch: Some(Arch::Amd64),
            id: None,
        },
        reservation_id: None,
        host_limit: None,
    }
}

pub fn launch_at(ms: u64) -> LaunchFacts {
    LaunchFacts {
        launched_ms: ms,
        handle: Some("wrapper-4242".into()),
        image_digest: Some(digest("image")),
        applied_limits: Some(AppliedLimits {
            memory_max_bytes: Some(6_442_450_944),
            memory_swap_max_bytes: Some(0),
            cpu_quota_us: Some(300_000),
            cpu_period_us: Some(100_000),
            pids_max: Some(4096),
        }),
    }
}

pub fn outcome(
    class: OutcomeClass,
    end_evidence: EndEvidence,
    command_exit_code: Option<i32>,
    signal: Option<i32>,
) -> Outcome {
    Outcome {
        class,
        unknown_reason: (class == OutcomeClass::Unknown).then_some(UnknownReason::CrashRecovery),
        end_evidence,
        command_exit_code,
        signal,
        raw_exit: None,
        oom: OomEvidence::None,
        error_code: None,
        message: None,
    }
}

pub fn evidence(outcome: Outcome) -> Evidence {
    Evidence {
        started_ms: Some(3_000),
        ended_ms: Some(9_000),
        outcome,
        usage: Usage {
            peak_memory_bytes: Some(1 << 30),
            cpu_usec: Some(12_000_000),
        },
        artifacts: Artifacts::default(),
        logs: Vec::new(),
    }
}

pub fn succeeded() -> Evidence {
    evidence(outcome(
        OutcomeClass::Succeeded,
        EndEvidence::RuntimeReport,
        Some(0),
        None,
    ))
}

pub fn command_failed(code: i32) -> Evidence {
    evidence(outcome(
        OutcomeClass::CommandFailed,
        EndEvidence::RuntimeReport,
        Some(code),
        None,
    ))
}

pub fn cancelled() -> Evidence {
    evidence(outcome(
        OutcomeClass::Cancelled,
        EndEvidence::RuntimeReport,
        None,
        Some(15),
    ))
}

pub fn unknown() -> Evidence {
    let mut e = evidence(outcome(
        OutcomeClass::Unknown,
        EndEvidence::None,
        None,
        None,
    ));
    e.started_ms = None;
    e.ended_ms = None;
    e
}

pub fn rejected() -> Evidence {
    let mut e = evidence(outcome(
        OutcomeClass::Rejected,
        EndEvidence::RuntimeReport,
        None,
        None,
    ));
    e.started_ms = None;
    e.ended_ms = None;
    e
}

pub fn sealed(mut receipt: Receipt) -> Receipt {
    receipt.digest = Some(body_digest(&serde_json::to_value(&receipt).unwrap()).unwrap());
    receipt
}

pub fn receipt(
    n: u128,
    class: OutcomeClass,
    evidence: EndEvidence,
    exit: Option<i32>,
    signal: Option<i32>,
) -> Receipt {
    let launched = !matches!(class, OutcomeClass::Rejected);
    sealed(Receipt {
        schema_version: SchemaVersion::CURRENT,
        job_id: id(1),
        attempt_id: id(100 + n),
        revision: 1,
        previous_digest: None,
        created_ms: 9_500,
        target: local_target(),
        launch: launched.then(|| launch_at(2_500)),
        timings: Timings {
            submitted_ms: 1_000,
            intent_ms: 2_000,
            launched_ms: launched.then_some(2_500),
            started_ms: launched.then_some(3_000),
            ended_ms: launched.then_some(9_000),
            cancel_requested_ms: (class == OutcomeClass::Cancelled).then_some(8_000),
        },
        outcome: outcome(class, evidence, exit, signal),
        usage: Usage {
            peak_memory_bytes: Some(1 << 30),
            cpu_usec: Some(12_000_000),
        },
        artifacts: Artifacts::default(),
        logs: Vec::new(),
        digest: None,
        signature: None,
    })
}

pub fn receipt_attestation() -> Receipt {
    let mut r = receipt(
        9,
        OutcomeClass::Succeeded,
        EndEvidence::RuntimeReport,
        Some(0),
        None,
    );
    r.target = Target {
        kind: TargetKind::DepotBus,
        name: "bus-arm-1".into(),
        arch: Some(Arch::Arm64),
        id: Some("0b7e4f1e-0000-4000-8000-000000000001".into()),
    };
    r.artifacts = Artifacts {
        files: vec![Artifact {
            name: "target/report.json".into(),
            size: 2048,
            digest: digest("report"),
        }],
        missing: Vec::new(),
        left_out: vec!["target/debug".into(), "node_modules".into()],
        write_back: WriteBack::Applied,
    };
    r.logs = vec![LogDigest {
        stream: LogStream::Combined,
        bytes: 4096,
        digest: digest("log"),
        truncated: false,
    }];
    r.signature = Some(Signature {
        alg: "ed25519".into(),
        key_id: "coordinator-1".into(),
        value: "c2lnbmF0dXJlLXBsYWNlaG9sZGVyLW5vdC1hLXJlYWwtc2lnbmF0dXJl".into(),
    });
    sealed(r)
}

pub fn records() -> Vec<(&'static str, Value)> {
    let mut unknown_receipt = receipt(7, OutcomeClass::Unknown, EndEvidence::None, None, None);
    unknown_receipt.launch = None;
    unknown_receipt.timings.launched_ms = None;
    unknown_receipt.timings.started_ms = None;
    unknown_receipt.timings.ended_ms = None;
    unknown_receipt.outcome.unknown_reason = Some(UnknownReason::CrashRecovery);
    let unknown_receipt = sealed(unknown_receipt);
    let mut resolved = receipt(
        7,
        OutcomeClass::Succeeded,
        EndEvidence::RemoteAck,
        Some(0),
        None,
    );
    resolved.revision = 2;
    resolved.previous_digest = unknown_receipt.digest.clone();
    let resolved = sealed(resolved);
    let mut minimal_job = job_with("minimal", 2);
    minimal_job.job_id = id(2);
    let mut rejected_receipt = receipt(5, OutcomeClass::Rejected, EndEvidence::None, None, None);
    rejected_receipt.outcome.error_code = Some("command_not_found".into());
    rejected_receipt.target = Target {
        kind: TargetKind::Unplaced,
        name: "unplaced".into(),
        arch: None,
        id: None,
    };
    let rejected_receipt = sealed(rejected_receipt);
    let attempt_intent = Attempt {
        schema_version: SchemaVersion::CURRENT,
        attempt_id: id(101),
        job_id: id(1),
        number: 1,
        phase: AttemptPhase::IntentWritten,
        intent: intent_local(),
        launch: None,
        closed_ms: None,
        held: false,
    };
    let attempt_launched = Attempt {
        phase: AttemptPhase::LaunchConfirmed,
        launch: Some(launch_at(2_500)),
        ..attempt_intent.clone()
    };
    let attempt_held = Attempt {
        phase: AttemptPhase::Closed,
        closed_ms: Some(9_500),
        held: true,
        ..attempt_launched.clone()
    };
    vec![
        ("job_full", serde_json::to_value(job_full()).unwrap()),
        ("job_minimal", serde_json::to_value(minimal_job).unwrap()),
        (
            "attempt_intent_written",
            serde_json::to_value(attempt_intent).unwrap(),
        ),
        (
            "attempt_launch_confirmed",
            serde_json::to_value(attempt_launched).unwrap(),
        ),
        (
            "attempt_closed_held",
            serde_json::to_value(attempt_held).unwrap(),
        ),
        (
            "receipt_succeeded",
            serde_json::to_value(receipt(
                1,
                OutcomeClass::Succeeded,
                EndEvidence::RuntimeReport,
                Some(0),
                None,
            ))
            .unwrap(),
        ),
        (
            "receipt_command_failed",
            serde_json::to_value(receipt(
                2,
                OutcomeClass::CommandFailed,
                EndEvidence::RuntimeReport,
                Some(2),
                None,
            ))
            .unwrap(),
        ),
        (
            "receipt_cancelled",
            serde_json::to_value(receipt(
                3,
                OutcomeClass::Cancelled,
                EndEvidence::RuntimeReport,
                None,
                Some(15),
            ))
            .unwrap(),
        ),
        (
            "receipt_timed_out",
            serde_json::to_value(receipt(
                4,
                OutcomeClass::TimedOut,
                EndEvidence::LocalChildReaped,
                None,
                Some(9),
            ))
            .unwrap(),
        ),
        (
            "receipt_rejected",
            serde_json::to_value(rejected_receipt).unwrap(),
        ),
        (
            "receipt_infrastructure_failed",
            serde_json::to_value(receipt(
                6,
                OutcomeClass::InfrastructureFailed,
                EndEvidence::RuntimeReport,
                None,
                None,
            ))
            .unwrap(),
        ),
        (
            "receipt_unknown",
            serde_json::to_value(unknown_receipt).unwrap(),
        ),
        (
            "receipt_unknown_resolved",
            serde_json::to_value(resolved).unwrap(),
        ),
        (
            "receipt_attestation",
            serde_json::to_value(receipt_attestation()).unwrap(),
        ),
    ]
}
