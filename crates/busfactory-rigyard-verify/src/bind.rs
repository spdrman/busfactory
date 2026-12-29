use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_journal::Journal;
use uuid::Uuid;

use crate::bundle::{Binding, Bundle, RunFacts, StepEntry};
use crate::facts::Facts;
use crate::run::RunRecord;
use crate::{Error, Result};

pub fn bind(
    journal: &mut Journal,
    record: &RunRecord,
    folder: &str,
    facts: &Facts,
    principal: &str,
    now_ms: u64,
) -> Result<Bundle> {
    let Some(ended) = record.end else {
        return Err(Error::Refused(format!(
            "{folder} has not ended, so there is nothing to bind"
        )));
    };
    if record.commit != facts.commit {
        return Err(Error::Refused(format!(
            "{folder} ran on {} and the worktree is at {} now, so there is nothing to bind",
            record.commit, facts.commit
        )));
    }
    let mut steps = Vec::new();
    for (index, step) in record.steps.iter().enumerate() {
        let job = Job {
            schema_version: SchemaVersion::CURRENT,
            job_id: Uuid::now_v7(),
            idempotency_key: format!("wf:{}:{folder}:{index}:{}", record.wave, step.name),
            submitted_ms: record.start,
            principal: Principal {
                name: principal.into(),
                kind: PrincipalKind::Automation,
                client: Some("wave-factory".into()),
            },
            trust: Trust {
                project: facts.project.clone(),
                project_trust_digest: None,
                rig: None,
            },
            wave: Some(record.wave.clone()),
            lane: None,
            command: CommandSpec {
                argv: vec!["sh".into(), "-c".into(), step.run.clone()],
                cwd: ".".into(),
            },
            input: InputRef {
                kind: InputKind::Tree,
                digest: Some(facts.input.clone()),
                base_commit: Some(facts.commit.clone()),
            },
            env: Vec::new(),
            toolchain: facts.toolchain.clone(),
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
                execution_timeout_seconds: 86_400,
            },
            priority: Priority::Normal,
            imported_from: None,
        };
        let job_id = job.job_id;
        if !journal.submit(&job)?.created {
            return Err(Error::Refused(format!(
                "step {} of {folder} is bound already",
                step.name
            )));
        }
        let attempt_id = Uuid::now_v7();
        journal.record_intent(
            job_id,
            attempt_id,
            &DispatchIntent {
                recorded_ms: record.start,
                target: Target {
                    kind: TargetKind::Local,
                    name: "wave-factory".into(),
                    arch: None,
                    id: None,
                },
                reservation_id: None,
                host_limit: None,
            },
        )?;
        journal.confirm_launch(
            attempt_id,
            &LaunchFacts {
                launched_ms: record.start,
                handle: None,
                image_digest: None,
                applied_limits: None,
            },
        )?;
        let class = if step.exit == 0 {
            OutcomeClass::Succeeded
        } else {
            OutcomeClass::CommandFailed
        };
        journal.close(
            attempt_id,
            now_ms,
            &Evidence {
                started_ms: Some(record.start),
                ended_ms: Some(ended),
                outcome: Outcome {
                    class,
                    unknown_reason: None,
                    end_evidence: EndEvidence::RuntimeReport,
                    command_exit_code: Some(step.exit),
                    signal: None,
                    raw_exit: None,
                    oom: OomEvidence::None,
                    error_code: None,
                    message: None,
                },
                usage: Usage::default(),
                artifacts: Artifacts::default(),
                logs: Vec::new(),
            },
        )?;
        steps.push(StepEntry::from_latest(
            journal,
            attempt_id,
            &step.name,
            &step.run,
            u32::try_from(step.warnings).unwrap_or(u32::MAX),
        )?);
    }
    Bundle {
        schema_version: SchemaVersion::CURRENT,
        wave: record.wave.clone(),
        part: record.part.clone(),
        run: RunFacts {
            folder: folder.into(),
            start_ms: record.start,
            ended: true,
            exit: record.exit,
            dirty: record.dirty,
        },
        binding: Binding {
            input: facts.input.clone(),
            commit: facts.commit.clone(),
            policy: facts.policy.clone(),
            steps: facts.steps.clone(),
            toolchain: facts.toolchain.clone(),
        },
        steps,
        digest: None,
    }
    .seal()
}
