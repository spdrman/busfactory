use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::config::Limits;

#[derive(Debug, Default)]
struct Purse {
    limit: Option<f64>,
    resumed: Option<(f64, f64)>,
    spent: f64,
    journeys: Vec<PathBuf>,
}

#[derive(Debug, Default)]
pub struct RunCost(Mutex<Purse>);

impl RunCost {
    pub fn new(limit: Option<f64>) -> Self {
        Self(Mutex::new(Purse {
            limit,
            ..Purse::default()
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Purse> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add(&self, usd: f64) {
        self.lock().spent += usd;
    }

    pub fn add_shift(&self, usd: f64) {
        if usd <= 0.0 {
            return;
        }
        let mut purse = self.lock();
        purse.spent += usd;
        for path in &purse.journeys {
            let file = std::fs::OpenOptions::new().append(true).open(path);
            if let Err(e) = file.and_then(|mut file| file.write_all(format!("{usd}\n").as_bytes()))
            {
                tracing::warn!(
                    "the cost of a journey is not kept in {}: {e}",
                    path.display()
                );
            }
        }
    }

    pub fn keep_in(&self, file: PathBuf) {
        self.lock().journeys.push(file);
    }

    pub fn spent(&self) -> f64 {
        self.lock().spent
    }

    pub fn left(&self) -> Option<f64> {
        let purse = self.lock();
        Some((purse.limit? - purse.spent).max(0.0))
    }

    pub fn allow_only(&self, journey_limit: f64, before: f64) {
        let mut purse = self.lock();
        let limit = purse.spent + (journey_limit - before).max(0.0);
        if purse.limit.is_none_or(|old| limit < old) {
            purse.limit = Some(limit);
            purse.resumed = (before > 0.0).then_some((journey_limit, before));
        }
    }

    pub fn over(&self) -> Option<String> {
        let purse = self.lock();
        let limit = purse.limit.filter(|limit| purse.spent >= *limit)?;
        let spent = purse.spent;
        Some(match purse.resumed {
            Some((limit, before)) => format!(
                "max_cost_usd reached: the limit is ${limit:.2}, ${before:.4} was spent before this run and ${spent:.4} by it"
            ),
            None => format!("max_cost_usd reached: this run cost ${spent:.4} of ${limit:.2}"),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Budgets {
    pub max_turns: u32,
    pub max_tokens_total: u64,
    pub max_cost_usd: f64,
    pub run: Option<Arc<RunCost>>,
}

impl From<&Limits> for Budgets {
    fn from(l: &Limits) -> Self {
        Self {
            max_turns: l.max_turns,
            max_tokens_total: l.max_tokens_total,
            max_cost_usd: l.max_cost_usd,
            run: None,
        }
    }
}

impl Default for Budgets {
    fn default() -> Self {
        (&Limits::default()).into()
    }
}
