use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::passenger::TripStatus;
use crate::seat_reservations::SeatReservationSample;
use crate::PassengerRequest;

pub const OVER_FACTOR: u64 = 2;
pub const DEFAULT_WARN_PERCENT: u32 = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Estimate {
    pub asked_memory_bytes: u64,
    pub asked_cpu_millicores: u64,
    pub peak_anon_bytes: Option<u64>,
    pub peak_memory_bytes: Option<u64>,
    pub used_cpu_millicores: Option<u64>,
    pub suggested_memory_bytes: Option<u64>,
    pub samples: u32,
    pub over_asked: bool,
}

impl Estimate {
    pub fn of(
        _request: &PassengerRequest,
        _trip: &TripStatus,
        _class_peaks: &[u64],
    ) -> Option<Self> {
        None
    }

    pub fn line(&self) -> String {
        String::new()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstimateSample {
    pub class: Option<String>,
    pub submitter: Option<String>,
    pub asked_cpu_millicores: u64,
    pub seat: SeatReservationSample,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EstimateRow {
    pub profile: Option<String>,
    pub class: Option<String>,
    pub submitter: Option<String>,
    pub n: u32,
    pub over_asked: u32,
    pub asked_memory_bytes: u64,
    pub peak_anon_p95_bytes: Option<u64>,
    pub suggested_memory_bytes: Option<u64>,
    pub asked_cpu_millicores: u64,
    pub used_cpu_p50_millicores: Option<u64>,
    pub used_cpu_p95_millicores: Option<u64>,
    pub excess_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EstimatesReport {
    pub days: u32,
    pub observed_at_ms: u64,
    pub passengers: u32,
    pub judged: u32,
    pub over_asked: u32,
    pub over_asked_percent: u32,
    pub warn_percent: u32,
    pub rows: Vec<EstimateRow>,
    pub worst: Vec<EstimateRow>,
}

pub fn summarize(
    _samples: &[EstimateSample],
    days: u32,
    observed_at_ms: u64,
    warn_percent: u32,
) -> EstimatesReport {
    EstimatesReport {
        days,
        observed_at_ms,
        warn_percent,
        ..EstimatesReport::default()
    }
}

impl EstimatesReport {
    pub fn render(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn warning(&self) -> Option<String> {
        None
    }
}
