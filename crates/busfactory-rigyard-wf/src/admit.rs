use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use busfactory_rigyard_admission::model::{
    Admitted, Limits, Probe, ProbeResult, Request, Status, Submission, Who,
};
use busfactory_rigyard_admission::plan::reservation_id;
use busfactory_rigyard_admission::{Error, Ledger};
use busfactory_rigyard_journal::schema::Priority;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use uuid::Uuid;

use crate::cutover::{self, Gate, Run};
use crate::holders::{self, Holder};
use crate::machine::{self, Machine};
use crate::{owner, paths, switch};

pub struct Setup {
    pub state: PathBuf,
    pub machine_toml: PathBuf,
    pub project: String,
    pub principal: String,
    pub agent: String,
    pub what: String,
    pub kind: String,
    pub devices: Vec<String>,
}

impl Setup {
    pub fn from_env() -> Setup {
        let get = |name: &str| std::env::var(name).unwrap_or_default();
        let project = match get("WAVE_FACTORY_PROJECT") {
            project if project.is_empty() => std::env::current_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default(),
            project => project,
        };
        let principal = match get("USER") {
            user if user.is_empty() => "unknown".to_string(),
            user => user,
        };
        Setup {
            state: paths::state_dir(),
            machine_toml: paths::machine_toml(),
            project,
            principal,
            agent: get("WAVE_FACTORY_AGENT"),
            what: get("WAVE_FACTORY_ADMIT_WHAT"),
            kind: get("WAVE_FACTORY_ADMIT_KIND"),
            devices: get("WAVE_FACTORY_ADMIT_DEVICES")
                .split(',')
                .map(str::trim)
                .filter(|device| !device.is_empty())
                .map(String::from)
                .collect(),
        }
    }
}

pub fn ledger_file(state: &Path) -> PathBuf {
    state.join("ledger.sqlite")
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn say(out: &mut impl Write, line: &str) -> std::io::Result<()> {
    writeln!(out, "{line}")?;
    out.flush()
}

pub(crate) enum Stop {
    Fenced(String),
    Broken(String),
}

impl From<String> for Stop {
    fn from(text: String) -> Stop {
        Stop::Broken(text)
    }
}

impl From<Error> for Stop {
    fn from(error: Error) -> Stop {
        match error {
            Error::Fenced { .. } => Stop::Fenced(error.to_string()),
            other => Stop::Broken(other.to_string()),
        }
    }
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Stop::Fenced(text) | Stop::Broken(text)) = self;
        f.write_str(text)
    }
}

enum Held {
    Done,
    Again,
    TimedOut(String),
}

enum Queued {
    Granted(Admitted),
    Gone,
    Again,
    TimedOut(String),
}

const REFUSED: i32 = 75;

pub fn run(setup: &Setup, input: impl Read + Send + 'static, out: &mut impl Write) -> i32 {
    const POLL: Duration = Duration::from_millis(100);
    let refuse = |out: &mut dyn Write, why: &str| {
        let _ = writeln!(out, "note rigyard: {why}");
        let _ = out.flush();
        REFUSED
    };
    if !switch::is_on(&setup.state, &setup.project) {
        let _ = say(out, "granted");
        return 0;
    }
    let limit = Duration::from_secs(
        std::env::var("RIGYARD_WF_WAIT_SECS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(900),
    );
    let lost = limit.min(Duration::from_secs(30));
    if let Ok(claimed) = std::env::var("WAVE_FACTORY_ADMIT_GENERATION")
        .unwrap_or_default()
        .parse::<u64>()
    {
        if let Ok(Some(custody)) = owner::read(&setup.state) {
            if custody.generation != claimed {
                return refuse(
                    out,
                    &format!(
                        "refused: this was asked under generation {claimed}, admission on this computer is at generation {}; nothing was started",
                        custody.generation
                    ),
                );
            }
        }
    }
    let gone = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGINT, SIGHUP] {
        let _ = signal_hook::flag::register(signal, gone.clone());
    }
    let watcher = gone.clone();
    std::thread::spawn(move || {
        let mut input = input;
        let mut buffer = [0u8; 256];
        while matches!(input.read(&mut buffer), Ok(n) if n > 0) {}
        watcher.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let (mut told, mut lost_since) = (String::new(), None::<Instant>);
    loop {
        if gone.load(Ordering::SeqCst) {
            return 0;
        }
        let waiting = match cutover::gate(&setup.state) {
            Gate::Native => {
                let _ = say(out, "granted");
                return 0;
            }
            admitted @ (Gate::Legacy | Gate::Rigyard(_)) => {
                let expect = match admitted {
                    Gate::Rigyard(generation) => Some(generation),
                    _ => None,
                };
                let held = (|| -> Result<Held, Stop> {
                    const HOLD_POLL: Duration = Duration::from_millis(25);
                    const REFRESH: Duration = Duration::from_secs(2);
                    std::fs::create_dir_all(&setup.state)
                        .map_err(|e| format!("cannot make {}: {e}", setup.state.display()))?;
                    let file = ledger_file(&setup.state);
                    let mut ledger = patiently(|| Ledger::open(&file))?;
                    if let Some(generation) =
                        expect.filter(|generation| *generation != ledger.generation())
                    {
                        return Err(Stop::Broken(format!(
                            "the ledger is at generation {} but the owner file says {generation}",
                            ledger.generation()
                        )));
                    }
                    let (job, attempt) = (Uuid::now_v7(), 1);
                    let pid = std::process::id();
                    let me = Holder {
                        pid,
                        start: holders::start_time(pid).unwrap_or(0),
                        job,
                        attempt,
                        reservation: reservation_id(job, attempt),
                        what: setup.what.clone(),
                        kind: setup.kind.clone(),
                        project: setup.project.clone(),
                        agent: setup.agent.clone(),
                        since: now(),
                        granted: false,
                    };
                    holders::write(&setup.state, &me)?;
                    let queued = (|| -> Result<Queued, Stop> {
                        refresh(&mut ledger, setup)?;
                        let submission = Submission {
                            job_id: me.job,
                            attempt: me.attempt,
                            who: Who {
                                project: me.project.clone(),
                                principal: setup.principal.clone(),
                                agent: me.agent.clone(),
                            },
                            priority: Priority::Normal,
                            request: Request {
                                nano_cpus: 0,
                                memory_bytes: 0,
                                slots: 1,
                                gpus: 0,
                                devices: setup
                                    .devices
                                    .iter()
                                    .map(|device| format!("{}#{device}", setup.project))
                                    .collect(),
                                requires: Vec::new(),
                                host: None,
                            },
                        };
                        patiently(|| ledger.submit(&submission, now()))?;
                        let (mut said, mut refreshed, mut told) =
                            (false, Instant::now(), String::new());
                        let mut reason = String::new();
                        loop {
                            if gone.load(Ordering::SeqCst) {
                                return Ok(Queued::Gone);
                            }
                            if started.elapsed() >= limit {
                                return Ok(Queued::TimedOut(format!(
                    "waited {} s for a slot and none became free, which is the limit: nothing was started ({reason})",
                    limit.as_secs()
                )));
                            }
                            match cutover::gate(&setup.state) {
                                Gate::Wait(why) => {
                                    if told != why
                                        && say(out, &format!("note rigyard: {why}")).is_err()
                                    {
                                        return Ok(Queued::Gone);
                                    }
                                    told = why;
                                }
                                Gate::Rigyard(generation) if expect == Some(generation) => {}
                                Gate::Legacy if expect.is_none() => {}
                                _ => return Ok(Queued::Again),
                            }
                            if refreshed.elapsed() >= REFRESH {
                                refresh(&mut ledger, setup)?;
                                refreshed = Instant::now();
                            }
                            holders::sweep(&setup.state, &mut ledger, &me.reservation);
                            let tick = now();
                            patiently(|| ledger.admit(tick))?;
                            match patiently(|| ledger.status(me.job, me.attempt, tick))? {
                                Status::Admitted(admitted) => return Ok(Queued::Granted(admitted)),
                                Status::Queued(why) => {
                                    reason = why.to_string();
                                    if !said {
                                        said = true;
                                        if say(out, &format!("note rigyard: {why}")).is_err() {
                                            return Ok(Queued::Gone);
                                        }
                                    }
                                }
                                Status::Refused(list) => {
                                    let named: Vec<String> =
                                        list.iter().map(ToString::to_string).collect();
                                    return Err(Stop::Broken(format!(
                                        "the ledger refused it: {}",
                                        named.join("; ")
                                    )));
                                }
                                Status::Cancelled => return Ok(Queued::Again),
                                Status::Released => {
                                    return Err(Stop::Broken(
                                        "another process closed the ticket".into(),
                                    ));
                                }
                                Status::Ready => {}
                            }
                            std::thread::sleep(POLL);
                        }
                    })();
                    let settle = |ledger: &mut Ledger| {
                        let _ = ledger.cancel(job, attempt, now());
                        let _ = ledger.release(&me.reservation, now());
                    };
                    let settle_fresh = || {
                        if let Ok(mut fresh) = Ledger::open(&file) {
                            settle(&mut fresh);
                        }
                    };
                    let result = match queued {
                        Ok(Queued::Granted(admitted)) => {
                            let _ = holders::write(
                                &setup.state,
                                &Holder {
                                    granted: true,
                                    ..me.clone()
                                },
                            );
                            let told = say(out, "granted");
                            while told.is_ok() && !gone.load(Ordering::SeqCst) {
                                std::thread::sleep(HOLD_POLL);
                            }
                            if let Err(e) = ledger.release(&admitted.reservation_id, now()) {
                                eprintln!(
                                    "rigyard: cannot release {}: {e}",
                                    admitted.reservation_id
                                );
                            }
                            Ok(Held::Done)
                        }
                        Ok(Queued::Gone) => {
                            settle(&mut ledger);
                            Ok(Held::Done)
                        }
                        Ok(Queued::Again) | Err(Stop::Fenced(_)) => {
                            settle_fresh();
                            Ok(Held::Again)
                        }
                        Ok(Queued::TimedOut(why)) => {
                            settle_fresh();
                            Ok(Held::TimedOut(why))
                        }
                        Err(other) => {
                            settle(&mut ledger);
                            Err(other)
                        }
                    };
                    holders::remove(&setup.state, &me.reservation);
                    result
                })();
                match held {
                    Ok(Held::Done) => return 0,
                    Ok(Held::TimedOut(why)) => return refuse(out, &why),
                    Ok(Held::Again) | Err(Stop::Fenced(_)) => None,
                    Err(Stop::Broken(why)) if expect.is_none() => {
                        let note = format!(
                            "note rigyard: the ledger cannot be used, so this runs on native admission: {why}"
                        );
                        let _ = say(out, &note);
                        let _ = say(out, "granted");
                        return 0;
                    }
                    Err(Stop::Broken(why)) => Some((
                        true,
                        format!(
                            "rigyard owns admission here but its ledger cannot be used ({why}); nothing was started"
                        ),
                    )),
                }
            }
            Gate::Wait(why) => Some((false, why)),
            Gate::Heal => {
                let mut run = Run::new(&setup.state, &setup.machine_toml, Duration::ZERO, None);
                match cutover::recover(&mut run) {
                    Ok(_) => None,
                    Err(why) => Some((false, why)),
                }
            }
            Gate::Lost(why) => Some((
                true,
                format!("who owns admission here cannot be told: {why}; nothing was started"),
            )),
        };
        match waiting {
            Some((is_lost, why)) => {
                if told != why {
                    let _ = say(out, &format!("note rigyard: {why}"));
                    told = why.clone();
                }
                if is_lost {
                    let since = *lost_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= lost {
                        return REFUSED;
                    }
                } else {
                    lost_since = None;
                }
            }
            None => lost_since = None,
        }
        if started.elapsed() >= limit {
            return refuse(
                out,
                &format!(
                    "waited {} s for admission to settle, which is the limit: nothing was started",
                    limit.as_secs()
                ),
            );
        }
        std::thread::sleep(POLL);
    }
}

pub(crate) fn patiently<T>(
    mut attempt: impl FnMut() -> busfactory_rigyard_admission::Result<T>,
) -> Result<T, Stop> {
    const BUSY_TRIES: u32 = 200;
    const BUSY_PAUSE: Duration = Duration::from_millis(50);
    let mut tries = 0;
    loop {
        match attempt() {
            Err(e)
                if tries < BUSY_TRIES && {
                    let text = e.to_string().to_lowercase();
                    text.contains("locked") || text.contains("busy")
                } =>
            {
                tries += 1;
                std::thread::sleep(BUSY_PAUSE);
            }
            other => return other.map_err(Stop::from),
        }
    }
}

fn refresh(ledger: &mut Ledger, setup: &Setup) -> Result<(), Stop> {
    const PROBE_AGE: u64 = 10;
    const HOST: &str = "local";
    let total = machine::total_memory();
    let (machine, _) = Machine::in_force(&setup.machine_toml, total);
    let cores = machine::cores();
    let effective = machine.effective(cores, total);
    let tick = now();
    let id = [
        "/etc/machine-id",
        "/var/lib/dbus/machine-id",
        "/proc/sys/kernel/hostname",
    ]
    .iter()
    .filter_map(|file| std::fs::read_to_string(file).ok())
    .map(|text| text.trim().to_string())
    .find(|text| !text.is_empty())
    .unwrap_or_else(|| HOST.to_string());
    let hosts = patiently(|| ledger.hosts(tick))?;
    let known = hosts.iter().find(|host| host.host_id == id);
    let mut devices: Vec<String> = machine
        .projects
        .iter()
        .flat_map(|project| {
            let listed = std::fs::read_to_string(project.path.join("wave-factory.toml"))
                .ok()
                .and_then(|text| text.parse::<toml::Table>().ok())
                .and_then(|table| table.get("device").and_then(|d| d.as_array().cloned()))
                .unwrap_or_default();
            listed
                .into_iter()
                .filter_map(|device| {
                    let name = device.get("name")?.as_str()?;
                    Some(format!("{}#{name}", project.path.display()))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    devices.sort();
    devices.dedup();
    let device_file = setup.state.join("devices.json");
    let device_text = serde_json::to_string(&devices).map_err(|e| e.to_string())?;
    let devices_moved =
        std::fs::read_to_string(&device_file).unwrap_or_else(|_| "[]".to_string()) != device_text;
    let stale =
        devices_moved || known.is_none_or(|host| host.probe_age.is_none_or(|age| age >= PROBE_AGE));
    if stale {
        let probe = Probe {
            machine_id: id.clone(),
            taken: tick,
            nano_cpus: cores as u64 * 1_000_000_000,
            memory_bytes: total.unwrap_or(0),
            gpus: 0,
            devices,
            labels: Vec::new(),
        };
        patiently(|| ledger.record_probe(HOST, &ProbeResult::Reported(probe.clone()), tick))?;
        if devices_moved {
            crate::paths::write_atomic(&device_file, device_text.as_bytes())?;
        }
    }
    let all = total.unwrap_or(0);
    let held_back = all.saturating_sub(effective.limit.unwrap_or(all));
    let limits = Limits {
        slots: effective.slots,
        headroom_nano_cpus: 0,
        headroom_memory_bytes: held_back.saturating_add(effective.reserve),
        max_probe_age: 60,
    };
    let in_force = patiently(|| ledger.hosts(tick))?
        .into_iter()
        .find(|host| host.host_id == id)
        .map(|host| host.limits);
    if in_force.as_ref() != Some(&limits) {
        patiently(|| ledger.set_limits(HOST, &limits, tick))?;
    }
    Ok(())
}
