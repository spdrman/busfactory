//! A passenger as every client sees it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::bus::{Availability, Platform};
use crate::id::{TicketId, TripId};
use crate::outcome::PassengerOutcome;
use crate::request::PassengerRequest;
use crate::state::PassengerState;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocker {
    Cpu {
        wanted_nano_cpus: u64,
        free_nano_cpus: u64,
    },
    Memory {
        wanted_bytes: u64,
        free_bytes: u64,
    },
    Disk {
        wanted_bytes: u64,
        free_bytes: u64,
    },
    Platform {
        wanted: Platform,
        bus: Platform,
    },
    NotEligible,
    NotReady {
        availability: Availability,
    },
    Capability {
        missing: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusFit {
    pub bus: String,
    pub blockers: Vec<Blocker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remarks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<BusScore>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusScore {
    pub room_permille: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io_pct: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_pct: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_busy_pct: Option<u32>,
    pub total_permille: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Placement {
    pub queue_position: Option<u32>,
    pub buses: Vec<BusFit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TripStatus {
    pub id: TripId,
    /// 1 for the first trip.
    pub number: u32,
    pub state: PassengerState,
    pub bus_id: Option<String>,
    pub created_at_ms: u64,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub outcome: Option<PassengerOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_anon_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_usec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freed_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leftover_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_start: Option<crate::report::KeepStart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_borrower_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PassengerStatus {
    pub id: TicketId,
    /// The state of `trip`, the latest one.
    pub state: PassengerState,
    /// Why it is where it is, in words, e.g. why it is still pending.
    pub reason: Option<String>,
    pub trip: TripStatus,
    pub request: PassengerRequest,
    pub principal: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<crate::estimates::Estimate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl PassengerStatus {
    pub fn queue_name(&self) -> &str {
        self.queue.as_deref().unwrap_or("default")
    }

    pub fn queue_number(&self) -> Option<u32> {
        self.placement
            .as_ref()
            .and_then(|p| p.queue_position)
            .or_else(|| {
                self.reason
                    .as_deref()
                    .and_then(queue_prefix)
                    .map(|(number, _)| number)
            })
    }

    pub fn wait_reason(&self) -> Option<String> {
        self.reason.as_deref().map(|reason| {
            let mut text = reason.to_owned();
            if let Some((_, span)) = queue_prefix(reason) {
                text.replace_range(span, "");
            }
            text
        })
    }

    pub fn waits_on_cache_key(&self) -> bool {
        self.request.cache_key.is_some()
            && self
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("waits for passenger ") && r.contains(" on cache key "))
    }
}

fn queue_prefix(reason: &str) -> Option<(u32, std::ops::Range<usize>)> {
    reason.match_indices("number ").find_map(|(at, _)| {
        let rest = &reason[at + "number ".len()..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let tail = rest[digits..].strip_prefix(" in the queue, ")?;
        Some((rest[..digits].parse().ok()?, at..reason.len() - tail.len()))
    })
}
