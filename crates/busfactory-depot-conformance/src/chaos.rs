use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot_core::driver::{
    Capabilities, Driver, DriverError, DriverErrorKind, FleetObservation, Health, Launch, Leftover,
    LogPage, Observation,
};
use busfactory_depot_core::report::{FinalReport, LogChunk};
use busfactory_depot_core::BusInfo;
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    BeforeCreate,
    AfterCreate,
    Logs,
    BeforeRemove,
    AfterRemove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    Created(String),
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
    slow: Option<Duration>,
    slow_answer: Option<Duration>,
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

    pub fn slow(&self, by: Option<Duration>) {
        self.lock().slow = by;
    }

    pub fn slow_answer(&self, by: Option<Duration>) {
        self.lock().slow_answer = by;
    }

    async fn lag(&self) {
        let by = self.lock().slow;
        if let Some(by) = by {
            tokio::time::sleep(by).await;
        }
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

    pub fn set_down(&self, down: bool) {
        self.lock().down = down;
    }

    pub fn lose_next_create(&self) {
        self.lock().lose_next_create = true;
    }

    pub fn set_stale(&self, stale: bool) {
        self.lock().stale = stale;
    }

    pub fn hang_at(&self, point: Option<Point>) {
        self.lock().hang = point;
    }

    pub async fn hung(&self) {
        self.hung.notified().await;
    }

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

    pub fn creates_of(&self, name: &str) -> usize {
        let made = Call::Created(name.into());
        self.lock().journal.iter().filter(|c| **c == made).count()
    }

    pub fn journal(&self) -> Vec<Call> {
        self.lock().journal.clone()
    }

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

    fn readings(&self) -> Health {
        self.inner.readings()
    }

    fn take_slowest_call(&self) -> Option<(String, u64)> {
        self.inner.take_slowest_call()
    }

    async fn health(&self) -> Result<String, DriverError> {
        self.lag().await;
        self.reach()?;
        self.inner.health().await
    }

    async fn buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        self.lag().await;
        self.reach()?;
        self.inner.buses().await
    }

    async fn fleet(&self) -> Result<FleetObservation, DriverError> {
        self.lag().await;
        self.reach()?;
        let mut seen = self.inner.fleet().await?;
        seen.services = seen.services.into_iter().map(|o| self.look(o)).collect();
        Ok(seen)
    }

    async fn launch(&self, spec: &Launch) -> Result<(), DriverError> {
        self.lag().await;
        self.reach()?;
        self.reached(Point::BeforeCreate).await;
        self.inner.launch(spec).await?;
        self.lock().journal.push(Call::Created(spec.name()));
        let late = self.lock().slow_answer;
        if let Some(late) = late {
            tokio::time::sleep(late).await;
        }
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
        self.lag().await;
        self.reach()?;
        Ok(self.inner.inspect(name).await?.map(|o| self.look(o)))
    }

    async fn list_owned(&self) -> Result<Vec<Observation>, DriverError> {
        self.lag().await;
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
        self.lag().await;
        self.reach()?;
        self.reached(Point::Logs).await;
        self.inner.output(name, after_seq, max_bytes).await
    }

    async fn tail(&self, name: &str, lines: u32) -> Result<Vec<LogChunk>, DriverError> {
        self.lag().await;
        self.reach()?;
        self.inner.tail(name, lines).await
    }

    async fn collect(&self, name: &str) -> Result<Option<FinalReport>, DriverError> {
        self.lag().await;
        self.reach()?;
        self.inner.collect(name).await
    }

    async fn sweep(&self) -> Result<Vec<Leftover>, DriverError> {
        self.lag().await;
        self.reach()?;
        self.inner.sweep().await
    }

    async fn reap(&self, leftover: &Leftover) -> Result<(), DriverError> {
        self.lag().await;
        self.reach()?;
        self.inner.reap(leftover).await
    }

    async fn stop(&self, name: &str) -> Result<(), DriverError> {
        self.lag().await;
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
