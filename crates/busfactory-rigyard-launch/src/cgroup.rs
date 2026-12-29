use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use busfactory_rigyard_journal::schema::AppliedLimits;
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;

use crate::spec::{LaunchSpec, Level};

const NEEDED: [&str; 3] = ["cpu", "memory", "pids"];
const EBUSY: i32 = 16;

#[derive(Clone, Debug)]
pub struct Host {
    pub cgroup_mount: PathBuf,
    pub proc_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Events {
    pub oom: u64,
    pub oom_kill: u64,
    pub oom_group_kill: u64,
}

#[derive(Debug)]
pub struct Cgroup {
    pub path: PathBuf,
}

pub struct Detection {
    pub level: Level,
    pub reasons: Vec<String>,
    pub cgroup: Option<Cgroup>,
}

pub fn detect(host: &Host, spec: &LaunchSpec) -> Detection {
    if fs::metadata(host.proc_dir.join("self/stat")).is_err() {
        return Detection {
            level: Level::None,
            reasons: vec![format!(
                "no process table at {}, so nothing can be accounted or stopped",
                host.proc_dir.display()
            )],
            cgroup: None,
        };
    }
    match Cgroup::create(host, spec) {
        Ok(group) => Detection {
            level: Level::Hard,
            reasons: Vec::new(),
            cgroup: Some(group),
        },
        Err(reason) => Detection {
            level: Level::Reduced,
            reasons: vec![reason],
            cgroup: None,
        },
    }
}

fn words(path: &Path) -> io::Result<Vec<String>> {
    Ok(fs::read_to_string(path)?
        .split_whitespace()
        .map(str::to_owned)
        .collect())
}

fn number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn put(dir: &Path, name: &str, value: &str, required: bool) -> Result<(), String> {
    match fs::write(dir.join(name), value) {
        Ok(()) => Ok(()),
        Err(e) if !required && e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot write {name} in {}: {e}", dir.display())),
    }
}

impl Cgroup {
    pub fn create(host: &Host, spec: &LaunchSpec) -> Result<Cgroup, String> {
        const PERIOD_US: u64 = 100_000;
        const MIN_QUOTA_US: u64 = 1_000;
        const MEMORY_SLACK: u64 = 65_536;
        let mount = &host.cgroup_mount;
        if !mount.join("cgroup.controllers").is_file() {
            return Err(format!("cgroup v2 is not mounted at {}", mount.display()));
        }
        let own = fs::read_to_string(host.proc_dir.join("self/cgroup"))
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.strip_prefix("0::").map(str::to_owned))
            })
            .unwrap_or_else(|| "/".to_owned());
        let base = mount.join(own.trim_start_matches('/'));
        let listing = base.join("cgroup.controllers");
        let available =
            words(&listing).map_err(|e| format!("cannot read {}: {e}", listing.display()))?;
        let missing: Vec<&str> = NEEDED
            .iter()
            .copied()
            .filter(|c| !available.iter().any(|a| a == c))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "the controllers {} are not available in {} (it lists: {})",
                missing.join(", "),
                listing.display(),
                available.join(" ")
            ));
        }
        let leaf = base.join(spec.name());
        fs::create_dir(&leaf).map_err(|e| format!("cannot create {}: {e}", leaf.display()))?;
        let group = Cgroup { path: leaf };
        let configure = || -> Result<(), String> {
            let control = base.join("cgroup.subtree_control");
            let enabled =
                words(&control).map_err(|e| format!("cannot read {}: {e}", control.display()))?;
            let wanted: Vec<String> = NEEDED
                .iter()
                .filter(|c| !enabled.iter().any(|e| e == *c))
                .map(|c| format!("+{c}"))
                .collect();
            if !wanted.is_empty() {
                let line = wanted.join(" ");
                let mut written = fs::write(&control, &line);
                if matches!(&written, Err(e) if e.raw_os_error() == Some(EBUSY)) {
                    let holder = base.join("rigyard-supervisor");
                    let _ = fs::create_dir(&holder);
                    let _ = fs::write(holder.join("cgroup.procs"), std::process::id().to_string());
                    written = fs::write(&control, &line);
                }
                written.map_err(|e| {
                    format!(
                        "cannot enable {line} in {}: {e} (other processes may live in that cgroup)",
                        control.display()
                    )
                })?;
            }
            let quota = (spec.nano_cpus / 10_000).max(MIN_QUOTA_US);
            put(
                &group.path,
                "memory.max",
                &spec.memory_bytes.to_string(),
                true,
            )?;
            put(&group.path, "memory.swap.max", "0", false)?;
            put(&group.path, "memory.oom.group", "1", false)?;
            put(
                &group.path,
                "cpu.max",
                &format!("{quota} {PERIOD_US}"),
                true,
            )?;
            put(
                &group.path,
                "pids.max",
                &spec.pids_limit().to_string(),
                true,
            )?;
            let applied = group.applied();
            match applied.memory_max_bytes {
                Some(got) if got.abs_diff(spec.memory_bytes) < MEMORY_SLACK => Ok(()),
                got => Err(format!(
                    "memory.max reads back {got:?} in {} after writing {}",
                    group.path.display(),
                    spec.memory_bytes
                )),
            }
        };
        match configure() {
            Ok(()) => Ok(group),
            Err(reason) => {
                let _ = fs::remove_dir(&group.path);
                Err(reason)
            }
        }
    }

    pub fn applied(&self) -> AppliedLimits {
        let cpu = fs::read_to_string(self.path.join("cpu.max")).unwrap_or_default();
        let mut parts = cpu.split_whitespace();
        let quota = parts.next().and_then(|q| q.parse().ok());
        let period = parts.next().and_then(|p| p.parse().ok());
        AppliedLimits {
            memory_max_bytes: number(&self.path.join("memory.max")),
            memory_swap_max_bytes: number(&self.path.join("memory.swap.max")),
            cpu_quota_us: quota,
            cpu_period_us: period,
            pids_max: number(&self.path.join("pids.max")),
        }
    }

    pub fn events(&self) -> Events {
        let text = fs::read_to_string(self.path.join("memory.events")).unwrap_or_default();
        let mut events = Events::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once(' ') else {
                continue;
            };
            let value = value.trim().parse().unwrap_or(0);
            match key {
                "oom" => events.oom = value,
                "oom_kill" => events.oom_kill = value,
                "oom_group_kill" => events.oom_group_kill = value,
                _ => {}
            }
        }
        events
    }

    pub fn pids(&self) -> Vec<i32> {
        fs::read_to_string(self.procs_path())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }

    pub fn procs_path(&self) -> PathBuf {
        self.path.join("cgroup.procs")
    }

    pub fn kill(&self) -> io::Result<()> {
        let switch = self.path.join("cgroup.kill");
        if switch.exists() {
            return fs::write(switch, "1");
        }
        for _ in 0..100 {
            let pids = self.pids();
            if pids.is_empty() {
                break;
            }
            for pid in pids {
                let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    pub fn remove(&self) -> io::Result<()> {
        let mut last = Ok(());
        for _ in 0..100 {
            last = fs::remove_dir(&self.path);
            match &last {
                Err(e) if e.raw_os_error() == Some(EBUSY) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => break,
            }
        }
        last
    }
}
