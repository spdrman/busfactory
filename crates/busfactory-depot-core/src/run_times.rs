use crate::pin::{guaranteed_start, Holder};
use crate::stats::percentile;

pub const MIN_SAMPLES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunSpread {
    pub p50: f64,
    pub p90: f64,
    pub mean: f64,
    pub count: usize,
}

impl RunSpread {
    pub fn of(samples: &[f64]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        Some(Self {
            p50: percentile(&sorted, 50),
            p90: percentile(&sorted, 90),
            mean: sorted.iter().sum::<f64>() / sorted.len() as f64,
            count: sorted.len(),
        })
    }

    pub fn trusted(&self) -> bool {
        self.count >= MIN_SAMPLES
    }
}

pub fn project_starts(
    capacity: &[u64],
    running: &[Holder],
    queued: &[(Vec<u64>, Option<i64>)],
    now: i64,
) -> Vec<Option<i64>> {
    let mut holders = running.to_vec();
    queued
        .iter()
        .map(|(want, run)| {
            let start = guaranteed_start(capacity, &holders, want, now).map(|s| s.at);
            let end = start.zip(*run).map(|(s, r)| s + r);
            holders.push(Holder {
                want: want.clone(),
                hard_end: end,
                expected_end: end,
            });
            start
        })
        .collect()
}
