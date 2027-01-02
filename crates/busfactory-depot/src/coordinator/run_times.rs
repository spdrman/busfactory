use std::time::Duration;

use busfactory_depot_core::pin::Holder;
use busfactory_depot_core::run_times::{project_starts, RunSpread};
use busfactory_depot_core::{DepotError, PassengerRequest, TicketId};

use super::{lock, Coordinator};
use crate::store;

const WINDOW_MS: u64 = 7 * 86_400_000;
const REFRESH_EVERY: Duration = Duration::from_secs(600);

impl Coordinator {
    pub fn refresh_run_times(&self) -> Result<usize, DepotError> {
        let since = self.clock.now_ms().saturating_sub(WINDOW_MS);
        let db = self.readers.get()?;
        let runs = store::finished_runs(&db, since)?;
        let mut samples: std::collections::HashMap<String, Vec<f64>> = Default::default();
        for run in &runs {
            samples
                .entry(run.request.similarity_key())
                .or_default()
                .push(run.run_s);
        }
        *lock(&self.run_spreads) = samples
            .iter()
            .filter_map(|(class, seconds)| RunSpread::of(seconds).map(|s| (class.clone(), s)))
            .collect();
        Ok(runs.len())
    }

    pub async fn run_times_loop(self: std::sync::Arc<Self>) {
        loop {
            let refreshing = self.clone();
            match tokio::task::spawn_blocking(move || refreshing.refresh_run_times()).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "the run time refresh failed"),
                Err(e) => tracing::warn!(error = %e, "the run time refresh did not finish"),
            }
            tokio::time::sleep(REFRESH_EVERY).await;
        }
    }

    pub(super) fn class_spread(&self, request: &PassengerRequest) -> Option<RunSpread> {
        lock(&self.run_spreads)
            .get(&request.similarity_key())
            .copied()
            .filter(RunSpread::trusted)
    }

    pub(super) fn expected_run_ms(&self, request: &PassengerRequest) -> Option<i64> {
        request
            .estimate_seconds
            .map(|s| s as f64)
            .or_else(|| self.class_spread(request).map(|s| s.p50))
            .map(|seconds| (seconds * 1000.0).round() as i64)
    }

    pub(super) fn history_estimate(&self, request: &PassengerRequest) -> Option<PassengerRequest> {
        let config = self.config();
        let profile = config.profiles.get(request.profile.as_deref()?)?;
        if request.estimate_seconds.is_some() || profile.estimate.as_deref() != Some("history") {
            return None;
        }
        let spread = self.class_spread(request)?;
        Some(PassengerRequest {
            estimate_seconds: Some(spread.p90.ceil() as u64),
            ..request.clone()
        })
    }

    pub async fn wait_estimates(&self) -> Result<Vec<(TicketId, Option<u64>)>, DepotError> {
        let now = self.clock.now_ms() as i64;
        let buses = self.buses().await.buses;
        let ready = buses.iter().filter(|b| {
            b.eligible && b.availability == busfactory_depot_core::bus::Availability::Ready
        });
        let capacity = ready.fold(vec![0u64, 0], |sum, b| {
            vec![sum[0] + b.total.nano_cpus, sum[1] + b.total.memory_bytes]
        });
        let (mut queued, running) = self.queue_lists()?;
        queued.sort_by_key(|p| std::cmp::Reverse(p.request.priority));
        let holders: Vec<Holder> = running
            .iter()
            .filter(|p| p.state != busfactory_depot_core::PassengerState::Queued)
            .map(|p| {
                let want = p.request.seat_reservation();
                let from = p.trip.started_at_ms.unwrap_or(p.updated_at_ms) as i64;
                let end = self.expected_run_ms(&p.request).map(|run| from + run);
                Holder {
                    want: vec![want.nano_cpus, want.memory_bytes],
                    hard_end: end,
                    expected_end: end,
                }
            })
            .collect();
        let line: Vec<(Vec<u64>, Option<i64>)> = queued
            .iter()
            .map(|p| {
                let want = p.request.seat_reservation();
                (
                    vec![want.nano_cpus, want.memory_bytes],
                    self.expected_run_ms(&p.request),
                )
            })
            .collect();
        Ok(queued
            .iter()
            .zip(project_starts(&capacity, &holders, &line, now))
            .map(|(p, start)| {
                (
                    p.id,
                    start.map(|at| u64::try_from((at - now).max(0)).unwrap_or(0) / 1000),
                )
            })
            .collect())
    }
}
