//! What has to stay true however a pool is abused, judged from what clients can see. Feed
//! [`History`] every sample; anything in `violations` is a bug.
//!
//! The reservation sum compares two answers (jobs, then workers), so it counts only jobs that read
//! as starting or running. The lab script also checks the same bound on the nodes themselves.

use std::collections::{BTreeMap, BTreeSet};

use busfactory_depot_core::api::{ListQuery, MAX_LIST_LIMIT};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::{
    DepotError, JobId, JobState, JobStatus, OutcomeKind, ResourceRequest, WorkerInfo,
};

/// Whether the lifecycle table gets from `from` to `to` in any number of steps. A client that
/// polls misses steps; it must never see a move that no walk of the table makes.
fn reachable(from: JobState, to: JobState) -> bool {
    let mut seen = vec![from];
    let mut i = 0;
    while i < seen.len() {
        for next in JobState::ALL {
            if seen[i].can_become(next) && !seen.contains(&next) {
                seen.push(next);
            }
        }
        i += 1;
    }
    seen.contains(&to)
}

#[derive(Default)]
pub struct History {
    jobs: BTreeMap<JobId, JobStatus>,
    retried: BTreeSet<JobId>,
    pub violations: BTreeSet<String>,
    /// The most jobs seen running at once.
    pub peak_running: usize,
}

impl History {
    /// A retry was asked for, so one new attempt of this job is expected.
    pub fn retried(&mut self, job: JobId) {
        self.retried.insert(job);
    }

    pub fn latest(&self) -> impl Iterator<Item = &JobStatus> {
        self.jobs.values()
    }

    /// Reads every job and worker through the client and judges them. A pool that cannot be
    /// reached says nothing either way, and the error comes back.
    pub async fn sample(&mut self, client: &dyn DepotClient) -> Result<(), DepotError> {
        let mut jobs = Vec::new();
        let mut query = ListQuery {
            limit: Some(MAX_LIST_LIMIT),
            ..ListQuery::default()
        };
        loop {
            let page = client.list(&query).await?;
            jobs.extend(page.jobs);
            query.cursor = page.next_cursor;
            if query.cursor.is_none() {
                break;
            }
        }
        let workers = client.workers().await?;
        self.observe(&jobs, &workers.workers);
        Ok(())
    }

    /// `jobs` is the whole list: a job missing from it has been lost.
    pub fn observe(&mut self, jobs: &[JobStatus], workers: &[WorkerInfo]) {
        let present: BTreeSet<JobId> = jobs.iter().map(|j| j.id).collect();
        for id in self.jobs.keys().filter(|id| !present.contains(id)) {
            self.violations.insert(format!("job {id} disappeared"));
        }
        for job in jobs {
            let (id, state) = (job.id, job.state);
            if let Some(old) = self.jobs.get(&id) {
                let (was, now) = (&old.attempt, &job.attempt);
                if now.number != was.number {
                    if now.number != was.number + 1 || !self.retried.remove(&id) {
                        self.violations.insert(format!(
                            "job {id} went from attempt {} to {} without a retry",
                            was.number, now.number
                        ));
                    }
                } else if now.id != was.id {
                    self.violations
                        .insert(format!("job {id} attempt {} was replaced", now.number));
                } else if old.state != state && !reachable(old.state, state) {
                    self.violations.insert(format!(
                        "job {id} went from {} to {}",
                        old.state.as_str(),
                        state.as_str()
                    ));
                }
            }
            let proven = job.attempt.outcome.as_ref().is_some_and(|o| {
                o.outcome == OutcomeKind::Succeeded && o.command_exit_code == Some(0)
            });
            if state == JobState::Succeeded && !proven {
                self.violations
                    .insert(format!("job {id} succeeded without an exit 0 to show"));
            }
            self.jobs.insert(id, job.clone());
        }
        let running = jobs.iter().filter(|j| j.state == JobState::Running).count();
        self.peak_running = self.peak_running.max(running);
        for w in workers {
            let placed = jobs
                .iter()
                .filter(|j| matches!(j.state, JobState::Starting | JobState::Running))
                .filter(|j| j.attempt.worker_id.as_deref() == Some(w.id.as_str()))
                .fold(ResourceRequest::default(), |sum, j| ResourceRequest {
                    nano_cpus: sum.nano_cpus + j.request.resources.nano_cpus,
                    memory_bytes: sum.memory_bytes + j.request.resources.memory_bytes,
                });
            if !placed.fits(&w.total) || w.reserved.is_some_and(|r| !r.fits(&w.total)) {
                self.violations
                    .insert(format!("worker {} is reserved past its capacity", w.id));
            }
        }
    }
}
