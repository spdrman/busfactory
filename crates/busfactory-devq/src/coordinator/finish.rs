use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use busfactory_devq_core::config::Pool;
use busfactory_devq_core::report::{FinalReport, KeepStart};
use busfactory_devq_core::worker::NodeLoad;
use busfactory_devq_core::{Arch, DevqError, FinishTerms, JobId, JobRequest, ResourceRequest};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

use crate::store::internal;

pub const MIN_RUNS: usize = 5;
pub const MIN_GAIN_SECONDS: u64 = 30;
const KEPT_RUNS: usize = 20;
const MIN_COLD_RUNS: usize = 3;
const WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const OVERLAP_MS: u64 = 60_000;
const PAGE: i64 = 2000;
const UNKNOWN_RUN_SECONDS: u64 = 120;
const OVERDUE_MS: u64 = 15_000;
const FILL_WEIGHT: f64 = 0.05;
const REFRESH_PASSES: u8 = 3;

#[derive(Clone, Copy)]
struct Run {
    seconds: u64,
    cold: Option<bool>,
}

#[derive(Clone, Default)]
pub struct History {
    classes: HashMap<String, BTreeMap<Arch, VecDeque<Run>>>,
    counted: HashSet<String>,
    cursor_ms: Option<u64>,
}

fn median(mut seconds: Vec<u64>) -> Option<u64> {
    seconds.sort_unstable();
    seconds.get(seconds.len() / 2).copied()
}

fn cold_start(report: &FinalReport) -> Option<bool> {
    match report.keep.map(|k| k.start) {
        Some(KeepStart::Cold | KeepStart::Wiped) => Some(true),
        Some(KeepStart::Warm) => Some(false),
        Some(KeepStart::Repaired) | None => report
            .cache
            .filter(|c| c.hits + c.misses > 0)
            .map(|c| c.hit_rate() < 0.5),
    }
}

impl History {
    fn refresh(&mut self, db: &Connection, now_ms: u64) -> Result<(), DevqError> {
        let floor = now_ms.saturating_sub(WINDOW_MS);
        let mut from = self
            .cursor_ms
            .map_or(floor, |c| c.saturating_sub(OVERLAP_MS).max(floor));
        let mut statement = db
            .prepare(
                "SELECT j.request, a.report, a.started_ms, a.finished_ms, a.id
                 FROM attempts a JOIN jobs j ON j.id = a.job_id
                 WHERE a.state IN ('succeeded', 'failed')
                   AND a.started_ms IS NOT NULL AND a.finished_ms >= ?1
                 ORDER BY a.finished_ms, a.id LIMIT ?2",
            )
            .map_err(internal)?;
        loop {
            let page = statement
                .query_map(params![from as i64, PAGE], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(internal)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(internal)?;
            let full = page.len() as i64 == PAGE;
            let mut added = false;
            for (request, report, started, finished, id) in page {
                from = from.max(finished as u64);
                self.cursor_ms = Some(self.cursor_ms.unwrap_or(0).max(finished as u64));
                if !self.counted.insert(id) {
                    continue;
                }
                added = true;
                let Ok(request) = serde_json::from_str::<JobRequest>(&request) else {
                    continue;
                };
                let cold = report
                    .and_then(|text| serde_json::from_str::<FinalReport>(&text).ok())
                    .and_then(|report| cold_start(&report));
                let runs = self
                    .classes
                    .entry(request.route_class())
                    .or_default()
                    .entry(request.platform.arch)
                    .or_default();
                runs.push_back(Run {
                    seconds: u64::try_from(finished.saturating_sub(started)).unwrap_or(0) / 1000,
                    cold,
                });
                if runs.len() > KEPT_RUNS {
                    runs.pop_front();
                }
            }
            if !(full && added) {
                return Ok(());
            }
        }
    }

    fn seconds_on(&self, class: &str, arch: Arch) -> Vec<u64> {
        self.classes
            .get(class)
            .and_then(|arches| arches.get(&arch))
            .map_or_else(Vec::new, |runs| runs.iter().map(|r| r.seconds).collect())
    }

    fn has_runs(&self, class: &str) -> bool {
        self.classes
            .get(class)
            .is_some_and(|arches| arches.values().any(|runs| !runs.is_empty()))
    }

    pub fn run_seconds(&self, class: &str, arch: Arch) -> u64 {
        let here = self.seconds_on(class, arch);
        if here.len() >= MIN_RUNS {
            return median(here).unwrap_or(UNKNOWN_RUN_SECONDS);
        }
        let other = self
            .classes
            .get(class)
            .into_iter()
            .flat_map(|arches| arches.iter())
            .filter(|(a, _)| **a != arch)
            .filter_map(|(_, runs)| median(runs.iter().map(|r| r.seconds).collect()))
            .next();
        other
            .or_else(|| median(here))
            .unwrap_or(UNKNOWN_RUN_SECONDS)
    }

    pub fn cold_seconds(&self, class: &str, arch: Arch) -> u64 {
        let Some(runs) = self.classes.get(class).and_then(|arches| arches.get(&arch)) else {
            return 0;
        };
        let of = |cold: bool| -> Vec<u64> {
            runs.iter()
                .filter(|r| r.cold == Some(cold))
                .map(|r| r.seconds)
                .collect()
        };
        let (cold, warm) = (of(true), of(false));
        if cold.len() < MIN_COLD_RUNS || warm.len() < MIN_COLD_RUNS {
            return 0;
        }
        median(cold)
            .unwrap_or(0)
            .saturating_sub(median(warm).unwrap_or(0))
    }

    pub fn knows_cold(&self, class: &str) -> bool {
        [Arch::Amd64, Arch::Arm64]
            .into_iter()
            .any(|arch| self.cold_seconds(class, arch) > 0)
    }

    pub fn expected_end(
        &self,
        class: &str,
        arch: Arch,
        started_ms: Option<u64>,
        now_ms: u64,
        timeout_end_ms: u64,
    ) -> u64 {
        if !self.has_runs(class) {
            return timeout_end_ms;
        }
        let due = started_ms
            .unwrap_or(now_ms)
            .saturating_add(self.run_seconds(class, arch).saturating_mul(1000));
        let end = if due > now_ms {
            due
        } else {
            now_ms.saturating_add(OVERDUE_MS)
        };
        end.min(timeout_end_ms)
    }
}

fn sum(a: ResourceRequest, b: ResourceRequest) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: a.nano_cpus.saturating_add(b.nano_cpus),
        memory_bytes: a.memory_bytes.saturating_add(b.memory_bytes),
    }
}

pub fn wait_seconds(
    now_ms: u64,
    free: ResourceRequest,
    want: ResourceRequest,
    running: &[(ResourceRequest, u64)],
) -> Option<u64> {
    if want.fits(&free) {
        return Some(0);
    }
    let mut ending = running.to_vec();
    ending.sort_by_key(|(_, end)| *end);
    let mut free = free;
    ending.into_iter().find_map(|(held, end)| {
        free = sum(free, held);
        want.fits(&free)
            .then(|| end.saturating_sub(now_ms).div_ceil(1000))
    })
}

pub fn slowdown_permille(pool: &Pool, load: Option<NodeLoad>, fill: f64) -> u32 {
    let io = load.map_or(0.0, |l| f64::from(l.io_pct) / 100.0);
    let cpu = load
        .and_then(|l| l.cpu_busy_pct)
        .map_or(0.0, |busy| f64::from(busy) / 100.0);
    let slowdown = 1.0
        + pool.placement_io_weight * io
        + pool.placement_cpu_weight * cpu
        + FILL_WEIGHT * fill.clamp(0.0, 1.0);
    (slowdown * 1000.0).round() as u32
}

pub fn terms(
    wait_seconds: u64,
    run_seconds: u64,
    cold_seconds: u64,
    slowdown_permille: u32,
) -> FinishTerms {
    let slowed = (run_seconds * u64::from(slowdown_permille) + 500) / 1000;
    FinishTerms {
        finish_seconds: wait_seconds + slowed + cold_seconds,
        wait_seconds,
        run_seconds,
        cold_seconds,
        slowdown_permille,
    }
}

#[derive(Clone, Copy)]
pub struct Candidate {
    pub index: usize,
    pub now: bool,
    pub terms: FinishTerms,
    pub avoid: bool,
    pub off_share: bool,
    pub score: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Place(usize),
    Stay { index: usize, gain_seconds: u64 },
    Nothing,
}

pub fn decide(candidates: &[Candidate], affinity_wait_seconds: u64) -> Decision {
    let ready = || candidates.iter().filter(|c| c.now);
    let Some(best) = ready().map(|c| c.terms.finish_seconds).min() else {
        return Decision::Nothing;
    };
    let placed = ready()
        .min_by_key(|c| {
            (
                c.avoid,
                c.terms.finish_seconds > best + MIN_GAIN_SECONDS,
                c.off_share,
                std::cmp::Reverse(c.score),
                c.terms.finish_seconds,
            )
        })
        .copied();
    let Some(placed) = placed else {
        return Decision::Nothing;
    };
    let later = candidates
        .iter()
        .filter(|c| !c.now && !c.avoid && c.terms.wait_seconds <= affinity_wait_seconds)
        .min_by_key(|c| c.terms.finish_seconds);
    match later {
        Some(later)
            if later.terms.finish_seconds + MIN_GAIN_SECONDS <= placed.terms.finish_seconds =>
        {
            Decision::Stay {
                index: later.index,
                gain_seconds: placed.terms.finish_seconds - later.terms.finish_seconds,
            }
        }
        _ => Decision::Place(placed.index),
    }
}

pub fn difference(
    router: &str,
    picked: Option<usize>,
    decision: Decision,
    candidates: &[Candidate],
    name: impl Fn(usize) -> String,
) -> Option<Value> {
    let terms_of = |index: usize| {
        candidates
            .iter()
            .find(|c| c.index == index)
            .map(|c| json!(c.terms))
    };
    let (other, stay, gain) = match decision {
        Decision::Place(index) if Some(index) == picked => return None,
        Decision::Place(index) => (Some(index), None, None),
        Decision::Stay {
            index,
            gain_seconds,
        } => (None, Some(index), Some(gain_seconds)),
        Decision::Nothing => return None,
    };
    Some(json!({
        "router": router,
        "placed": { "node": picked.map(&name), "terms": picked.and_then(terms_of) },
        "other": {
            "node": other.map(&name),
            "waits_for": stay.map(&name),
            "gain_seconds": gain,
            "terms": other.or(stay).and_then(terms_of),
        },
    }))
}

#[derive(Default)]
pub struct Shared {
    history: Mutex<Arc<History>>,
    fresh: AtomicU8,
    stayed: Mutex<HashSet<JobId>>,
    shown: Mutex<HashMap<JobId, Vec<(String, FinishTerms)>>>,
    compared: AtomicU64,
    differed: AtomicU64,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            fresh: AtomicU8::new(REFRESH_PASSES),
            ..Self::default()
        }
    }

    pub fn ended(&self) {
        self.fresh.store(REFRESH_PASSES, Ordering::Relaxed);
    }

    pub fn history(&self, db: &Connection, now_ms: u64) -> Result<Arc<History>, DevqError> {
        let mut held = self.history.lock().unwrap_or_else(|e| e.into_inner());
        if self
            .fresh
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            Arc::make_mut(&mut held).refresh(db, now_ms)?;
        }
        Ok(held.clone())
    }

    pub fn note_stay(&self, job: JobId) -> bool {
        self.stayed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(job)
    }

    pub fn was_staying(&self, job: JobId) -> bool {
        self.stayed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&job)
    }

    pub fn forget_stays(&self, queued: &HashSet<JobId>) {
        self.stayed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|job| queued.contains(job));
    }

    pub fn show(&self, terms: HashMap<JobId, Vec<(String, FinishTerms)>>) {
        *self.shown.lock().unwrap_or_else(|e| e.into_inner()) = terms;
    }

    pub fn terms_of(&self, job: JobId) -> Vec<(String, FinishTerms)> {
        self.shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&job)
            .cloned()
            .unwrap_or_default()
    }

    pub fn count(&self, compared: u64, differed: u64) {
        self.compared.fetch_add(compared, Ordering::Relaxed);
        self.differed.fetch_add(differed, Ordering::Relaxed);
    }

    pub fn counts(&self) -> (u64, u64) {
        (
            self.compared.load(Ordering::Relaxed),
            self.differed.load(Ordering::Relaxed),
        )
    }
}
