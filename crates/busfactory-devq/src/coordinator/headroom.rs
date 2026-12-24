use busfactory_devq_core::headroom::{self, Backoff, Trip, CLASS_BACKOFF_MS, NODE_BACKOFF_MS};
use busfactory_devq_core::{DevqError, JobRequest};
use rusqlite::Connection;

use super::{lock, Coordinator, LOAD_TTL_MS};
use crate::audit;
use crate::store::{self, internal, Record};

impl Coordinator {
    pub fn report_memory_available(&self, node: &str, bytes: u64) {
        lock(&self.mem_available).insert(node.to_string(), (bytes, self.clock.now_ms()));
    }

    pub(super) fn memory_available(&self, node: &str) -> Option<u64> {
        let now = self.clock.now_ms();
        lock(&self.mem_available)
            .get(node)
            .filter(|(_, at)| now.saturating_sub(*at) <= LOAD_TTL_MS)
            .map(|(bytes, _)| *bytes)
    }

    pub(super) fn class_held(&self, request: &JobRequest) -> bool {
        lock(&self.backoff).class_held(&request.similarity_key(), self.clock.now_ms())
    }

    pub(super) fn without_reserve(&self, request: &JobRequest) -> Option<JobRequest> {
        (request.reserve_memory_bytes.is_some() && self.class_held(request)).then(|| JobRequest {
            reserve_memory_bytes: None,
            ..request.clone()
        })
    }

    pub(super) fn node_backoff_left(&self, node: &str) -> Option<u64> {
        let now = self.clock.now_ms();
        lock(&self.backoff)
            .node_until(node, now)
            .map(|until| until - now)
    }

    pub(super) fn release_backed_off(&self, queued: &mut [Record]) -> Result<(), DevqError> {
        let db = lock(&self.db);
        for record in queued.iter_mut() {
            let Some(whole) = self.without_reserve(&record.job.request) else {
                continue;
            };
            db.execute(
                "UPDATE jobs SET request = ?2 WHERE id = ?1",
                rusqlite::params![
                    record.job.id.to_string(),
                    serde_json::to_string(&whole).map_err(internal)?
                ],
            )
            .map_err(internal)?;
            record.job.request = whole;
        }
        Ok(())
    }

    pub(super) fn back_off_after(
        &self,
        db: &Connection,
        attempt: &str,
        oomed: bool,
    ) -> Result<(), DevqError> {
        let (request, worker, job): (String, Option<String>, String) = db
            .query_row(
                "SELECT j.request, a.worker_id, j.id FROM attempts a JOIN jobs j ON j.id = a.job_id
                 WHERE a.id = ?1",
                [attempt],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(internal)?;
        let request: JobRequest = serde_json::from_str(&request).map_err(internal)?;
        let (Some(node), true) = (worker, headroom::gap(&request) > 0) else {
            return Ok(());
        };
        let report = store::report(db, attempt)?;
        let stalled = report.as_ref().filter(|r| store::was_starved(r));
        let why = if oomed || report.as_ref().is_some_and(|r| r.oom_killed) {
            "oom kill".to_string()
        } else if let Some(report) = stalled {
            match report.memory_stall_percent {
                Some(percent) => format!("memory stall {percent}%"),
                None => "memory starved".to_string(),
            }
        } else {
            return Ok(());
        };
        let now = self.clock.now_ms();
        let trip = Trip {
            class: request.similarity_key(),
            node: node.clone(),
            job,
            why,
            class_until_ms: now + CLASS_BACKOFF_MS,
            node_until_ms: now + NODE_BACKOFF_MS,
        };
        let host = lock(&self.seen_workers)
            .iter()
            .find(|w| w.id == node)
            .map_or(node, |w| w.hostname.clone());
        audit::record(
            db,
            now,
            "coordinator",
            "reserve_backoff",
            &host,
            serde_json::to_value(&trip).map_err(internal)?,
        )?;
        lock(&self.backoff).apply(&trip);
        Ok(())
    }

    pub(super) fn restored_backoff(db: &Connection, now: u64) -> Result<Backoff, DevqError> {
        let mut backoff = Backoff::default();
        for entry in audit::since(db, now.saturating_sub(CLASS_BACKOFF_MS))? {
            if let (true, Ok(trip)) = (
                entry.kind == "reserve_backoff",
                serde_json::from_value::<Trip>(entry.detail),
            ) {
                backoff.apply(&trip);
            }
        }
        Ok(backoff)
    }
}
