use std::collections::{BTreeMap, BTreeSet};

use busfactory_devq_core::{Arch, DevqError, JobRequest};
use rusqlite::{params, Connection};

use crate::store::{internal, Record};

pub const WINDOW_MS: u64 = 24 * 60 * 60 * 1000;

const ARCHES: [Arch; 2] = [Arch::Amd64, Arch::Arm64];

#[derive(Default)]
pub struct Tally {
    counts: BTreeMap<Arch, u64>,
    holding: BTreeMap<String, Arch>,
    queued: BTreeSet<(String, Arch)>,
}

impl Tally {
    pub fn read(
        db: &Connection,
        share: &BTreeMap<Arch, f64>,
        placed: &[Record],
        queued: &[Record],
        since_ms: u64,
    ) -> Result<Self, DevqError> {
        if share.is_empty() {
            return Ok(Self::default());
        }
        let mut statement = db
            .prepare(
                "SELECT j.request FROM jobs j JOIN attempts a ON a.id = j.attempt_id
                 WHERE a.worker_id IS NOT NULL AND a.created_ms >= ?1
                   AND j.request LIKE '%\"arch_group\"%'",
            )
            .map_err(internal)?;
        let requests = statement
            .query_map(params![since_ms as i64], |r| r.get::<_, String>(0))
            .map_err(internal)?;
        let mut tally = Self::default();
        for text in requests {
            if let Ok(request) = serde_json::from_str::<JobRequest>(&text.map_err(internal)?) {
                *tally.counts.entry(request.platform.arch).or_default() += 1;
            }
        }
        for record in placed {
            let request = &record.job.request;
            if let Some(group) = &request.arch_group {
                tally.holding.insert(group.clone(), request.platform.arch);
            }
        }
        for record in queued {
            let request = &record.job.request;
            if let Some(group) = &request.arch_group {
                tally.queued.insert((group.clone(), request.platform.arch));
            }
        }
        Ok(tally)
    }

    pub fn note(&mut self, request: &JobRequest) {
        if let Some(group) = &request.arch_group {
            *self.counts.entry(request.platform.arch).or_default() += 1;
            self.holding.insert(group.clone(), request.platform.arch);
        }
    }

    pub fn hold(
        &self,
        share: &BTreeMap<Arch, f64>,
        request: &JobRequest,
        fits: impl Fn(Arch) -> bool,
    ) -> Option<String> {
        let group = request.arch_group.as_ref().filter(|_| !share.is_empty())?;
        if let Some(arch) = self.holding.get(group) {
            return Some(format!(
                "waits for its pair, which runs on {}",
                arch.as_str()
            ));
        }
        let preferred = self.preferred(share);
        (request.platform.arch != preferred
            && self.queued.contains(&(group.clone(), preferred))
            && fits(preferred))
        .then(|| {
            format!(
                "waits for its pair on {}, the arch pool.arch_share is steering to",
                preferred.as_str()
            )
        })
    }

    fn preferred(&self, share: &BTreeMap<Arch, f64>) -> Arch {
        let listed: f64 = share.values().sum();
        let unlisted = ARCHES
            .iter()
            .filter(|a| !share.contains_key(a))
            .count()
            .max(1);
        let total = self.counts.values().sum::<u64>() as f64 + 1.0;
        let deficit = |arch: Arch| {
            let target = share
                .get(&arch)
                .copied()
                .unwrap_or_else(|| (1.0 - listed).max(0.0) / unlisted as f64);
            target * total - self.counts.get(&arch).copied().unwrap_or(0) as f64
        };
        ARCHES
            .into_iter()
            .fold((Arch::Amd64, f64::MIN), |best, arch| {
                let d = deficit(arch);
                if d > best.1 {
                    (arch, d)
                } else {
                    best
                }
            })
            .0
    }
}
