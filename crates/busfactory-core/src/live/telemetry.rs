use serde::Serialize;
use uuid::Uuid;

use super::registry::Journey;
use super::watch::{CliState, Usage};

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct CliTelemetry {
    pub journey: Uuid,
    pub route: String,
    pub cli: Uuid,
    pub stop: String,
    pub attempt: u32,
    pub account: String,
    pub state: CliState,
    pub needs_person: bool,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub in_state_ms: u64,
    pub stop_ms: u64,
    pub usage: Option<Usage>,
    pub stalled: bool,
    pub failure: Option<String>,
}

pub fn needs_person(journey: &Journey) -> bool {
    let _ = journey;
    todo!()
}

pub fn telemetry(id: Uuid, journey: &Journey, now_ms: u64) -> Vec<CliTelemetry> {
    let _ = (id, journey, now_ms);
    todo!()
}
