use std::path::Path;

use uuid::Uuid;

use crate::error::Result;
use crate::model::{
    Admitted, Event, Fairness, HostView, Limits, ProbeResult, Status, Submission, Tick,
};

pub struct Ledger {
    generation: u64,
}

impl Ledger {
    pub fn open(_path: &Path) -> Result<Self> {
        todo!()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn current_generation(&self) -> Result<u64> {
        todo!()
    }

    pub fn claim_generation(&mut self, _now: Tick) -> Result<u64> {
        todo!()
    }

    pub fn fairness(&self) -> Result<Fairness> {
        todo!()
    }

    pub fn set_fairness(&mut self, _fairness: &Fairness) -> Result<()> {
        todo!()
    }

    pub fn record_probe(&mut self, _alias: &str, _result: &ProbeResult, _now: Tick) -> Result<()> {
        todo!()
    }

    pub fn set_limits(&mut self, _alias: &str, _limits: &Limits, _now: Tick) -> Result<()> {
        todo!()
    }

    pub fn submit(&mut self, _submission: &Submission, _now: Tick) -> Result<Status> {
        todo!()
    }

    pub fn admit(&mut self, _now: Tick) -> Result<Vec<Admitted>> {
        todo!()
    }

    pub fn status(&self, _job_id: Uuid, _attempt: u32, _now: Tick) -> Result<Status> {
        todo!()
    }

    pub fn release(&mut self, _reservation_id: &str, _now: Tick) -> Result<bool> {
        todo!()
    }

    pub fn cancel(&mut self, _job_id: Uuid, _attempt: u32, _now: Tick) -> Result<()> {
        todo!()
    }

    pub fn hosts(&self, _now: Tick) -> Result<Vec<HostView>> {
        todo!()
    }

    pub fn events(&self) -> Result<Vec<Event>> {
        todo!()
    }

    pub fn check(&self) -> Result<Vec<String>> {
        todo!()
    }

    pub fn active(&self) -> Result<Vec<Admitted>> {
        todo!()
    }
}
