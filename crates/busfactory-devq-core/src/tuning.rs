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
    pub attempts: usize,
    pub queue_wait: Option<Spread>,
    pub to_running: Option<Spread>,
    pub report_latency: Option<Spread>,
    pub recommendations: Vec<Recommendation>,
    pub warnings: Vec<String>,
    pub effects: Vec<String>,
}

const MIN_GRACE_S: u64 = 300;
const MIN_TIMEOUT_S: u64 = 60;
const FAR_ABOVE: u64 = 10;

fn nearest(sorted: &[f64], q: f64) -> f64 {
    sorted[((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len()) - 1]
}

pub fn spread(samples: &[f64]) -> Option<Spread> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some(Spread {
        p50: nearest(&sorted, 0.50),
        p95: nearest(&sorted, 0.95),
        max: sorted[sorted.len() - 1],
    })
}

fn p99(samples: Vec<f64>) -> Option<f64> {
    let mut sorted = samples;
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    Some(nearest(&sorted, 0.99))
}

fn judge_knob(
    knob: &str,
    current_s: u64,
    recommended_s: u64,
    reason: String,
    evidence: (&[f64], &str),
    out: &mut Tuning,
) {
    if current_s < recommended_s {
        out.warnings.push(format!(
            "{knob} {current_s} s is below the {recommended_s} s the data needs ({reason})"
        ));
    } else if current_s > recommended_s.saturating_mul(FAR_ABOVE) {
        out.warnings.push(format!(
            "{knob} {current_s} s is far above the {recommended_s} s the data needs ({reason})"
        ));
    }
    let (samples, noun) = evidence;
    if !samples.is_empty() {
        let past = |limit: u64| samples.iter().filter(|s| **s > limit as f64).count();
        out.effects.push(format!(
            "{knob}: {} of {} {noun} lasted past the current {current_s} s, {} past the recommended {recommended_s} s",
            past(current_s),
            samples.len(),
            past(recommended_s)
        ));
    }
    out.recommendations.push(Recommendation {
        knob: knob.to_string(),
        current_s,
        recommended_s,
        reason,
    });
}

pub fn tune(attempts: &[AttemptTimes], outages_s: &[f64], knobs: &Knobs) -> Tuning {
    let column = |f: fn(&AttemptTimes) -> Option<f64>| -> Vec<f64> {
        attempts.iter().filter_map(f).collect()
    };
    let mut out = Tuning {
        queue_wait: spread(&column(|a| Some(a.queue_wait_s))),
        to_running: spread(&column(|a| a.to_running_s)),
        report_latency: spread(&column(|a| a.report_latency_s)),
        recommendations: Vec::new(),
        warnings: Vec::new(),
        effects: Vec::new(),
        attempts: attempts.len(),
    };

    let longest = outages_s.iter().copied().fold(0.0, f64::max);
    let grace = ((longest * 1.25).ceil() as u64).max(MIN_GRACE_S);
    judge_knob(
        "report_grace",
        knobs.report_grace_s,
        grace,
        format!("longest outage {longest:.0} s plus a quarter"),
        (outages_s, "outages"),
        &mut out,
    );

    let to_running = column(|a| a.to_running_s);
    if let Some(p) = p99(to_running.clone()) {
        let start = ((p * 1.5).ceil() as u64).max(MIN_TIMEOUT_S);
        judge_knob(
            "start_timeout",
            knobs.start_timeout_s,
            start,
            format!("p99 time to running {p:.0} s, with half as much again"),
            (&to_running, "attempts"),
            &mut out,
        );
    }

    for (profile, current) in &knobs.execution_timeouts_s {
        let runs: Vec<f64> = attempts
            .iter()
            .filter(|a| &a.profile == profile)
            .filter_map(|a| a.run_s)
            .collect();
        if let Some(p) = p99(runs.clone()) {
            let needed = ((p * 1.25).ceil() as u64).max(MIN_TIMEOUT_S);
            judge_knob(
                &format!("execution_timeout {profile}"),
                *current,
                needed,
                format!("p99 run time {p:.0} s, with a quarter more"),
                (&runs, "attempts"),
                &mut out,
            );
        }
    }
    out
}
