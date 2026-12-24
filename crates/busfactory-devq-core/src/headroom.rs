use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::request::JobRequest;
use crate::resources::format_bytes;

pub const CLASS_BACKOFF_MS: u64 = 24 * 60 * 60 * 1000;
pub const NODE_BACKOFF_MS: u64 = 60 * 60 * 1000;

pub fn gap(request: &JobRequest) -> u64 {
    request
        .resources
        .memory_bytes
        .saturating_sub(request.reservation().memory_bytes)
}

pub fn fits(available: u64, held: u64, gap: u64) -> bool {
    held.saturating_add(gap) <= available
}

pub fn wait(
    node: &str,
    backed_off_for_ms: Option<u64>,
    available: Option<u64>,
    held: u64,
    gap: u64,
) -> Option<String> {
    if let Some(left) = backed_off_for_ms {
        return Some(format!(
            "{node} takes no overcommit for another {} min after a memory kill",
            left / 60_000 + 1
        ));
    }
    let Some(available) = available else {
        return Some(format!(
            "{node} sends no memory reading, so it takes no overcommitted job (run devq probe there)"
        ));
    };
    (!fits(available, held, gap)).then(|| {
        format!(
            "{node} lacks memory headroom: {} available, {} needed for the overcommitted jobs there and this one",
            format_bytes(available),
            format_bytes(held.saturating_add(gap))
        )
    })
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
    pub fn apply(&mut self, trip: &Trip) {
        let class = self.classes.entry(trip.class.clone()).or_default();
        *class = (*class).max(trip.class_until_ms);
        let node = self.nodes.entry(trip.node.clone()).or_default();
        *node = (*node).max(trip.node_until_ms);
    }

    pub fn class_held(&self, class: &str, now_ms: u64) -> bool {
        self.classes.get(class).is_some_and(|until| *until > now_ms)
    }

    pub fn node_until(&self, node: &str, now_ms: u64) -> Option<u64> {
        self.nodes.get(node).copied().filter(|until| *until > now_ms)
    }
}
