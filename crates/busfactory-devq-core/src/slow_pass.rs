use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SlowPass {
    pub duration_ms: u64,
    pub slowest_phase: Option<String>,
    pub slowest_phase_ms: Option<u64>,
    pub lock_ms: u64,
    pub health_ms: u64,
    pub snapshot_ms: u64,
    pub slowest_call: Option<String>,
    pub slowest_call_ms: Option<u64>,
    pub io_pressure_hundredths: Option<u32>,
}

impl SlowPass {
    pub fn detail(&self) -> String {
        String::new()
    }
}
