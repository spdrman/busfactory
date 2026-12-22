use std::path::Path;

use async_trait::async_trait;
use busfactory_devq_core::defaults::PoolDefaults;
use busfactory_devq_core::probe::HostReport;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedStep {
    pub id: String,
    pub host: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub manager: String,
    pub steps: Vec<PlannedStep>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub host: String,
    pub problem: String,
}

#[derive(Debug)]
pub struct Applied {
    pub done: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Debug)]
pub struct Stopped {
    pub step: String,
    pub why: String,
    pub done: Vec<String>,
}

#[async_trait]
pub trait Executor: Send + Sync {
    async fn execute(&self, step: &PlannedStep) -> Result<(), String>;

    fn secrets(&self) -> Vec<String> {
        Vec::new()
    }
}

pub fn plan(_reports: &[HostReport], _defaults: &PoolDefaults) -> Result<Plan, Vec<Question>> {
    Err(Vec::new())
}

pub fn scrub(text: &str, _secrets: &[String]) -> String {
    text.to_owned()
}

pub async fn apply(_plan: &Plan, _state: &Path, _executor: &dyn Executor) -> Result<Applied, Stopped> {
    Err(Stopped { step: String::new(), why: "not built".into(), done: Vec::new() })
}
