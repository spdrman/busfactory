use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

pub const WARN_P99_FSYNC_MS: f64 = 50.0;
pub const WARN_IO_PRESSURE_PCT: f64 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FsyncStats {
    pub p50_ms: f64,
    pub p99_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VolumeProbe {
    pub path: String,
    pub filesystem: String,
    pub free_bytes: u64,
    pub shared_with: Vec<String>,
    pub fsync: FsyncStats,
    pub io_some_pct: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ranked {
    pub path: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiskVerdict {
    Ok(String),
    Warn(String),
}

pub fn fsync_stats(samples_ms: &[f64]) -> Option<FsyncStats> {
    if samples_ms.is_empty() {
        return None;
    }
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(f64::total_cmp);
    let nearest =
        |q: f64| sorted[((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len()) - 1];
    Some(FsyncStats {
        p50_ms: nearest(0.50),
        p99_ms: nearest(0.99),
    })
}

fn some_pressure(text: &str, field: &str) -> Option<f64> {
    let some = text.lines().find(|l| l.starts_with("some "))?;
    some.split_whitespace()
        .find_map(|found| found.strip_prefix(field))?
        .parse()
        .ok()
}

pub fn parse_io_pressure(text: &str) -> Option<f64> {
    some_pressure(text, "avg60=")
}

pub fn parse_io_pressure_avg10(text: &str) -> Option<f64> {
    some_pressure(text, "avg10=")
}

fn free_text(bytes: u64) -> String {
    const GIB: f64 = (1u64 << 30) as f64;
    let gib = bytes as f64 / GIB;
    if gib >= 1024.0 {
        format!("{:.1} TiB", gib / 1024.0)
    } else {
        format!("{gib:.1} GiB")
    }
}

pub fn describe(probe: &VolumeProbe) -> String {
    let mut line = format!(
        "{}: p99 fsync {:.0} ms, io some {:.0}%, {} free",
        probe.path,
        probe.fsync.p99_ms,
        probe.io_some_pct,
        free_text(probe.free_bytes)
    );
    if !probe.shared_with.is_empty() {
        line.push_str(", shared with ");
        line.push_str(&probe.shared_with.join(", "));
    }
    line
}

pub fn rank(probes: &[VolumeProbe]) -> Vec<Ranked> {
    let mut order: Vec<&VolumeProbe> = probes.iter().collect();
    order.sort_by(|a, b| {
        a.fsync
            .p99_ms
            .total_cmp(&b.fsync.p99_ms)
            .then(a.io_some_pct.total_cmp(&b.io_some_pct))
            .then(b.free_bytes.cmp(&a.free_bytes))
    });
    order
        .into_iter()
        .map(|p| Ranked {
            path: p.path.clone(),
            why: describe(p),
        })
        .collect()
}

pub fn choose<'a>(ranked: &'a [Ranked], pinned: Option<&str>) -> Option<&'a Ranked> {
    match pinned {
        Some(path) => ranked.iter().find(|r| r.path == path),
        None => ranked.first(),
    }
}

pub fn judge(stats: FsyncStats, io_some_pct: Option<f64>) -> DiskVerdict {
    let mut problems = Vec::new();
    if stats.p99_ms > WARN_P99_FSYNC_MS {
        problems.push(format!(
            "p99 fsync {:.0} ms is over {WARN_P99_FSYNC_MS:.0} ms",
            stats.p99_ms
        ));
    }
    if let Some(io) = io_some_pct.filter(|io| *io > WARN_IO_PRESSURE_PCT) {
        problems.push(format!(
            "io pressure {io:.0}% is over {WARN_IO_PRESSURE_PCT:.0}%"
        ));
    }
    if problems.is_empty() {
        let io = io_some_pct.map_or("unknown".to_string(), |io| format!("{io:.0}%"));
        DiskVerdict::Ok(format!(
            "p50 fsync {:.1} ms, p99 fsync {:.0} ms, io pressure {io}",
            stats.p50_ms, stats.p99_ms
        ))
    } else {
        DiskVerdict::Warn(problems.join("; "))
    }
}

pub fn measure_fsync(dir: &Path, rounds: usize) -> std::io::Result<Vec<f64>> {
    let path = dir.join(format!(".depot-fsync-probe-{}", std::process::id()));
    let mut file = std::fs::File::create(&path)?;
    let block = [0u8; 4096];
    let mut samples = Vec::with_capacity(rounds);
    let outcome = (|| -> std::io::Result<()> {
        for _ in 0..rounds {
            file.write_all(&block)?;
            let started = Instant::now();
            file.sync_all()?;
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(())
    })();
    drop(file);
    let removed = std::fs::remove_file(&path);
    outcome?;
    removed?;
    Ok(samples)
}

pub const PROBE_MOUNT: &str = "/probe";

pub const PROBE_SCRIPT: &str = r#"import os, sys, time
n = int(sys.argv[1])
p = '/probe/.depot-fsync-probe-' + str(os.getpid())
fd = os.open(p, os.O_CREAT | os.O_WRONLY, 0o600)
for _ in range(n):
    os.write(fd, b'\0' * 4096)
    t = time.perf_counter()
    os.fsync(fd)
    print('fsync_ms %.3f' % ((time.perf_counter() - t) * 1000))
os.close(fd)
os.unlink(p)
st = os.statvfs('/probe')
print('free_bytes', st.f_bavail * st.f_frsize)
for line in open('/proc/mounts'):
    f = line.split()
    if len(f) > 2 and f[1] == '/probe':
        print('filesystem', f[2])
try:
    for line in open('/proc/pressure/io'):
        if line.startswith('some '):
            print('io_some_avg60', line.split('avg60=')[1].split()[0])
except OSError:
    pass
"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeReading {
    pub samples_ms: Vec<f64>,
    pub free_bytes: Option<u64>,
    pub filesystem: Option<String>,
    pub io_some_pct: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerMount {
    pub container: String,
    pub source: String,
}

pub fn parse_probe_output(text: &str) -> ProbeReading {
    let mut reading = ProbeReading::default();
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once(' ') else {
            continue;
        };
        match key {
            "fsync_ms" => reading.samples_ms.extend(value.parse::<f64>().ok()),
            "free_bytes" => reading.free_bytes = value.parse().ok(),
            "filesystem" => reading.filesystem = Some(value.to_string()),
            "io_some_avg60" => reading.io_some_pct = value.parse().ok(),
            _ => {}
        }
    }
    reading
}

pub fn parse_container_mounts(inspect_json: &str) -> Result<Vec<ContainerMount>, String> {
    let containers: serde_json::Value =
        serde_json::from_str(inspect_json).map_err(|e| e.to_string())?;
    let list = containers
        .as_array()
        .ok_or("expected a list of containers")?;
    let mut mounts = Vec::new();
    for container in list {
        let name = container["Name"].as_str().unwrap_or_default();
        let name = name.trim_start_matches('/');
        for mount in container["Mounts"].as_array().into_iter().flatten() {
            if let Some(source) = mount["Source"].as_str() {
                mounts.push(ContainerMount {
                    container: name.to_string(),
                    source: source.to_string(),
                });
            }
        }
    }
    Ok(mounts)
}

pub fn iscsi_backing_paths(config_json: &str) -> Vec<String> {
    let Ok(config) = serde_json::from_str::<serde_json::Value>(config_json) else {
        return Vec::new();
    };
    config["storage_objects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|object| object["dev"].as_str().map(String::from))
        .collect()
}

pub fn shared_with(volume: &str, mounts: &[ContainerMount], iscsi_paths: &[String]) -> Vec<String> {
    let root = volume.trim_end_matches('/');
    let under = |path: &str| path == volume || path.starts_with(&format!("{root}/"));
    let mut users = BTreeSet::new();
    for mount in mounts.iter().filter(|m| under(&m.source)) {
        users.insert(mount.container.clone());
    }
    if iscsi_paths.iter().any(|p| under(p)) {
        users.insert("iSCSI".to_string());
    }
    users.into_iter().collect()
}

pub fn probe_from_reading(
    path: &str,
    reading: &ProbeReading,
    shared_with: Vec<String>,
) -> Option<VolumeProbe> {
    Some(VolumeProbe {
        path: path.to_string(),
        filesystem: reading
            .filesystem
            .clone()
            .unwrap_or_else(|| "unknown".to_string()),
        free_bytes: reading.free_bytes.unwrap_or(0),
        shared_with,
        fsync: fsync_stats(&reading.samples_ms)?,
        io_some_pct: reading.io_some_pct.unwrap_or(0.0),
    })
}
