use std::fs::File;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_rigyard_admission::model::Status;
use busfactory_rigyard_journal::schema::{
    Artifacts, Digest, DispatchIntent, EndEvidence, Evidence, JobPhase, LaunchFacts, LogDigest,
    LogStream, OomEvidence, Outcome, OutcomeClass, Target, TargetKind, UnknownReason, Usage,
};
use busfactory_rigyard_launch::report::{Ending, Report};
use busfactory_rigyard_launch::spec::Level;
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use uuid::Uuid;

use crate::exit::{
    Fail, Res, CANCELLED, LAUNCH_FAILED, OUTCOME_UNKNOWN, PROTECTION_REFUSED, QUEUE_EXPIRED,
    REFUSED, USAGE,
};
use crate::jobs::{cancel, settle_refused, submit, SubmitSpec};
use crate::state::{now_ms, refuse_local_work, tick, State, LOCAL};

pub struct Drive {
    pub min_level: Level,
    pub foreground: bool,
}

pub fn launcher_path() -> Res<PathBuf> {
    if let Some(path) = std::env::var_os("RIGYARD_LAUNCH").filter(|v| !v.is_empty()) {
        return Ok(path.into());
    }
    let sibling = std::env::current_exe()?.with_file_name("rigyard-launch");
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err(Fail::new(
            LAUNCH_FAILED,
            format!(
                "cannot find rigyard-launch next to {}; set RIGYARD_LAUNCH to its path",
                sibling.display()
            ),
        ))
    }
}

pub fn evidence_of(
    report: Option<&Report>,
    cancel_requested: bool,
    log: &[u8],
    started_ms: u64,
    ended_ms: u64,
) -> (Evidence, i32) {
    let blank = Outcome {
        class: OutcomeClass::Succeeded,
        unknown_reason: None,
        end_evidence: EndEvidence::LocalChildReaped,
        command_exit_code: None,
        signal: None,
        raw_exit: None,
        oom: OomEvidence::None,
        error_code: None,
        message: None,
    };
    let unknown = |why: UnknownReason, message: &str| {
        let mut outcome = Outcome::unknown(why);
        outcome.message = Some(message.to_owned());
        (outcome, OUTCOME_UNKNOWN as i32)
    };
    let (outcome, code) = match report {
        None => unknown(
            UnknownReason::ReportMissing,
            "the launcher left no report, so nobody knows whether the command ended",
        ),
        Some(r) if r.leftover > 0 => unknown(
            UnknownReason::BareCodeWithoutProof,
            &format!(
                "{} processes of the job were still alive when the launcher stopped",
                r.leftover
            ),
        ),
        Some(r) => match &r.ending {
            Ending::Exited { code: 0 } => (
                Outcome {
                    command_exit_code: Some(0),
                    ..blank
                },
                0,
            ),
            Ending::Exited { code } => (
                Outcome {
                    class: OutcomeClass::CommandFailed,
                    command_exit_code: Some(*code),
                    ..blank
                },
                *code,
            ),
            Ending::Signaled { signal } | Ending::Terminated { signal } => {
                let class = if cancel_requested {
                    OutcomeClass::Cancelled
                } else {
                    OutcomeClass::CommandFailed
                };
                let code = if cancel_requested {
                    CANCELLED as i32
                } else {
                    128 + signal
                };
                (
                    Outcome {
                        class,
                        signal: Some(*signal),
                        ..blank
                    },
                    code,
                )
            }
            Ending::MemoryLimit {
                rss_bytes,
                limit_bytes,
            } => (
                Outcome {
                    class: OutcomeClass::CommandFailed,
                    signal: Some(9),
                    oom: OomEvidence::Suspected,
                    message: Some(format!(
                        "killed at {rss_bytes} bytes resident, above the {limit_bytes} it was given"
                    )),
                    ..blank
                },
                137,
            ),
            Ending::PidsLimit { count, limit } => (
                Outcome {
                    class: OutcomeClass::CommandFailed,
                    signal: Some(9),
                    message: Some(format!(
                        "killed at {count} processes, above the {limit} it was given"
                    )),
                    ..blank
                },
                137,
            ),
            Ending::OomKilled { kills } => (
                Outcome {
                    class: OutcomeClass::CommandFailed,
                    signal: Some(9),
                    oom: OomEvidence::Proven,
                    message: Some(format!(
                        "the kernel killed {kills} processes of the job for memory"
                    )),
                    ..blank
                },
                137,
            ),
            Ending::ClientGone => (
                Outcome {
                    class: OutcomeClass::InfrastructureFailed,
                    error_code: Some("client_gone".into()),
                    message: Some("the launcher lost its client and stopped the command".into()),
                    ..blank
                },
                LAUNCH_FAILED as i32,
            ),
            Ending::Refused { reason } => (
                Outcome {
                    class: OutcomeClass::Rejected,
                    end_evidence: EndEvidence::RuntimeReport,
                    error_code: Some("protection_refused".into()),
                    message: Some(reason.clone()),
                    ..blank
                },
                PROTECTION_REFUSED as i32,
            ),
            Ending::Failed { reason } => (
                Outcome {
                    class: OutcomeClass::InfrastructureFailed,
                    error_code: Some("launch_failed".into()),
                    message: Some(reason.clone()),
                    ..blank
                },
                LAUNCH_FAILED as i32,
            ),
        },
    };
    let logs = if log.is_empty() {
        Vec::new()
    } else {
        vec![LogDigest {
            stream: LogStream::Combined,
            bytes: log.len() as u64,
            digest: Digest::of(log),
            truncated: false,
        }]
    };
    (
        Evidence {
            started_ms: Some(started_ms),
            ended_ms: Some(ended_ms.max(started_ms)),
            outcome,
            usage: Usage {
                peak_memory_bytes: report.map(|r| r.peaks.rss_bytes),
                cpu_usec: None,
            },
            artifacts: Artifacts::default(),
            logs,
        },
        code,
    )
}

fn say(opts: &Drive, text: &str) {
    if opts.foreground {
        eprintln!("rigyard: {text}");
    }
}

pub fn run_foreground(state: &mut State, spec: &SubmitSpec, min_level: Level) -> Res<i32> {
    let (view, _) = submit(state, spec)?;
    let id: Uuid = view
        .job_id
        .parse()
        .map_err(|_| Fail::new(USAGE, "bad job id"))?;
    if view.state == "refused" {
        for line in &view.refusals {
            eprintln!("rigyard: refused: {line}");
        }
        return Ok(REFUSED as i32);
    }
    drive(
        state,
        id,
        &Drive {
            min_level,
            foreground: true,
        },
    )
}

pub fn drive(state: &mut State, job_id: Uuid, opts: &Drive) -> Res<i32> {
    refuse_local_work()?;
    let job = state
        .journal
        .job(job_id)?
        .ok_or_else(|| Fail::new(crate::exit::NOT_FOUND, format!("no job {job_id}")))?;
    if state.journal.status(job_id)?.phase != JobPhase::Queued {
        return Err(Fail::new(
            USAGE,
            format!("job {job_id} has started already; look at it with status"),
        ));
    }
    let caught = Arc::new(AtomicI32::new(0));
    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    let flag = caught.clone();
    std::thread::spawn(move || {
        for signal in signals.forever() {
            flag.store(signal, Ordering::SeqCst);
        }
    });
    let poll = Duration::from_millis(
        std::env::var("RIGYARD_POLL_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(100),
    );
    let mut told = String::new();
    let mut pass = 0u64;
    loop {
        let signal = caught.load(Ordering::SeqCst);
        if signal != 0 {
            cancel(state, job_id)?;
            return Ok(128 + signal);
        }
        if state.journal.cancel_requested_ms(job_id)?.is_some() {
            return Ok(CANCELLED as i32);
        }
        if pass.is_multiple_of(20) {
            state.probe_local()?;
        }
        pass += 1;
        let now = tick();
        state.ledger.admit(now)?;
        match state.ledger.status(job_id, 1, now)? {
            Status::Admitted(admitted) => {
                let attempt_id = Uuid::now_v7();
                let intent = DispatchIntent {
                    recorded_ms: now_ms(),
                    target: Target {
                        kind: TargetKind::Local,
                        name: LOCAL.into(),
                        arch: None,
                        id: Some(admitted.host_id.clone()),
                    },
                    reservation_id: Some(admitted.reservation_id.clone()),
                    host_limit: Some(admitted.host_limit.clone()),
                };
                if let Err(e) = state.journal.record_intent(job.job_id, attempt_id, &intent) {
                    state.ledger.release(&admitted.reservation_id, tick())?;
                    return if state.journal.cancel_requested_ms(job.job_id)?.is_some() {
                        Ok(CANCELLED as i32)
                    } else {
                        Err(e.into())
                    };
                }
                let log_path = state
                    .dir
                    .join("logs")
                    .join(format!("{}-{}.log", job.job_id, admitted.attempt));
                let report_path = state
                    .dir
                    .join("runs")
                    .join(format!("{}-{}.report.json", job.job_id, admitted.attempt));
                let log = Arc::new(Mutex::new(File::create(&log_path)?));
                let own_terminal = opts.foreground
                    && std::io::stdout().is_terminal()
                    && std::io::stderr().is_terminal();
                let mut command = Command::new(launcher_path()?);
                command
                    .arg("run")
                    .args(["--job", &job.job_id.to_string()])
                    .args(["--attempt", &admitted.attempt.to_string()])
                    .args(["--reservation", &admitted.reservation_id])
                    .args(["--cpus-nano", &job.resources.nano_cpus.to_string()])
                    .args(["--memory-bytes", &job.resources.memory_bytes.to_string()])
                    .args(["--min-level", &opts.min_level.to_string()])
                    .args(["--now", &tick().to_string()])
                    .arg("--ledger")
                    .arg(state.dir.join("ledger.sqlite"))
                    .arg("--workdir")
                    .arg(state.dir.join("runs"))
                    .arg("--report")
                    .arg(&report_path);
                if !job.command.cwd.is_empty() {
                    command.arg("--cwd").arg(&job.command.cwd);
                }
                command
                    .arg("--")
                    .args(&job.command.argv)
                    .env("RIGYARD_JOB", job.job_id.to_string())
                    .env("RIGYARD_ATTEMPT", admitted.attempt.to_string())
                    .env("RIGYARD_LAUNCH_QUIET", "1")
                    .stdin(Stdio::null())
                    .process_group(0);
                if own_terminal {
                    command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
                } else {
                    command.stdout(Stdio::piped()).stderr(Stdio::piped());
                }
                let started_ms = now_ms();
                let mut child = match command.spawn() {
                    Ok(child) => child,
                    Err(e) => {
                        let evidence = Evidence {
                            started_ms: None,
                            ended_ms: None,
                            outcome: Outcome {
                                class: OutcomeClass::InfrastructureFailed,
                                unknown_reason: None,
                                end_evidence: EndEvidence::LocalChildReaped,
                                command_exit_code: None,
                                signal: None,
                                raw_exit: None,
                                oom: OomEvidence::None,
                                error_code: Some("launch_failed".into()),
                                message: Some(format!("cannot start the launcher: {e}")),
                            },
                            usage: Usage::default(),
                            artifacts: Artifacts::default(),
                            logs: Vec::new(),
                        };
                        state.journal.close(attempt_id, now_ms(), &evidence)?;
                        state.ledger.release(&admitted.reservation_id, tick())?;
                        say(opts, &format!("cannot start the launcher: {e}"));
                        return Ok(LAUNCH_FAILED as i32);
                    }
                };
                state.journal.confirm_launch(
                    attempt_id,
                    &LaunchFacts {
                        launched_ms: now_ms(),
                        handle: Some(format!("pid:{}", child.id())),
                        image_digest: None,
                        applied_limits: None,
                    },
                )?;
                let mut copiers = Vec::new();
                let streams: [(Option<Box<dyn Read + Send>>, bool); 2] = [
                    (
                        child
                            .stdout
                            .take()
                            .map(|s| Box::new(s) as Box<dyn Read + Send>),
                        false,
                    ),
                    (
                        child
                            .stderr
                            .take()
                            .map(|s| Box::new(s) as Box<dyn Read + Send>),
                        true,
                    ),
                ];
                for (stream, to_stderr) in streams {
                    let Some(mut pipe) = stream else { continue };
                    let log = log.clone();
                    let echo = opts.foreground;
                    copiers.push(std::thread::spawn(move || {
                        let mut buffer = [0u8; 8192];
                        while let Ok(n) = pipe.read(&mut buffer) {
                            if n == 0 {
                                break;
                            }
                            if echo {
                                if to_stderr {
                                    let mut out = std::io::stderr().lock();
                                    let _ = out.write_all(&buffer[..n]).and_then(|()| out.flush());
                                } else {
                                    let mut out = std::io::stdout().lock();
                                    let _ = out.write_all(&buffer[..n]).and_then(|()| out.flush());
                                }
                            }
                            if let Ok(mut file) = log.lock() {
                                let _ = file.write_all(&buffer[..n]);
                            }
                        }
                    }));
                }
                let pid = Pid::from_raw(child.id() as i32);
                let mut cancel_sent = false;
                let mut round = 0u32;
                loop {
                    if child.try_wait()?.is_some() {
                        break;
                    }
                    let signal = caught.swap(0, Ordering::SeqCst);
                    if signal != 0 {
                        if let Ok(signal) = Signal::try_from(signal) {
                            let _ = kill(pid, signal);
                        }
                    }
                    if !cancel_sent
                        && round.is_multiple_of(5)
                        && state.journal.cancel_requested_ms(job.job_id)?.is_some()
                    {
                        let _ = kill(pid, Signal::SIGTERM);
                        cancel_sent = true;
                    }
                    round = round.wrapping_add(1);
                    std::thread::sleep(Duration::from_millis(20));
                }
                for copier in copiers {
                    let _ = copier.join();
                }
                let report: Option<Report> = std::fs::read_to_string(&report_path)
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok());
                let cancel_requested = state.journal.cancel_requested_ms(job.job_id)?.is_some();
                let log_bytes = std::fs::read(&log_path).unwrap_or_default();
                let (evidence, code) = evidence_of(
                    report.as_ref(),
                    cancel_requested,
                    &log_bytes,
                    started_ms,
                    now_ms(),
                );
                state.journal.close(attempt_id, now_ms(), &evidence)?;
                if let Some(r) = &report {
                    let never_ran =
                        matches!(r.ending, Ending::Refused { .. } | Ending::Failed { .. });
                    if never_ran && !r.released && r.leftover == 0 {
                        state.ledger.release(&admitted.reservation_id, tick())?;
                    }
                    match &r.ending {
                        Ending::Refused { reason } | Ending::Failed { reason } => say(opts, reason),
                        _ => {}
                    }
                } else {
                    say(
                        opts,
                        "the launcher left no report; the outcome is unknown and the job is held",
                    );
                }
                return Ok(code);
            }
            Status::Refused(list) => {
                settle_refused(state, job_id, &list)?;
                for line in &list {
                    say(opts, &format!("refused: {line}"));
                }
                return Ok(REFUSED as i32);
            }
            Status::Cancelled => return Ok(CANCELLED as i32),
            Status::Released => {
                return Err(Fail::new(
                    crate::exit::STATE,
                    "its reservation was released before it started",
                ))
            }
            waiting @ (Status::Queued(_) | Status::Ready) => {
                if let Some(limit) = job.limits.queue_timeout_seconds {
                    let waited = now_ms().saturating_sub(job.submitted_ms);
                    if waited >= limit.saturating_mul(1000) {
                        cancel(state, job_id)?;
                        say(
                            opts,
                            &format!(
                                "queue timeout of {limit} seconds reached, the job is cancelled"
                            ),
                        );
                        return Ok(QUEUE_EXPIRED as i32);
                    }
                }
                if let Status::Queued(reason) = &waiting {
                    let text = reason.to_string();
                    if text != told {
                        say(opts, &format!("waiting: {text}"));
                        told = text;
                    }
                }
            }
        }
        std::thread::sleep(poll);
    }
}
