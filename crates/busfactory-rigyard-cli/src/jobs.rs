use std::io::{Read, Seek, SeekFrom};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::model::{Limits, Refusal, Status, Submission};
use busfactory_rigyard_admission::Error as LedgerError;
use busfactory_rigyard_journal::schema::{
    Artifacts, CommandSpec, DispatchIntent, EndEvidence, Evidence, InputKind, InputRef, Job,
    Limits as JobLimits, OomEvidence, Outcome, OutcomeClass, Placement, Principal, PrincipalKind,
    Priority, ResourceRequest, SchemaVersion, Target, TargetKind, Toolchain, Trust, Usage,
};
use busfactory_rigyard_launch::spec::Level;
use uuid::Uuid;

use crate::exit::{Fail, Res, NOT_FOUND, RETRY_AMBIGUOUS, USAGE};
use crate::state::{now_ms, refuse_local_work, tick, State};
use crate::view::{job_view, JobView};

pub struct SubmitSpec {
    pub argv: Vec<String>,
    pub cwd: String,
    pub project: String,
    pub client: Option<String>,
    pub priority: Priority,
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub host: Option<String>,
    pub idempotency_key: Option<String>,
    pub queue_timeout: Option<u64>,
    pub timeout: u64,
}

pub fn parse_cpus(text: &str) -> Res<u64> {
    let value: f64 = text
        .trim()
        .parse()
        .map_err(|_| Fail::new(USAGE, format!("{text:?} is not a number of CPUs")))?;
    if value <= 0.0 || value > 4096.0 {
        return Err(Fail::new(USAGE, format!("{text:?} CPUs is out of range")));
    }
    Ok((value * 1_000_000_000.0).round() as u64)
}

pub fn parse_size(text: &str) -> Res<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number
        .parse()
        .map_err(|_| Fail::new(USAGE, format!("{text:?} is not a size like 512MiB or 4GiB")))?;
    let scale: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kib" => 1024.0,
        "m" | "mib" => 1024.0 * 1024.0,
        "g" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => {
            return Err(Fail::new(
                USAGE,
                format!("{text:?} is not a size like 512MiB or 4GiB"),
            ))
        }
    };
    let bytes = (number * scale).round();
    if bytes < 1.0 {
        return Err(Fail::new(USAGE, format!("{text:?} is too small")));
    }
    Ok(bytes as u64)
}

pub fn parse_priority(text: &str) -> Res<Priority> {
    match text {
        "low" => Ok(Priority::Low),
        "normal" => Ok(Priority::Normal),
        "high" => Ok(Priority::High),
        other => Err(Fail::new(
            USAGE,
            format!("priority is low, normal or high, not {other:?}"),
        )),
    }
}

pub fn resolve(state: &State, text: &str) -> Res<Uuid> {
    if let Ok(id) = text.parse::<Uuid>() {
        return Ok(id);
    }
    let all = state.journal.jobs()?;
    let matching: Vec<Uuid> = all
        .into_iter()
        .filter(|id| {
            let full = id.to_string();
            full.starts_with(text) || full.ends_with(text)
        })
        .collect();
    match matching.as_slice() {
        [one] => Ok(*one),
        [] => Err(Fail::new(NOT_FOUND, format!("no job {text}"))),
        _ => Err(Fail::new(
            USAGE,
            format!("{text:?} matches more than one job; give more of the id"),
        )),
    }
}

pub fn job_of(spec: &SubmitSpec) -> Job {
    let job_id = Uuid::now_v7();
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id,
        idempotency_key: spec
            .idempotency_key
            .clone()
            .unwrap_or_else(|| job_id.to_string()),
        submitted_ms: now_ms(),
        principal: Principal {
            name: std::env::var("USER")
                .ok()
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| "unknown".to_owned()),
            kind: PrincipalKind::Person,
            client: spec.client.clone(),
        },
        trust: Trust {
            project: spec.project.clone(),
            project_trust_digest: None,
            rig: None,
        },
        wave: None,
        lane: None,
        command: CommandSpec {
            argv: spec.argv.clone(),
            cwd: spec.cwd.clone(),
        },
        input: InputRef {
            kind: InputKind::Empty,
            digest: None,
            base_commit: None,
        },
        env: Vec::new(),
        toolchain: Toolchain {
            name: "host".into(),
            channel: None,
            image_alias: None,
        },
        resources: ResourceRequest {
            nano_cpus: spec.nano_cpus,
            memory_bytes: spec.memory_bytes,
            disk_bytes: None,
            pids: None,
            gpus: 0,
        },
        placement: Placement {
            platform: None,
            requires: Vec::new(),
            pinned_target: spec.host.clone(),
            allow_fallback: false,
        },
        limits: JobLimits {
            queue_timeout_seconds: spec.queue_timeout,
            execution_timeout_seconds: spec.timeout,
        },
        priority: spec.priority,
        imported_from: None,
    }
}

pub fn submit(state: &mut State, spec: &SubmitSpec) -> Res<(JobView, bool)> {
    refuse_local_work()?;
    let job = job_of(spec);
    let job_id = job.job_id;
    let submitted = state.journal.submit(&job)?;
    if submitted.created {
        state.probe_local()?;
        let status = state
            .ledger
            .submit(&Submission::from_job(&job, 1), tick())?;
        if let Status::Refused(list) = status {
            settle_refused(state, job_id, &list)?;
        }
    }
    Ok((job_view(state, submitted.job_id)?, submitted.created))
}

pub fn settle_refused(state: &mut State, job_id: Uuid, list: &[Refusal]) -> Res<()> {
    if !state.journal.attempts(job_id)?.is_empty() {
        return Ok(());
    }
    let attempt = Uuid::now_v7();
    state.journal.record_intent(
        job_id,
        attempt,
        &DispatchIntent {
            recorded_ms: now_ms(),
            target: Target {
                kind: TargetKind::Unplaced,
                name: "none".into(),
                arch: None,
                id: None,
            },
            reservation_id: None,
            host_limit: None,
        },
    )?;
    state.journal.close(
        attempt,
        now_ms(),
        &Evidence {
            started_ms: None,
            ended_ms: None,
            outcome: Outcome {
                class: OutcomeClass::Rejected,
                unknown_reason: None,
                end_evidence: EndEvidence::None,
                command_exit_code: None,
                signal: None,
                raw_exit: None,
                oom: OomEvidence::None,
                error_code: Some("unschedulable".into()),
                message: Some(
                    list.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
            },
            usage: Usage::default(),
            artifacts: Artifacts::default(),
            logs: Vec::new(),
        },
    )?;
    Ok(())
}

pub fn cancel(state: &mut State, job_id: Uuid) -> Res<JobView> {
    let view = job_view(state, job_id)?;
    if view.is_over() {
        return Ok(view);
    }
    state.journal.request_cancel(job_id, now_ms())?;
    if view.state == "queued" {
        match state.ledger.cancel(job_id, 1, tick()) {
            Ok(()) | Err(LedgerError::State(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    job_view(state, job_id)
}

pub fn retry(state: &mut State, job_id: Uuid, acknowledge_unknown: bool) -> Res<(JobView, bool)> {
    refuse_local_work()?;
    let old = job_view(state, job_id)?;
    if !old.is_over() {
        return Err(Fail::new(
            USAGE,
            format!(
                "job {job_id} is still {}; cancel it or wait for it first",
                old.state
            ),
        ));
    }
    if old.state == "unknown" && !acknowledge_unknown {
        return Err(Fail::new(
            RETRY_AMBIGUOUS,
            format!(
                "the earlier attempt of {job_id} ended in a way nobody has proven, so it may already have had effects. Look at it with rigyard status, then run retry again with --acknowledge-unknown if running the command twice is safe"
            ),
        ));
    }
    let job = state
        .journal
        .job(job_id)?
        .ok_or_else(|| Fail::new(NOT_FOUND, format!("no job {job_id}")))?;
    let pinned = if old.state == "unknown" {
        old.host.clone().or(job.placement.pinned_target.clone())
    } else {
        job.placement.pinned_target.clone()
    };
    submit(
        state,
        &SubmitSpec {
            argv: job.command.argv,
            cwd: job.command.cwd,
            project: job.trust.project,
            client: job.principal.client,
            priority: job.priority,
            nano_cpus: job.resources.nano_cpus,
            memory_bytes: job.resources.memory_bytes,
            host: pinned,
            idempotency_key: Some(format!("retry:{job_id}:{}", Uuid::now_v7())),
            queue_timeout: job.limits.queue_timeout_seconds,
            timeout: job.limits.execution_timeout_seconds,
        },
    )
}

pub fn tune(
    state: &mut State,
    alias: &str,
    slots: Option<u32>,
    headroom_nano_cpus: Option<u64>,
    headroom_memory_bytes: Option<u64>,
    max_probe_age: Option<u64>,
) -> Res<Limits> {
    let now = tick();
    let current = state
        .ledger
        .hosts(now)?
        .into_iter()
        .find(|h| h.aliases.iter().any(|a| a == alias) || h.host_id == alias)
        .ok_or_else(|| Fail::new(NOT_FOUND, format!("no host {alias}; run hosts probe first")))?
        .limits;
    let next = Limits {
        slots: slots.unwrap_or(current.slots),
        headroom_nano_cpus: headroom_nano_cpus.unwrap_or(current.headroom_nano_cpus),
        headroom_memory_bytes: headroom_memory_bytes.unwrap_or(current.headroom_memory_bytes),
        max_probe_age: max_probe_age.unwrap_or(current.max_probe_age),
    };
    state.ledger.set_limits(alias, &next, now)?;
    Ok(next)
}

pub fn spawn_driver(job_id: &str, min_level: Level) -> Res<Child> {
    use std::os::unix::process::CommandExt;
    Ok(Command::new(std::env::current_exe()?)
        .args(["drive", job_id, "--min-level", &min_level.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?)
}

pub fn list(state: &State, only: Option<&str>, limit: usize) -> Res<Vec<JobView>> {
    let mut found = Vec::new();
    for id in state.journal.jobs()? {
        if found.len() >= limit {
            break;
        }
        let view = job_view(state, id)?;
        if only.is_none_or(|wanted| view.state == wanted) {
            found.push(view);
        }
    }
    Ok(found)
}

pub fn log_page(state: &State, job_id: Uuid, offset: u64, limit: u64) -> Res<(Vec<u8>, u64)> {
    let Some(attempt) = state.journal.attempts(job_id)?.last().map(|a| a.number) else {
        return Ok((Vec::new(), 0));
    };
    let path = state
        .dir
        .join("logs")
        .join(format!("{job_id}-{attempt}.log"));
    let Ok(mut file) = std::fs::File::open(path) else {
        return Ok((Vec::new(), 0));
    };
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(offset.min(size)))?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok((bytes, size))
}

pub fn wait(
    state: &State,
    job_id: Uuid,
    timeout: Option<Duration>,
    mut abandoned: impl FnMut() -> bool,
) -> Res<(JobView, bool)> {
    let end = timeout.map(|t| Instant::now() + t);
    loop {
        let view = job_view(state, job_id)?;
        if view.is_over() {
            return Ok((view, true));
        }
        if abandoned() || end.is_some_and(|e| Instant::now() >= e) {
            return Ok((view, false));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
