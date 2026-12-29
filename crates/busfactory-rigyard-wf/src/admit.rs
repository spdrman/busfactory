use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use busfactory_rigyard_admission::model::{
    Admitted, Limits, Probe, ProbeResult, Request, Status, Submission, Who,
};
use busfactory_rigyard_admission::plan::reservation_id;
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_journal::schema::Priority;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use uuid::Uuid;

use crate::holders::{self, Holder};
use crate::machine::{self, Machine};
use crate::{paths, switch};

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

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn say(out: &mut impl Write, line: &str) -> std::io::Result<()> {
    writeln!(out, "{line}")?;
    out.flush()
}

pub fn run(setup: &Setup, input: impl Read + Send + 'static, out: &mut impl Write) -> i32 {
    const POLL: Duration = Duration::from_millis(100);
    const HOLD_POLL: Duration = Duration::from_millis(25);
    const REFRESH: Duration = Duration::from_secs(2);
    if !switch::is_on(&setup.state, &setup.project) {
        let _ = say(out, "granted");
        return 0;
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
    let held = (|| -> Result<(), String> {
        std::fs::create_dir_all(&setup.state)
            .map_err(|e| format!("cannot make {}: {e}", setup.state.display()))?;
        let file = ledger_file(&setup.state);
        let mut ledger = patiently(|| Ledger::open(&file))?;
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
        let queued = (|| -> Result<Option<Admitted>, String> {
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
            let (mut said, mut refreshed) = (false, Instant::now());
            loop {
                if gone.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                if refreshed.elapsed() >= REFRESH {
                    refresh(&mut ledger, setup)?;
                    refreshed = Instant::now();
                }
                for holder in holders::list(&setup.state) {
                    if holder.reservation == me.reservation || holder.is_alive() {
                        continue;
                    }
                    let tick = now();
                    match ledger.status(holder.job, holder.attempt, tick) {
                        Ok(Status::Queued(_) | Status::Ready) => {
                            let _ = ledger.cancel(holder.job, holder.attempt, tick);
                        }
                        Ok(Status::Admitted(admitted)) => {
                            let _ = ledger.release(&admitted.reservation_id, tick);
                        }
                        _ => {}
                    }
                    holders::remove(&setup.state, &holder.reservation);
                }
                let tick = now();
                patiently(|| ledger.admit(tick))?;
                match patiently(|| ledger.status(me.job, me.attempt, tick))? {
                    Status::Admitted(admitted) => return Ok(Some(admitted)),
                    Status::Queued(reason) if !said => {
                        said = true;
                        if say(out, &format!("note rigyard: {reason}")).is_err() {
                            return Ok(None);
                        }
                    }
                    Status::Refused(list) => {
                        let named: Vec<String> = list.iter().map(ToString::to_string).collect();
                        return Err(format!("the ledger refused it: {}", named.join("; ")));
                    }
                    Status::Released | Status::Cancelled => {
                        return Err("another process closed the ticket".into());
                    }
                    Status::Queued(_) | Status::Ready => {}
                }
                std::thread::sleep(POLL);
            }
        })();
        match queued {
            Ok(Some(admitted)) => {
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
                    eprintln!("rigyard: cannot release {}: {e}", admitted.reservation_id);
                }
                holders::remove(&setup.state, &me.reservation);
                Ok(())
            }
            Ok(None) => {
                if ledger.cancel(job, attempt, now()).is_err() {
                    let _ = ledger.release(&me.reservation, now());
                }
                holders::remove(&setup.state, &me.reservation);
                Ok(())
            }
            Err(why) => {
                let _ = ledger.cancel(job, attempt, now());
                let _ = ledger.release(&me.reservation, now());
                holders::remove(&setup.state, &me.reservation);
                Err(why)
            }
        }
    })();
    if let Err(why) = held {
        let note = format!(
            "note rigyard: the ledger cannot be used, so this runs on native admission: {why}"
        );
        let _ = say(out, &note);
        let _ = say(out, "granted");
    }
    0
}

fn patiently<T>(
    mut attempt: impl FnMut() -> busfactory_rigyard_admission::Result<T>,
) -> Result<T, String> {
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
            other => return other.map_err(|e| e.to_string()),
        }
    }
}

fn refresh(ledger: &mut Ledger, setup: &Setup) -> Result<(), String> {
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
