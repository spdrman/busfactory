use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::request::JobRequest;

pub const CLASS_BACKOFF_MS: u64 = 24 * 60 * 60 * 1000;
pub const NODE_BACKOFF_MS: u64 = 60 * 60 * 1000;

pub fn gap(_request: &JobRequest) -> u64 {
    0
}

pub fn fits(_available: u64, _held: u64, _gap: u64) -> bool {
    true
}

pub fn class_of(_request: &JobRequest) -> String {
    String::new()
}

pub fn wait(
    _node: &str,
    _backed_off_until: Option<u64>,
    _available: Option<u64>,
    _held: u64,
    _gap: u64,
) -> Option<String> {
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trip {
    pub class: String,
    pub node: String,
    pub job: String,
    pub why: String,
    pub class_until_ms: u64,
    pub node_until_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Backoff {
    classes: HashMap<String, u64>,
    nodes: HashMap<String, u64>,
}

impl Backoff {
    pub fn apply(&mut self, _trip: &Trip) {}

    pub fn class_held(&self, _class: &str, _now_ms: u64) -> bool {
        false
    }

    pub fn node_until(&self, _node: &str, _now_ms: u64) -> Option<u64> {
        None
    }
}
