use std::collections::{BTreeMap, BTreeSet};

use busfactory_rigyard_journal::schema::Priority;
use uuid::Uuid;

use crate::model::{Fairness, Limits, Probe, Reason, Refusal, Request, Tick, Who};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub reservation_id: String,
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub slots: u32,
    pub gpus: u32,
    pub devices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostState {
    pub id: String,
    pub aliases: BTreeSet<String>,
    pub probe: Option<Probe>,
    pub failure: Option<(Tick, String)>,
    pub limits: Limits,
    pub held: Vec<Held>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub job_id: Uuid,
    pub attempt: u32,
    pub seq: u64,
    pub who: Who,
    pub priority: Priority,
    pub request: Request,
    pub enqueued: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct World {
    pub fairness: Fairness,
    pub hosts: Vec<HostState>,
    pub unresolved: BTreeMap<String, Option<(Tick, String)>>,
    pub waiting: Vec<Waiting>,
    pub usage: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub host_id: String,
    pub limit_in_force: u32,
    pub running_before: u32,
    pub nano_cpus_before: u64,
    pub allowed_nano_cpus: u64,
    pub memory_before: u64,
    pub allowed_memory: u64,
    pub gpus_before: u32,
    pub gpus_have: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Admit(Grant),
    Wait(Reason),
    Refuse(Vec<Refusal>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub job_id: Uuid,
    pub attempt: u32,
    pub decision: Decision,
}

pub fn plan(_world: &World, _now: Tick) -> Vec<Verdict> {
    todo!()
}
