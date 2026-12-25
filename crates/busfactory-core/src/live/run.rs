use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::ask::Asked;
use super::host::{CliHost, LiveCap, PermissionMode};
use super::registry::{Caps, Journey, JourneyEvent, Refusal};
use super::slots::Slots;
use crate::route::sched::JourneyState;
use crate::route::{HostError, StopOutcome};

pub trait Link: Send + Sync {
    fn open(
        &self,
        cli: Uuid,
        caps: &[LiveCap],
        asked: mpsc::Sender<Asked>,
    ) -> std::io::Result<PathBuf>;
    fn bind(&self, cli: Uuid, pid: u32);
    fn close(&self, cli: Uuid);
}

#[derive(Clone, Debug)]
pub struct StopRun {
    pub stop: String,
    pub attempt: u32,
    pub prompt: String,
    pub exe: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub caps: Vec<LiveCap>,
    pub account: String,
    pub writes: bool,
}

pub struct Journeys {
    pub grace: Duration,
    pub gate_wait: Duration,
    pub poll: Duration,
    pub other_shifts: AtomicUsize,
}

impl Journeys {
    pub fn new(host: Arc<dyn CliHost>, link: Arc<dyn Link>, slots: Slots, caps: Caps) -> Self {
        let _ = (host, link, slots, caps);
        todo!()
    }

    pub fn begin(&self, journey: Uuid, route: &str, project: &Path) -> Result<(), Refusal> {
        let _ = (journey, route, project);
        todo!()
    }

    pub fn finish(&self, journey: Uuid, state: JourneyState) {
        let _ = (journey, state);
        todo!()
    }

    pub async fn stop(&self, journey: Uuid) {
        let _ = journey;
        todo!()
    }

    pub fn snapshot(&self) -> BTreeMap<Uuid, Journey> {
        todo!()
    }

    pub fn waiting(&self) -> Vec<(Uuid, String, Refusal)> {
        todo!()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JourneyEvent> {
        todo!()
    }

    pub fn answer(&self, cli: Uuid, text: &str) -> bool {
        let _ = (cli, text);
        todo!()
    }

    pub async fn run_stop(
        &self,
        journey: Uuid,
        run: StopRun,
        cancel: &CancellationToken,
    ) -> Result<StopOutcome, HostError> {
        let _ = (journey, run, cancel);
        todo!()
    }
}
