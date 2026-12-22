use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::DevqError;
use crate::worker::WorkerInfo;

pub const REPEAT_WARN_MS: u64 = 1_800_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Degraded {
    pub hostname: String,
    pub why: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeEvent {
    Out { hostname: String, reasons: Vec<String> },
    StillOut { hostname: String, reasons: Vec<String> },
    Back { hostname: String },
}

#[derive(Debug, Default)]
pub struct NodeWatch {
    seen: BTreeMap<String, (bool, u64)>,
}

impl NodeWatch {
    pub fn observe(&mut self, _now_ms: u64, _workers: &[WorkerInfo]) -> Vec<NodeEvent> {
        Vec::new()
    }
}

pub fn degraded(_expected: &[String], _workers: &[WorkerInfo]) -> Vec<Degraded> {
    Vec::new()
}

pub fn labels_to_restore(_expected: &[String], _workers: &[WorkerInfo]) -> Vec<String> {
    Vec::new()
}

pub fn guard_without_label(_workers: &[WorkerInfo], _guard_services: &[String]) -> Vec<String> {
    Vec::new()
}

pub fn without_expected(config: &str, _name: &str) -> Result<String, DevqError> {
    Ok(config.to_owned())
}
