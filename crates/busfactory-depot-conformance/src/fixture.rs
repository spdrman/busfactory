use std::sync::Arc;

use async_trait::async_trait;
use busfactory_depot_core::driver::{Driver, DriverError};
use busfactory_depot_core::report::{FinalReport, LogStream};

use crate::chaos::Chaos;

#[derive(Debug)]
pub enum Failure {
    Skipped(&'static str),
    Broke(String),
}

impl From<&'static str> for Failure {
    fn from(reason: &'static str) -> Self {
        Self::Skipped(reason)
    }
}

impl From<DriverError> for Failure {
    fn from(e: DriverError) -> Self {
        Self::Broke(format!("the driver answered {:?}: {}", e.kind, e.message))
    }
}

pub type Verdict = Result<(), Failure>;

pub type Staged<T> = Result<T, &'static str>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Exit(i32),
    Signal(i32),
}

#[async_trait]
pub trait Fixture: Send + Sync {
    fn chaos(&self) -> Arc<Chaos>;
    async fn started(&self, name: &str) -> Staged<()>;
    async fn restricted(&self) -> Staged<Arc<dyn Driver>>;
    async fn rebuild(&self) -> Staged<()>;
    async fn second_instance(&self) -> Staged<Arc<dyn Driver>>;
    async fn finish(&self, name: &str, ending: Ending) -> Staged<()>;
    async fn produce(&self, name: &str, files: &[(&str, &[u8])], unmatched: &[&str]) -> Staged<()>;
    async fn emit(&self, name: &str, lines: &[(LogStream, String)]) -> Staged<()>;
    async fn report(&self, name: &str) -> Staged<Option<FinalReport>>;
    async fn lose_next_answer(&self) -> Staged<()>;
    async fn side_effects_of(&self, name: &str) -> Staged<usize>;
    async fn plant_foreign(&self) -> Staged<String>;
    async fn survives(&self, name: &str) -> Staged<bool>;
    async fn is_running(&self, name: &str) -> Staged<bool>;
    async fn wedge_stop(&self, name: &str, wedged: bool) -> Staged<()>;
    async fn pass_time(&self, ms: u64) -> Staged<()>;
    async fn lose_bus(&self, bus: &str, lost: bool) -> Staged<()>;
    async fn residue(&self) -> Staged<Vec<String>>;
    async fn records(&self) -> Staged<String>;
    async fn fill_spool(&self, full: bool) -> Staged<()>;
}
