use std::collections::{BTreeMap, HashMap};

use busfactory_depot_core::config::Pool;
use busfactory_depot_core::io_attribution::{IoTop, Plateau, PlateauChange};
use busfactory_depot_core::worker::WorkerInfo;

const TOP_TTL_MS: u64 = 60_000;
const MAX_NODES: usize = 256;

#[derive(Default)]
struct Watched {
    plateau: Plateau,
    last_seen_ms: u64,
    top: Option<(IoTop, u64)>,
}

#[derive(Default)]
pub struct IoWatch {
    nodes: HashMap<String, Watched>,
}

impl IoWatch {
    pub fn observe(
        &mut self,
        node: &str,
        now_ms: u64,
        io_pct: u32,
        stale_ms: u64,
        pool: &Pool,
    ) -> Option<serde_json::Value> {
        if self.nodes.len() >= MAX_NODES && !self.nodes.contains_key(node) {
            return None;
        }
        let watched = self.nodes.entry(node.to_string()).or_default();
        if !watched.plateau.active() && now_ms.saturating_sub(watched.last_seen_ms) > stale_ms {
            watched.plateau.end();
        }
        watched.last_seen_ms = now_ms;
        let change = watched.plateau.observe(
            now_ms,
            io_pct,
            pool.io_attribution_percent,
            pool.io_attribution_minutes,
        )?;
        Some(match change {
            PlateauChange::Started { above_since_ms } => serde_json::json!({
                "state": "started",
                "io_pct": io_pct,
                "above_since_ms": above_since_ms,
                "threshold_percent": pool.io_attribution_percent,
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
        self.nodes
            .iter_mut()
            .filter(|(_, w)| w.plateau.active() && now_ms.saturating_sub(w.last_seen_ms) > stale_ms)
            .filter_map(|(node, w)| {
                let started_ms = w.plateau.end()?;
                let last = w.top.take().map(|(top, _)| top);
                Some((
                    node.clone(),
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

    pub fn sampling(&self, node: &str) -> bool {
        self.nodes.get(node).is_some_and(|w| w.plateau.active())
    }

    pub fn record(&mut self, node: &str, now_ms: u64, top: IoTop) {
        if let Some(watched) = self.nodes.get_mut(node).filter(|w| w.plateau.active()) {
            watched.top = Some((top, now_ms));
        }
    }

    pub fn fresh(&self, node: &str, now_ms: u64) -> Option<&IoTop> {
        let (top, at) = self.nodes.get(node)?.top.as_ref()?;
        (now_ms.saturating_sub(*at) <= TOP_TTL_MS).then_some(top)
    }

    pub fn tops(&self, now_ms: u64, workers: &[WorkerInfo]) -> BTreeMap<String, IoTop> {
        workers
            .iter()
            .filter_map(|w| {
                let top = self
                    .fresh(&w.id, now_ms)
                    .or_else(|| self.fresh(&w.hostname, now_ms))?;
                Some((w.id.clone(), top.clone()))
            })
            .collect()
    }

    pub fn warning(&self, now_ms: u64, workers: &[WorkerInfo]) -> Option<String> {
        let said: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, w)| w.plateau.active())
            .map(|(node, _)| {
                let name = workers
                    .iter()
                    .find(|w| &w.id == node)
                    .map_or(node.as_str(), |w| w.hostname.as_str());
                self.fresh(node, now_ms).map_or_else(
                    || format!("{name} is under sustained io pressure"),
                    |top| format!("{name}: {}", top.describe()),
                )
            })
            .collect();
        (!said.is_empty()).then(|| said.join("; "))
    }
}
