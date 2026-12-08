//! A [`Backend`] that breaks on request, around the fake pool or a real one: the manager goes
//! away, an answer to `create` gets lost, or status stops moving. It also keeps a journal of every
//! call that could change the pool, which is what the duplicate and foreign-deletion checks read.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use aibus_devq_core::backend::{
    Backend, BackendError, BackendErrorKind, ServiceObservation, ServiceSpec,
};
use aibus_devq_core::report::LogChunk;
use aibus_devq_core::WorkerInfo;
use async_trait::async_trait;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// A `create` that reached the pool and made a service, whether or not the caller heard so.
    Created(String),
    /// A `remove` that was passed on.
    Removed(String),
}

#[derive(Default)]
struct State {
    down: bool,
    lose_next_create: bool,
    stale: bool,
    seen: BTreeMap<String, ServiceObservation>,
    journal: Vec<Call>,
}

pub struct Chaos {
    inner: Arc<dyn Backend>,
    state: Mutex<State>,
}

impl Chaos {
    pub fn new(inner: Arc<dyn Backend>) -> Self {
        Self {
            inner,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn reach(&self) -> Result<(), BackendError> {
        if self.lock().down {
            return Err(BackendError::new(
                BackendErrorKind::Unavailable,
                "chaos: the manager is down",
            ));
        }
        Ok(())
    }

    /// A manager outage: every call fails and nothing is passed on.
    pub fn set_down(&self, down: bool) {
        self.lock().down = down;
    }

    /// The next `create` happens, and the caller is told it may not have.
    pub fn lose_next_create(&self) {
        self.lock().lose_next_create = true;
    }

    /// While stale, a service already looked at keeps reading as it did.
    pub fn set_stale(&self, stale: bool) {
        self.lock().stale = stale;
    }

    pub fn journal(&self) -> Vec<Call> {
        self.lock().journal.clone()
    }

    /// The observation to hand out: the old one while stale, else this one, remembered.
    fn look(&self, now: ServiceObservation) -> ServiceObservation {
        let mut state = self.lock();
        if state.stale {
            if let Some(old) = state.seen.get(&now.name) {
                return old.clone();
            }
        }
        state.seen.insert(now.name.clone(), now.clone());
        now
    }
}

#[async_trait]
impl Backend for Chaos {
    async fn health(&self) -> Result<String, BackendError> {
        self.reach()?;
        self.inner.health().await
    }

    async fn workers(&self) -> Result<Vec<WorkerInfo>, BackendError> {
        self.reach()?;
        self.inner.workers().await
    }

    async fn create(&self, spec: &ServiceSpec) -> Result<(), BackendError> {
        self.reach()?;
        self.inner.create(spec).await?;
        let mut state = self.lock();
        state.journal.push(Call::Created(spec.name()));
        if std::mem::take(&mut state.lose_next_create) {
            return Err(BackendError::new(
                BackendErrorKind::Ambiguous,
                "chaos: the answer to create was lost",
            ));
        }
        Ok(())
    }

    async fn inspect(&self, name: &str) -> Result<Option<ServiceObservation>, BackendError> {
        self.reach()?;
        Ok(self.inner.inspect(name).await?.map(|o| self.look(o)))
    }

    async fn list_owned(&self) -> Result<Vec<ServiceObservation>, BackendError> {
        self.reach()?;
        let now = self.inner.list_owned().await?;
        Ok(now.into_iter().map(|o| self.look(o)).collect())
    }

    async fn logs(&self, name: &str, max_bytes: u32) -> Result<Vec<LogChunk>, BackendError> {
        self.reach()?;
        self.inner.logs(name, max_bytes).await
    }

    async fn remove(&self, name: &str) -> Result<(), BackendError> {
        self.reach()?;
        self.lock().journal.push(Call::Removed(name.into()));
        self.inner.remove(name).await
    }
}
