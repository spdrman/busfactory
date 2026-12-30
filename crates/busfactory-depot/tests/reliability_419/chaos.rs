//! A [`Driver`] that breaks on request, around the fake fleet or a real one: the manager goes
//! away, an answer to `create` gets lost, status stops moving, one removal keeps failing, or a call
//! never returns, which is how a test kills the coordinator at that exact point. It also keeps a journal of every
//! call that could change the fleet, which is what the duplicate and foreign-deletion checks read.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use busfactory_depot_core::driver::{
    Capabilities, Driver, DriverError, DriverErrorKind, FleetObservation, Launch, LogPage,
    Observation,
};
use busfactory_depot_core::report::LogChunk;
use busfactory_depot_core::BusInfo;
use tokio::sync::Notify;

/// Where a call can be made to hang for good.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    BeforeCreate,
    AfterCreate,
    /// Reading output, which is the first thing collection asks the fleet for.
    Logs,
    BeforeRemove,
    AfterRemove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// A `create` that reached the fleet and made a service, whether or not the caller heard so.
    Created(String),
    /// A `remove` that was passed on.
    Removed(String),
}

#[derive(Default)]
struct State {
    down: bool,
    lose_next_create: bool,
    stale: bool,
    seen: BTreeMap<String, Observation>,
    journal: Vec<Call>,
    hang: Option<Point>,
    stuck: Option<String>,
}

pub struct Chaos {
    inner: Arc<dyn Driver>,
    state: Mutex<State>,
    hung: Notify,
}

impl Chaos {
    pub fn new(inner: Arc<dyn Driver>) -> Self {
        Self {
            inner,
            state: Mutex::default(),
            hung: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn reach(&self) -> Result<(), DriverError> {
        if self.lock().down {
            return Err(DriverError::new(
                DriverErrorKind::Unavailable,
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

    /// The next call that gets to `point` never returns. `None` clears it.
    pub fn hang_at(&self, point: Option<Point>) {
        self.lock().hang = point;
    }

    /// Returns once a call is hanging.
    pub async fn hung(&self) {
        self.hung.notified().await;
    }

    /// Removing this service fails, and keeps failing, until told otherwise.
    pub fn refuse_removal_of(&self, name: Option<String>) {
        self.lock().stuck = name;
    }

    async fn reached(&self, point: Point) {
        let here = self.lock().hang == Some(point);
        if here {
            self.hung.notify_one();
            std::future::pending::<()>().await;
        }
    }

    /// How often a service of this name was made.
    pub fn creates_of(&self, name: &str) -> usize {
        let made = Call::Created(name.into());
        self.lock().journal.iter().filter(|c| **c == made).count()
    }

    pub fn journal(&self) -> Vec<Call> {
        self.lock().journal.clone()
    }

    /// The observation to hand out: the old one while stale, else this one, remembered.
    fn look(&self, now: Observation) -> Observation {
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
impl Driver for Chaos {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    async fn health(&self) -> Result<String, DriverError> {
        self.reach()?;
        self.inner.health().await
    }

    async fn buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        self.reach()?;
        self.inner.buses().await
    }

    async fn fleet(&self) -> Result<FleetObservation, DriverError> {
        self.reach()?;
        let mut seen = self.inner.fleet().await?;
        seen.services = seen.services.into_iter().map(|o| self.look(o)).collect();
        Ok(seen)
    }

    async fn launch(&self, spec: &Launch) -> Result<(), DriverError> {
        self.reach()?;
        self.reached(Point::BeforeCreate).await;
        self.inner.launch(spec).await?;
        self.lock().journal.push(Call::Created(spec.name()));
        self.reached(Point::AfterCreate).await;
        let mut state = self.lock();
        if std::mem::take(&mut state.lose_next_create) {
            return Err(DriverError::new(
                DriverErrorKind::Ambiguous,
                "chaos: the answer to create was lost",
            ));
        }
        Ok(())
    }

    async fn inspect(&self, name: &str) -> Result<Option<Observation>, DriverError> {
        self.reach()?;
        Ok(self.inner.inspect(name).await?.map(|o| self.look(o)))
    }

    async fn list_owned(&self) -> Result<Vec<Observation>, DriverError> {
        self.reach()?;
        let now = self.inner.list_owned().await?;
        Ok(now.into_iter().map(|o| self.look(o)).collect())
    }

    async fn output(
        &self,
        name: &str,
        after_seq: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DriverError> {
        self.reach()?;
        self.reached(Point::Logs).await;
        self.inner.output(name, after_seq, max_bytes).await
    }

    async fn tail(&self, name: &str, lines: u32) -> Result<Vec<LogChunk>, DriverError> {
        self.reach()?;
        self.inner.tail(name, lines).await
    }

    async fn stop(&self, name: &str) -> Result<(), DriverError> {
        self.reach()?;
        self.reached(Point::BeforeRemove).await;
        if self.lock().stuck.as_deref() == Some(name) {
            return Err(DriverError::new(
                DriverErrorKind::Ambiguous,
                "chaos: the removal did not go through",
            ));
        }
        self.lock().journal.push(Call::Removed(name.into()));
        self.inner.stop(name).await?;
        self.reached(Point::AfterRemove).await;
        Ok(())
    }
}
