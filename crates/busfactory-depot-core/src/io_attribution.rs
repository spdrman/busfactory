use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const SECTOR_BYTES: u64 = 512;
const TOP_USERS: usize = 3;
const MAX_CGROUPS: usize = 50_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IoUser {
    pub name: String,
    pub read_bytes_per_s: u64,
    pub write_bytes_per_s: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiskRate {
    pub device: String,
    pub read_bytes_per_s: u64,
    pub write_bytes_per_s: u64,
    pub read_ops_per_s: u64,
    pub write_ops_per_s: u64,
}

pub fn disk_rates(
    before: &str,
    after: &str,
    elapsed_ms: u64,
    counted: impl Fn(&str) -> bool,
) -> Vec<DiskRate> {
    let counters = |text: &str| -> BTreeMap<String, [u64; 4]> {
        text.lines()
            .filter_map(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                let name = *fields.get(2)?;
                let at = |i: usize| fields.get(i)?.parse::<u64>().ok();
                counted(name).then_some(())?;
                Some((
                    name.to_owned(),
                    [
                        at(3)?,
                        at(5)?.saturating_mul(SECTOR_BYTES),
                        at(7)?,
                        at(9)?.saturating_mul(SECTOR_BYTES),
                    ],
                ))
            })
            .collect()
    };
    let then = counters(before);
    let elapsed = u128::from(elapsed_ms);
    if elapsed == 0 {
        return Vec::new();
    }
    let rate = |now: u64, was: u64| (u128::from(now.saturating_sub(was)) * 1000 / elapsed) as u64;
    counters(after)
        .into_iter()
        .filter_map(|(device, now)| {
            let was = then.get(&device)?;
            Some(DiskRate {
                device,
                read_ops_per_s: rate(now[0], was[0]),
                read_bytes_per_s: rate(now[1], was[1]),
                write_ops_per_s: rate(now[2], was[2]),
                write_bytes_per_s: rate(now[3], was[3]),
            })
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IoTop {
    pub read_bytes_per_s: u64,
    pub write_bytes_per_s: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub users: Option<Vec<IoUser>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IoSnapshot {
    pub at_ms: u64,
    pub disk_read_bytes: u64,
    pub disk_write_bytes: u64,
    pub groups: Option<BTreeMap<String, (u64, u64)>>,
}

pub fn disk_totals(diskstats: &str, counted: impl Fn(&str) -> bool) -> (u64, u64) {
    diskstats
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let name = fields.get(2)?;
            let read: u64 = fields.get(5)?.parse().ok()?;
            let written: u64 = fields.get(9)?.parse().ok()?;
            counted(name).then_some((
                read.saturating_mul(SECTOR_BYTES),
                written.saturating_mul(SECTOR_BYTES),
            ))
        })
        .fold((0, 0), |(r, w), (read, written)| {
            (r.saturating_add(read), w.saturating_add(written))
        })
}

pub fn group_totals(io_stat: &str) -> (u64, u64) {
    let field = |line: &str, key: &str| -> u64 {
        line.split_whitespace()
            .find_map(|part| part.strip_prefix(key))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    };
    io_stat.lines().fold((0, 0), |(r, w), line| {
        (
            r.saturating_add(field(line, "rbytes=")),
            w.saturating_add(field(line, "wbytes=")),
        )
    })
}

fn whole_device(sys_root: &Path, name: &str) -> bool {
    if ["loop", "ram", "zram"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return false;
    }
    let block = sys_root.join("block");
    if !block.is_dir() {
        return true;
    }
    let device = block.join(name);
    let stacked_on = |dir: &Path| {
        std::fs::read_dir(dir.join("holders")).is_ok_and(|mut holders| holders.next().is_some())
    };
    device.is_dir()
        && !stacked_on(&device)
        && !std::fs::read_dir(&device)
            .is_ok_and(|inside| inside.flatten().any(|entry| stacked_on(&entry.path())))
}

fn cgroup_totals(root: &Path) -> Option<BTreeMap<String, (u64, u64)>> {
    root.join("cgroup.controllers").is_file().then_some(())?;
    let mut found = BTreeMap::new();
    let mut pending: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    let mut visited = 0;
    while let Some((dir, name)) = pending.pop() {
        visited += 1;
        if visited > MAX_CGROUPS {
            break;
        }
        if !name.is_empty() {
            if let Ok(text) = std::fs::read_to_string(dir.join("io.stat")) {
                found.insert(name.clone(), group_totals(&text));
            }
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let child = entry.file_name().to_string_lossy().into_owned();
                let path = if name.is_empty() {
                    child
                } else {
                    format!("{name}/{child}")
                };
                pending.push((entry.path(), path));
            }
        }
    }
    Some(found)
}

pub fn read_snapshot(
    at_ms: u64,
    proc_root: &Path,
    sys_root: &Path,
    cgroup_root: &Path,
) -> Option<IoSnapshot> {
    let diskstats = std::fs::read_to_string(proc_root.join("diskstats")).ok()?;
    let (disk_read_bytes, disk_write_bytes) =
        disk_totals(&diskstats, |name| whole_device(sys_root, name));
    Some(IoSnapshot {
        at_ms,
        disk_read_bytes,
        disk_write_bytes,
        groups: cgroup_totals(cgroup_root),
    })
}

fn shorten(path: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        out.push_str(if run.len() == 64 { &run[..12] } else { run });
        run.clear();
    };
    for c in path.chars() {
        if c.is_ascii_hexdigit() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

impl IoTop {
    pub fn between(before: &IoSnapshot, after: &IoSnapshot) -> Option<IoTop> {
        let elapsed = u128::from(after.at_ms.checked_sub(before.at_ms).filter(|ms| *ms > 0)?);
        let rate =
            |now: u64, then: u64| (u128::from(now.saturating_sub(then)) * 1000 / elapsed) as u64;
        let users = after
            .groups
            .as_ref()
            .zip(before.groups.as_ref())
            .map(|(now, then)| {
                let moved: Vec<(&String, u64, u64)> = now
                    .iter()
                    .map(|(name, (read, written))| {
                        let (before_read, before_written) =
                            then.get(name).copied().unwrap_or((0, 0));
                        (
                            name,
                            rate(*read, before_read),
                            rate(*written, before_written),
                        )
                    })
                    .filter(|(_, read, written)| read + written > 0)
                    .collect();
                let busy: BTreeSet<&str> = moved.iter().map(|(name, _, _)| name.as_str()).collect();
                let mut leaves: Vec<IoUser> = moved
                    .iter()
                    .filter(|(name, _, _)| {
                        let inside = format!("{name}/");
                        !busy
                            .range::<str, _>((Bound::Included(inside.as_str()), Bound::Unbounded))
                            .next()
                            .is_some_and(|other| other.starts_with(&inside))
                    })
                    .map(|(name, read, written)| IoUser {
                        name: shorten(name),
                        read_bytes_per_s: *read,
                        write_bytes_per_s: *written,
                    })
                    .collect();
                leaves.sort_by(|a, b| {
                    (b.read_bytes_per_s + b.write_bytes_per_s)
                        .cmp(&(a.read_bytes_per_s + a.write_bytes_per_s))
                        .then_with(|| a.name.cmp(&b.name))
                });
                leaves.truncate(TOP_USERS);
                leaves
            });
        Some(IoTop {
            read_bytes_per_s: rate(after.disk_read_bytes, before.disk_read_bytes),
            write_bytes_per_s: rate(after.disk_write_bytes, before.disk_write_bytes),
            users,
        })
    }

    pub fn describe(&self) -> String {
        let mb = |bytes: u64| bytes as f64 / 1_000_000.0;
        let total = mb(self.read_bytes_per_s + self.write_bytes_per_s);
        match &self.users {
            None => format!("io {total:.1} MB/s, attribution needs the guard's cgroup mount"),
            Some(users) if users.is_empty() => format!("io {total:.1} MB/s, no cgroup moved any"),
            Some(users) => format!(
                "io {total:.1} MB/s, top: {}",
                users
                    .iter()
                    .map(|u| format!(
                        "{} read {:.1} write {:.1} MB/s",
                        u.name,
                        mb(u.read_bytes_per_s),
                        mb(u.write_bytes_per_s)
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plateau {
    above_since: Option<u64>,
    below_since: Option<u64>,
    active_since: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlateauChange {
    Started { above_since_ms: u64 },
    Ended { started_ms: u64, ended_ms: u64 },
}

impl Plateau {
    pub fn active(&self) -> bool {
        self.active_since.is_some()
    }

    pub fn end(&mut self) -> Option<u64> {
        self.above_since = None;
        self.below_since = None;
        self.active_since.take()
    }

    pub fn observe(
        &mut self,
        now_ms: u64,
        io_pct: u32,
        percent: u32,
        minutes: u64,
    ) -> Option<PlateauChange> {
        let hold_ms = minutes.saturating_mul(60_000);
        if io_pct > percent {
            self.below_since = None;
            let since = *self.above_since.get_or_insert(now_ms);
            if self.active_since.is_none() && now_ms.saturating_sub(since) >= hold_ms {
                self.active_since = Some(now_ms);
                return Some(PlateauChange::Started {
                    above_since_ms: since,
                });
            }
            return None;
        }
        self.above_since = None;
        let started_ms = self.active_since?;
        let below = *self.below_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(below) < hold_ms {
            return None;
        }
        self.active_since = None;
        self.below_since = None;
        Some(PlateauChange::Ended {
            started_ms,
            ended_ms: below,
        })
    }
}
