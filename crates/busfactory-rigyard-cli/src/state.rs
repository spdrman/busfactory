use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use busfactory_rigyard_admission::model::{Probe, ProbeResult, Tick};
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_journal::Journal;

use crate::exit::{Fail, Res, STATE};

pub const LOCAL: &str = "local";

pub struct State {
    pub dir: PathBuf,
    pub journal: Journal,
    pub ledger: Ledger,
}

pub fn home() -> PathBuf {
    if let Some(dir) = std::env::var_os("RIGYARD_HOME").filter(|v| !v.is_empty()) {
        return dir.into();
    }
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("rigyard");
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(".local/state/rigyard")
}

fn fixed_tick() -> Option<Tick> {
    std::env::var("RIGYARD_TICK").ok()?.parse().ok()
}

pub fn tick() -> Tick {
    fixed_tick().unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    })
}

pub fn now_ms() -> u64 {
    fixed_tick().map_or_else(
        || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        },
        |t| t * 1000,
    )
}

impl State {
    pub fn open() -> Res<Self> {
        let dir = home();
        for sub in ["logs", "runs"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        Ok(Self {
            journal: Journal::open(&dir.join("journal.sqlite"))?,
            ledger: Ledger::open(&dir.join("ledger.sqlite"))?,
            dir,
        })
    }

    pub fn probe_local(&mut self) -> Res<()> {
        let cpus: f64 = std::env::var("RIGYARD_CPUS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64)
            });
        let memory_bytes: u64 = std::env::var("RIGYARD_MEMORY_BYTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .or_else(|| {
                let text = std::fs::read_to_string("/proc/meminfo").ok()?;
                let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
                let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
                Some(kib * 1024)
            })
            .ok_or_else(|| {
                Fail::new(
                    STATE,
                    "cannot read the memory of this machine; set RIGYARD_MEMORY_BYTES",
                )
            })?;
        let machine_id = [
            "/etc/machine-id",
            "/var/lib/dbus/machine-id",
            "/proc/sys/kernel/hostname",
        ]
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim().to_owned())
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| LOCAL.to_owned());
        let tick = tick();
        self.ledger.record_probe(
            LOCAL,
            &ProbeResult::Reported(Probe {
                machine_id,
                taken: tick,
                nano_cpus: (cpus * 1_000_000_000.0) as u64,
                memory_bytes,
                gpus: 0,
                devices: Vec::new(),
                labels: Vec::new(),
            }),
            tick,
        )?;
        Ok(())
    }
}
