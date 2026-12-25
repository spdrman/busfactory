use std::collections::{HashMap, VecDeque};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::resources::ResourceRequest;
use crate::TicketId;

pub const MEASURE_WINDOW_MS: u64 = 15 * 60_000;
const MAX_SAMPLES: usize = 2_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SeatHolder {
    pub id: TicketId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
    pub reserved: ResourceRequest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MeasuredUse {
    pub window_seconds: u64,
    pub samples: u32,
    pub cpu_busy_p95_pct: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusSeats {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holders: Vec<SeatHolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<MeasuredUse>,
}

#[derive(Debug, Default)]
pub struct LoadHistory {
    busy: HashMap<String, VecDeque<(u64, u32)>>,
}

impl LoadHistory {
    pub fn record(&mut self, bus: &str, now_ms: u64, busy_pct: u32) {
        let samples = self.busy.entry(bus.to_string()).or_default();
        samples.push_back((now_ms, busy_pct));
        while samples.len() > MAX_SAMPLES
            || samples
                .front()
                .is_some_and(|(at, _)| now_ms.saturating_sub(*at) > MEASURE_WINDOW_MS)
        {
            samples.pop_front();
        }
    }

    pub fn measured(&self, bus: &str, now_ms: u64) -> Option<MeasuredUse> {
        let mut inside: Vec<u32> = self
            .busy
            .get(bus)?
            .iter()
            .filter(|(at, _)| now_ms.saturating_sub(*at) <= MEASURE_WINDOW_MS)
            .map(|(_, busy)| *busy)
            .collect();
        inside.sort_unstable();
        let rank = (inside.len() * 95).div_ceil(100).max(1);
        Some(MeasuredUse {
            window_seconds: MEASURE_WINDOW_MS / 1000,
            samples: u32::try_from(inside.len()).ok()?,
            cpu_busy_p95_pct: *inside.get(rank - 1)?,
        })
    }
}
