use busfactory_devq_core::backend::MAX_ATTEMPTS;
use busfactory_devq_core::{DevqError, JobState, JobStatus};
use rusqlite::{params, Connection};

use super::{lock, snapshot_known, Coordinator};
use crate::store::{self, int, internal, Record};

impl Coordinator {
    pub(super) fn auto_retry(&self) -> Result<(), DevqError> {
        let mut db = lock(&self.db);
        for Record { job, .. } in store::due_for_retry(&db)? {
            if job.state == JobState::TimedOut && !job.request.retry_timed_out {
                continue;
            }
            let number = job.attempt.number + 1;
            if number > MAX_ATTEMPTS {
                continue;
            }
            let mut expired = false;
            for digest in job
                .request
                .snapshot
                .iter()
                .chain(job.request.extra_snapshots.values())
            {
                expired |= !snapshot_known(&db, digest)?;
            }
            if expired {
                continue;
            }
            let used = store::auto_retries_used(&db, job.id)?;
            let base = 30_000u64 << used.min(4);
            let jitter = job
                .attempt
                .id
                .to_string()
                .bytes()
                .fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)))
                % (base / 5 + 1);
            let finished = job
                .attempt
                .finished_at_ms
                .unwrap_or_else(|| self.clock.now_ms());
            let note = format!(
                "automatic retry {} of {}: attempt {} ended {}",
                used + 1,
                job.request.retries,
                job.attempt.number,
                job.state.as_str()
            );
            let tx = db.transaction().map_err(internal)?;
            let attempt = self.insert_attempt(&tx, job.id, number)?;
            tx.execute(
                "UPDATE jobs SET attempt_id = ?2 WHERE id = ?1",
                [job.id.to_string(), attempt.to_string()],
            )
            .map_err(internal)?;
            tx.execute(
                "UPDATE attempts SET retry_not_before_ms = ?2, reason = ?3 WHERE id = ?1",
                params![attempt.to_string(), int(finished + base + jitter), note],
            )
            .map_err(internal)?;
            tx.execute(
                "UPDATE events SET reason = ?2 WHERE attempt_id = ?1",
                params![attempt.to_string(), note],
            )
            .map_err(internal)?;
            tx.commit().map_err(internal)?;
            self.touch(job.id);
        }
        Ok(())
    }

    pub(super) fn retry_wait(
        &self,
        job: &JobStatus,
    ) -> Result<(Option<String>, Option<String>), DevqError> {
        let db = lock(&self.db);
        let Some((not_before, released)) = store::retry_gate(&db, job.attempt.id)? else {
            return Ok((None, None));
        };
        let avoid = store::node_before(&db, job.id, job.attempt.number)?;
        if released.is_some() {
            return Ok((None, avoid));
        }
        let now = self.clock.now_ms();
        let label = format!(
            "automatic retry {} of {}",
            store::auto_retries_used(&db, job.id)?,
            job.request.retries
        );
        if now < not_before {
            let delay = not_before.saturating_sub(job.attempt.created_at_ms) / 1000;
            return Ok((
                Some(format!("{label}: waiting {delay}s before it starts again")),
                avoid,
            ));
        }
        let limit = self.config.limits.max_auto_retries_per_hour;
        let started = store::auto_retries_released_since(&db, now.saturating_sub(3_600_000))?;
        if started >= limit {
            return Ok((
                Some(format!(
                    "{label}: held back, {started} automatic retries started in the last hour and the limit is {limit} (limits.max_auto_retries_per_hour)"
                )),
                avoid,
            ));
        }
        db.execute(
            "UPDATE attempts SET retry_released_ms = ?2 WHERE id = ?1",
            params![job.attempt.id.to_string(), int(now)],
        )
        .map_err(internal)?;
        Ok((None, avoid))
    }

    pub(super) fn annotate(&self, db: &Connection, status: &mut JobStatus) -> Result<(), DevqError> {
        let number = status.attempt.number;
        let retries = status.request.retries;
        if retries == 0 && number == 1 {
            return Ok(());
        }
        let mut note = if retries > 0 {
            format!("attempt {number} of {}", retries + 1)
        } else {
            format!("attempt {number}")
        };
        if let Some((state, reason)) = store::attempt_before(db, status.id, number)? {
            note.push_str(&format!("; attempt {} ended {state}", number - 1));
            if let Some(reason) = reason.filter(|r| !r.is_empty()) {
                note.push_str(&format!(": {reason}"));
            }
        }
        status.retry = Some(note);
        Ok(())
    }
}
