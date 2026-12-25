use std::collections::BTreeMap;

use busfactory_depot_core::{Arch, DepotError, PassengerRequest};
use rusqlite::{params, Connection};

use crate::store::internal;

pub const WINDOW_MS: u64 = 24 * 60 * 60 * 1000;

const ARCHES: [Arch; 2] = [Arch::Amd64, Arch::Arm64];

#[derive(Default)]
pub struct Tally(BTreeMap<Arch, u64>);

impl Tally {
    pub fn read(
        db: &Connection,
        share: &BTreeMap<Arch, f64>,
        since_ms: u64,
    ) -> Result<Self, DepotError> {
        let mut tally = Self::default();
        if share.is_empty() {
            return Ok(tally);
        }
        let mut statement = db
            .prepare(
                "SELECT j.request FROM passengers j JOIN trips a ON a.id = j.trip_id
                 WHERE a.bus_id IS NOT NULL AND a.created_ms >= ?1
                   AND j.request LIKE '%\"alternatives\"%'",
            )
            .map_err(internal)?;
        let requests = statement
            .query_map(params![since_ms as i64], |r| r.get::<_, String>(0))
            .map_err(internal)?;
        for text in requests {
            if let Ok(request) = serde_json::from_str::<PassengerRequest>(&text.map_err(internal)?)
            {
                if !request.alternatives.is_empty() {
                    tally.note(request.platform.arch);
                }
            }
        }
        Ok(tally)
    }

    pub fn note(&mut self, arch: Arch) {
        *self.0.entry(arch).or_default() += 1;
    }

    pub fn preferred(&self, share: &BTreeMap<Arch, f64>) -> Option<Arch> {
        if share.is_empty() {
            return None;
        }
        let listed: f64 = share.values().sum();
        let unlisted = ARCHES
            .iter()
            .filter(|a| !share.contains_key(a))
            .count()
            .max(1);
        let total = self.0.values().sum::<u64>() as f64 + 1.0;
        let deficit = |arch: Arch| {
            let target = share
                .get(&arch)
                .copied()
                .unwrap_or_else(|| (1.0 - listed).max(0.0) / unlisted as f64);
            target * total - self.0.get(&arch).copied().unwrap_or(0) as f64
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
            .into()
    }
}
