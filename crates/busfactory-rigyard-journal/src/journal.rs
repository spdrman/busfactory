use std::path::Path;

use rusqlite::Connection;
use uuid::Uuid;

use crate::error::Result;
use crate::schema::{
    Attempt, DispatchIntent, Evidence, Job, JobStatus, LaunchFacts, Receipt, Tally,
};

pub fn ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub fn unms(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submitted {
    pub job_id: Uuid,
    pub created: bool,
}

pub struct Journal {
    pub(crate) db: Connection,
}

impl Journal {
    pub fn open(_path: &Path) -> Result<Self> {
        todo!("RY-04")
    }

    pub fn with_kill_hook(self, _hook: impl Fn(&str) + Send + 'static) -> Self {
        todo!("RY-04")
    }

    pub fn submit(&mut self, _job: &Job) -> Result<Submitted> {
        todo!("RY-04")
    }

    pub fn job(&self, _job_id: Uuid) -> Result<Option<Job>> {
        todo!("RY-04")
    }

    pub fn attempts(&self, _job_id: Uuid) -> Result<Vec<Attempt>> {
        todo!("RY-04")
    }

    pub fn attempt(&self, _attempt_id: Uuid) -> Result<Attempt> {
        todo!("RY-04")
    }

    pub fn receipts(&self, _attempt_id: Uuid) -> Result<Vec<Receipt>> {
        todo!("RY-04")
    }

    pub fn cancel_requested_ms(&self, _job_id: Uuid) -> Result<Option<u64>> {
        todo!("RY-04")
    }

    pub fn record_intent(
        &mut self,
        _job_id: Uuid,
        _attempt_id: Uuid,
        _intent: &DispatchIntent,
    ) -> Result<Attempt> {
        todo!("RY-04")
    }

    pub fn confirm_launch(&mut self, _attempt_id: Uuid, _launch: &LaunchFacts) -> Result<Attempt> {
        todo!("RY-04")
    }

    pub fn request_cancel(&mut self, _job_id: Uuid, _now_ms: u64) -> Result<bool> {
        todo!("RY-04")
    }

    pub fn close(
        &mut self,
        _attempt_id: Uuid,
        _now_ms: u64,
        _evidence: &Evidence,
    ) -> Result<Receipt> {
        todo!("RY-04")
    }

    pub fn recover(&mut self, _now_ms: u64) -> Result<Vec<Uuid>> {
        todo!("RY-04")
    }

    pub fn resolve(
        &mut self,
        _attempt_id: Uuid,
        _now_ms: u64,
        _evidence: &Evidence,
    ) -> Result<Receipt> {
        todo!("RY-04")
    }

    pub fn status(&self, _job_id: Uuid) -> Result<JobStatus> {
        todo!("RY-04")
    }

    pub fn held_jobs(&self) -> Result<Vec<Uuid>> {
        todo!("RY-04")
    }

    pub fn tally(&self) -> Result<Tally> {
        todo!("RY-04")
    }

    pub fn check(&self) -> Result<Vec<String>> {
        todo!("RY-04")
    }
}
