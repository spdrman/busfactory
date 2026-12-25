use std::collections::{BTreeMap, HashMap};

use busfactory_depot_core::config::Fleet;
use busfactory_depot_core::io_attribution::{IoTop, Plateau, PlateauChange};
use busfactory_depot_core::bus::BusInfo;

const TOP_TTL_MS: u64 = 60_000;
const MAX_BUSES: usize = 256;

#[derive(Default)]
struct Watched {
    plateau: Plateau,
    last_seen_ms: u64,
    top: Option<(IoTop, u64)>,
}

#[derive(Default)]
pub struct IoWatch {
    buses: HashMap<String, Watched>,
}

impl IoWatch {
    pub fn observe(
        &mut self,
        bus: &str,
        now_ms: u64,
        io_pct: u32,
        stale_ms: u64,
        fleet: &Fleet,
    ) -> Option<serde_json::Value> {
        if self.buses.len() >= MAX_BUSES && !self.buses.contains_key(bus) {
            return None;
        }
        let watched = self.buses.entry(bus.to_string()).or_default();
        if !watched.plateau.active() && now_ms.saturating_sub(watched.last_seen_ms) > stale_ms {
            watched.plateau.end();
        }
        watched.last_seen_ms = now_ms;
        let change = watched.plateau.observe(
            now_ms,
            io_pct,
            fleet.io_attribution_percent,
            fleet.io_attribution_minutes,
        )?;
        Some(match change {
            PlateauChange::Started { above_since_ms } => serde_json::json!({
                "state": "started",
                "io_pct": io_pct,
                "above_since_ms": above_since_ms,
                "threshold_percent": fleet.io_attribution_percent,
            }),
            PlateauChange::Ended {
                started_ms,
                ended_ms,
            } => {
                let last = watched.top.take().map(|(top, _)| top);
                serde_json::json!({
                    "state": "ended",
                    "started_ms": started_ms,
                    "ended_ms": ended_ms,
                    "io_top": last,
                })
            }
        })
    }

    pub fn expire(&mut self, now_ms: u64, stale_ms: u64) -> Vec<(String, serde_json::Value)> {
        self.buses
            .iter_mut()
            .filter(|(_, w)| w.plateau.active() && now_ms.saturating_sub(w.last_seen_ms) > stale_ms)
            .filter_map(|(bus, w)| {
                let started_ms = w.plateau.end()?;
                let last = w.top.take().map(|(top, _)| top);
                Some((
                    bus.clone(),
                    serde_json::json!({
                        "state": "ended",
                        "reason": "reports_stopped",
                        "started_ms": started_ms,
                        "ended_ms": w.last_seen_ms,
                        "io_top": last,
                    }),
                ))
            })
            .collect()
    }

    pub fn sampling(&self, bus: &str) -> bool {
        self.buses.get(bus).is_some_and(|w| w.plateau.active())
    }

    pub fn record(&mut self, bus: &str, now_ms: u64, top: IoTop) {
        if let Some(watched) = self.buses.get_mut(bus).filter(|w| w.plateau.active()) {
            watched.top = Some((top, now_ms));
        }
    }

    pub fn fresh(&self, bus: &str, now_ms: u64) -> Option<&IoTop> {
        let (top, at) = self.buses.get(bus)?.top.as_ref()?;
        (now_ms.saturating_sub(*at) <= TOP_TTL_MS).then_some(top)
    }

    pub fn tops(&self, now_ms: u64, buses: &[BusInfo]) -> BTreeMap<String, IoTop> {
        buses
            .iter()
            .filter_map(|w| {
                let top = self
                    .fresh(&w.id, now_ms)
                    .or_else(|| self.fresh(&w.hostname, now_ms))?;
                Some((w.id.clone(), top.clone()))
            })
            .collect()
    }

    pub fn warning(&self, now_ms: u64, buses: &[BusInfo]) -> Option<String> {
        let said: Vec<String> = self
            .buses
            .iter()
            .filter(|(_, w)| w.plateau.active())
            .map(|(bus, _)| {
                let name = buses
                    .iter()
                    .find(|w| &w.id == bus)
                    .map_or(bus.as_str(), |w| w.hostname.as_str());
                self.fresh(bus, now_ms).map_or_else(
                    || format!("{name} is under sustained io pressure"),
                    |top| format!("{name}: {}", top.describe()),
                )
            })
            .collect();
        (!said.is_empty()).then(|| said.join("; "))
    }
}
