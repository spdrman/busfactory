use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

#[derive(Default)]
pub struct PassWaits {
    open: usize,
    since: Option<std::time::Instant>,
    total: Duration,
}

impl PassWaits {
    pub fn total(&self) -> Duration {
        self.total + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

tokio::task_local! {
    pub static PASS_WAITS: Arc<Mutex<PassWaits>>;
}

pub struct Waiting(Option<Arc<Mutex<PassWaits>>>);

impl Waiting {
    pub fn start() -> Self {
        let waits = PASS_WAITS.try_with(Arc::clone).ok();
        if let Some(waits) = &waits {
            let mut waits = waits.lock().unwrap_or_else(PoisonError::into_inner);
            waits.open += 1;
            waits.since.get_or_insert_with(std::time::Instant::now);
        }
        Self(waits)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(waits) = &self.0 {
            let mut waits = waits.lock().unwrap_or_else(PoisonError::into_inner);
            waits.open -= 1;
            if waits.open == 0 {
                if let Some(since) = waits.since.take() {
                    waits.total += since.elapsed();
                }
            }
        }
    }
}
