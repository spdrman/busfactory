use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;

use crate::{export, Destination, Outcome};

type Pending = Arc<(Mutex<usize>, Condvar)>;

fn count(pending: &Pending) -> MutexGuard<'_, usize> {
    pending.0.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Exporter {
    tx: SyncSender<Value>,
    pending: Pending,
    drop_said: AtomicBool,
    say: Arc<dyn Fn(&str) + Send + Sync>,
}

impl Exporter {
    pub fn start(
        dest: Destination,
        depth: usize,
        say: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = sync_channel::<Value>(depth);
        let pending: Pending = Arc::default();
        let say: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(say);
        let (worker_pending, worker_say) = (pending.clone(), say.clone());
        let started = std::thread::Builder::new()
            .name("otlp-export".to_owned())
            .spawn(move || {
                let mut failing = false;
                for body in rx {
                    match export(Some(&dest), &body) {
                        Outcome::Failed(why) => {
                            if !failing {
                                worker_say(&format!("OTLP export failed, the run goes on: {why}"));
                            }
                            failing = true;
                        }
                        Outcome::Sent | Outcome::Disabled => failing = false,
                    }
                    *count(&worker_pending) -= 1;
                    worker_pending.1.notify_all();
                }
            });
        if let Err(e) = started {
            say(&format!("OTLP export has no thread to run on: {e}"));
        }
        Self {
            tx,
            pending,
            drop_said: AtomicBool::new(false),
            say,
        }
    }

    pub fn send(&self, body: Value) -> bool {
        *count(&self.pending) += 1;
        if self.tx.try_send(body).is_ok() {
            return true;
        }
        *count(&self.pending) -= 1;
        self.pending.1.notify_all();
        if !self.drop_said.swap(true, Ordering::SeqCst) {
            (self.say)("OTLP export is behind, spans are dropped");
        }
        false
    }

    pub fn flush(&self, limit: Duration) -> bool {
        let (waited, _) = self
            .pending
            .1
            .wait_timeout_while(count(&self.pending), limit, |n| *n > 0)
            .unwrap_or_else(PoisonError::into_inner);
        *waited == 0
    }
}
