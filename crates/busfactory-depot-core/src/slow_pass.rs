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
    pub observation_ms: u64,
    pub slowest_call: Option<String>,
    pub slowest_call_ms: Option<u64>,
    pub io_pressure_hundredths: Option<u32>,
    pub driver: Option<String>,
    pub backend_calls: u64,
}

impl SlowPass {
    pub fn detail(&self) -> String {
        let mut parts = Vec::new();
        if let (Some(phase), Some(ms)) = (&self.slowest_phase, self.slowest_phase_ms) {
            parts.push(format!("the slowest phase was {phase} ({ms} ms)"));
        }
        parts.push(format!(
            "tick lock {} ms, health {} ms, luggage {} ms",
            self.lock_ms, self.health_ms, self.observation_ms
        ));
        if let (Some(call), Some(ms)) = (&self.slowest_call, self.slowest_call_ms) {
            parts.push(format!("slowest call {call} ({ms} ms)"));
        }
        if let Some(driver) = &self.driver {
            parts.push(format!(
                "{} calls to the {driver} driver",
                self.backend_calls
            ));
        }
        if let Some(hundredths) = self.io_pressure_hundredths {
            parts.push(format!("io pressure {:.1}%", f64::from(hundredths) / 100.0));
        }
        parts.join("; ")
    }
}
