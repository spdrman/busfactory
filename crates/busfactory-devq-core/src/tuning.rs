use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttemptTimes {
    pub profile: String,
    pub queue_wait_s: f64,
    pub to_running_s: Option<f64>,
    pub run_s: Option<f64>,
    pub execution_timeout_s: u64,
    pub report_latency_s: Option<f64>,
    pub timed_out: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spread {
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Knobs {
    pub report_grace_s: u64,
    pub start_timeout_s: u64,
    pub queue_timeout_s: u64,
    pub execution_timeouts_s: Vec<(String, u64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    pub knob: String,
    pub current_s: u64,
    pub recommended_s: u64,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tuning {
    pub queue_wait: Option<Spread>,
    pub to_running: Option<Spread>,
    pub report_latency: Option<Spread>,
    pub recommendations: Vec<Recommendation>,
    pub warnings: Vec<String>,
}

pub fn spread(samples: &[f64]) -> Option<Spread> {
    let _ = samples;
    todo!()
}

pub fn tune(attempts: &[AttemptTimes], outages_s: &[f64], knobs: &Knobs) -> Tuning {
    let _ = (attempts, outages_s, knobs);
    todo!()
}
