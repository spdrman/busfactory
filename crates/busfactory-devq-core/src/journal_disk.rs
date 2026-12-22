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
    let _ = samples_ms;
    todo!()
}

pub fn parse_io_pressure(text: &str) -> Option<f64> {
    let _ = text;
    todo!()
}

pub fn describe(probe: &VolumeProbe) -> String {
    let _ = probe;
    todo!()
}

pub fn rank(probes: &[VolumeProbe]) -> Vec<Ranked> {
    let _ = probes;
    todo!()
}

pub fn choose<'a>(ranked: &'a [Ranked], pinned: Option<&str>) -> Option<&'a Ranked> {
    let _ = (ranked, pinned);
    todo!()
}

pub fn judge(stats: FsyncStats, io_some_pct: Option<f64>) -> DiskVerdict {
    let _ = (stats, io_some_pct);
    todo!()
}

pub fn measure_fsync(dir: &Path, rounds: usize) -> std::io::Result<Vec<f64>> {
    let _ = (dir, rounds, Instant::now, std::io::sink().flush());
    todo!()
}
