use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use busfactory_rigyard_admission::model::{
    Limits, Probe, ProbeResult, Refusal, Status, Submission,
};
use busfactory_rigyard_journal::schema::{Digest, OutcomeClass, RigTrust};
use busfactory_rigyard_offrig::dispatch::{Adapter, Error as Dispatch, Pin, RigEntry};
use busfactory_rigyard_offrig::lifecycle::State as Attempt;
use busfactory_rigyard_offrig::store::Store;
use busfactory_rigyard_trust::policy::Policy;
use busfactory_rigyard_trust::redact::Redactor;
use serde::Deserialize;
use serde_json::Value;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use uuid::Uuid;

use crate::exit::{
    Fail, Res, CANCELLED, LAUNCH_FAILED, OUTCOME_UNKNOWN, REFUSED, STATE, TIMED_OUT, USAGE,
};
use crate::jobs::{self, SubmitSpec};
use crate::state::{home, now_ms, tick, State};

#[derive(Deserialize)]
struct Rig {
    name: String,
    machine_id: String,
    cpus: f64,
    memory_bytes: u64,
    slots: Option<u32>,
}

#[derive(Deserialize)]
pub struct Config {
    offrig: PathBuf,
    version: String,
    sha256: String,
    wrapper: Option<PathBuf>,
    #[serde(default)]
    allow_paths: Vec<String>,
    rigs: Vec<Rig>,
}

pub fn load(host: Option<&str>) -> Res<Option<Config>> {
    let Some(host) = host else { return Ok(None) };
    let path = home().join("rigs.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Fail::new(
                STATE,
                format!("cannot read {}: {e}", path.display()),
            ))
        }
    };
    let config: Config = serde_json::from_str(&text).map_err(|e| {
        Fail::new(
            STATE,
            format!("{} is not a list of rigs: {e}", path.display()),
        )
    })?;
    Ok(config
        .rigs
        .iter()
        .any(|rig| rig.name == host)
        .then_some(config))
}

fn broken(e: impl std::fmt::Display) -> Fail {
    Fail::new(STATE, e.to_string())
}

fn refused(state: &mut State, job_id: Uuid, list: &[Refusal]) -> Res<i32> {
    jobs::settle_refused(state, job_id, list)?;
    for line in list {
        eprintln!("rigyard: refused: {line}");
    }
    Ok(i32::from(REFUSED))
}

fn relay(path: &Path, offset: &mut u64, carry: &mut Vec<u8>) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return;
    }
    let mut fresh = Vec::new();
    if file.read_to_end(&mut fresh).is_err() {
        return;
    }
    *offset += fresh.len() as u64;
    carry.extend_from_slice(&fresh);
    while let Some(end) = carry.iter().position(|byte| *byte == b'\n') {
        let line: Vec<u8> = carry.drain(..=end).collect();
        let Ok(event) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let data = event["data"].as_str().unwrap_or_default();
        match event["type"].as_str() {
            Some("stdout") => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(data.as_bytes()).and_then(|()| out.flush());
            }
            Some("stderr") => {
                let mut out = std::io::stderr().lock();
                let _ = out.write_all(data.as_bytes()).and_then(|()| out.flush());
            }
            _ => {}
        }
    }
}

pub fn run(state: &mut State, spec: &SubmitSpec, config: &Config) -> Res<i32> {
    let Some(rig) = config
        .rigs
        .iter()
        .find(|rig| Some(&rig.name) == spec.host.as_ref())
    else {
        return Err(Fail::new(USAGE, "that host is not in rigs.json"));
    };
    let mut job = jobs::job_of(spec);
    job.command.cwd = ".".into();
    job.trust.project_trust_digest =
        Some(Digest::of(format!("project:{}", spec.project).as_bytes()));
    job.trust.rig = Some(RigTrust {
        name: rig.name.clone(),
        trust_digest: Digest::of(format!("rig:{}", rig.name).as_bytes()),
    });
    let job_id = job.job_id;
    if !state.journal.submit(&job)?.created {
        return Err(Fail::new(USAGE, "that idempotency key is taken already"));
    }
    let known = state
        .ledger
        .hosts(tick())?
        .iter()
        .any(|host| host.aliases.contains(&rig.name));
    let declare = |state: &mut State| {
        let at = tick();
        state.ledger.record_probe(
            &rig.name,
            &ProbeResult::Reported(Probe {
                machine_id: rig.machine_id.clone(),
                taken: at,
                nano_cpus: (rig.cpus * 1_000_000_000.0) as u64,
                memory_bytes: rig.memory_bytes,
                gpus: 0,
                devices: Vec::new(),
                labels: Vec::new(),
            }),
            at,
        )
    };
    declare(state)?;
    if !known {
        state.ledger.set_limits(
            &rig.name,
            &Limits {
                slots: rig.slots.unwrap_or(1),
                headroom_nano_cpus: 0,
                headroom_memory_bytes: 0,
                max_probe_age: 3600,
            },
            tick(),
        )?;
    }
    if let Status::Refused(list) = state
        .ledger
        .submit(&Submission::from_job(&job, 1), tick())?
    {
        return refused(state, job_id, &list);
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
    let admitted = loop {
        let signal = caught.load(Ordering::SeqCst);
        if signal != 0 {
            jobs::cancel(state, job_id)?;
            return Ok(128 + signal);
        }
        if pass.is_multiple_of(20) {
            declare(state)?;
        }
        pass += 1;
        let now = tick();
        state.ledger.admit(now)?;
        match state.ledger.status(job_id, 1, now)? {
            Status::Admitted(admitted) => break admitted,
            Status::Refused(list) => return refused(state, job_id, &list),
            Status::Cancelled => return Ok(CANCELLED as i32),
            Status::Released => {
                return Err(Fail::new(
                    STATE,
                    "its reservation was released before it started",
                ))
            }
            Status::Queued(reason) => {
                let text = reason.to_string();
                if text != told {
                    eprintln!("rigyard: waiting: {text}");
                    told = text;
                }
            }
            Status::Ready => {}
        }
        std::thread::sleep(poll);
    };

    let root = PathBuf::from(&spec.cwd);
    let mut adapter = Adapter {
        store: Store::open(&state.dir).map_err(broken)?,
        store_dir: state.dir.clone(),
        wrapper: match &config.wrapper {
            Some(wrapper) => wrapper.clone(),
            None => std::env::current_exe()?.with_file_name("rigyard-wrap"),
        },
        offrig: config.offrig.clone(),
        pin: Pin {
            version: config.version.clone(),
            sha256: config.sha256.clone(),
        },
        rigs: config
            .rigs
            .iter()
            .map(|rig| RigEntry {
                name: rig.name.clone(),
                enabled: true,
                hosted: false,
            })
            .collect(),
        work: state.dir.join("offrig"),
        policy: Policy {
            allow_paths: config.allow_paths.clone(),
            ..Policy::default()
        },
        verify_outputs: true,
    };
    let redactor = Redactor::default();
    let attempt_id = Uuid::now_v7();
    let dispatched = match adapter.dispatch(&state.ledger, &redactor, &admitted, attempt_id, &root)
    {
        Ok(dispatched) => dispatched,
        Err(Dispatch::Unsupported(reason)) => {
            eprintln!("rigyard: refused: {}: {}", reason.name(), reason.reason());
            adapter
                .release_when_clear(&mut state.ledger, attempt_id, tick())
                .map_err(broken)?;
            return Ok(REFUSED as i32);
        }
        Err(other) => return Err(broken(other)),
    };
    let mut child = dispatched
        .child
        .ok_or_else(|| Fail::new(STATE, "the dispatch started no wrapper"))?;
    let events = adapter
        .work
        .join(attempt_id.to_string())
        .join("events.ndjson");
    let (mut offset, mut carry) = (0u64, Vec::new());
    let mut stopped = false;
    while child.try_wait()?.is_none() {
        relay(&events, &mut offset, &mut carry);
        if caught.load(Ordering::SeqCst) != 0 && !stopped {
            adapter.store.kill(attempt_id, now_ms()).map_err(broken)?;
            stopped = true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    relay(&events, &mut offset, &mut carry);

    let settled = adapter.store.status(attempt_id).map_err(broken)?;
    let receipt = adapter.store.journal.receipts(attempt_id)?.pop();
    let mut code = match receipt.as_ref().map(|receipt| &receipt.outcome) {
        None => i32::from(OUTCOME_UNKNOWN),
        Some(outcome) => match outcome.class {
            OutcomeClass::Succeeded => 0,
            OutcomeClass::CommandFailed => outcome
                .command_exit_code
                .or_else(|| outcome.signal.map(|signal| 128 + signal))
                .unwrap_or(1),
            OutcomeClass::Cancelled => i32::from(CANCELLED),
            OutcomeClass::TimedOut => i32::from(TIMED_OUT),
            OutcomeClass::Rejected | OutcomeClass::InfrastructureFailed => {
                let reason = outcome
                    .error_code
                    .as_deref()
                    .or(outcome.message.as_deref())
                    .unwrap_or("no reason given");
                if outcome.class == OutcomeClass::Rejected {
                    eprintln!("rigyard: the run never started on the rig, nothing ran: {reason}");
                } else {
                    eprintln!("rigyard: the rig failed the run: {reason}");
                }
                i32::from(LAUNCH_FAILED)
            }
            OutcomeClass::Unknown => i32::from(OUTCOME_UNKNOWN),
        },
    };
    if settled.state == Attempt::Finished
        && receipt
            .as_ref()
            .is_some_and(|receipt| receipt.outcome.class != OutcomeClass::Rejected)
    {
        match adapter.write_back(&redactor, attempt_id, &root) {
            Ok(applied) => eprintln!(
                "rigyard: wrote back {} files, removed {}, linked {}, left {} alone",
                applied.written.len(),
                applied.deleted.len(),
                applied.linked.len(),
                applied.skipped.len()
            ),
            Err(failed) => {
                eprintln!(
                    "rigyard: the job is held, nothing was written back ({failed}); the command itself ended with {code}"
                );
                code = i32::from(OUTCOME_UNKNOWN);
                state.ledger.release(&admitted.reservation_id, tick())?;
            }
        }
    }
    adapter
        .release_when_clear(&mut state.ledger, attempt_id, tick())
        .map_err(broken)?;
    Ok(code)
}
