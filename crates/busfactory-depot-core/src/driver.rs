use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::bus::{BusInfo, Platform};
use crate::id::{TicketId, TripId};
use crate::report::{FinalReport, LogChunk, PassengerManifest};
use crate::resources::ResourceRequest;
use crate::state::PassengerState;

pub const CONTRACT: u32 = 1;
pub const LABEL_MANAGED: &str = "depot.managed";
pub const LABEL_FLEET: &str = "depot.fleet";
pub const LABEL_PASSENGER: &str = "depot.passenger";
pub const LABEL_TRIP: &str = "depot.trip";
pub const GPU_RESOURCE: &str = "NVIDIA-GPU";

pub fn looks_like_another_coordinator<'a>(
    label_keys: impl IntoIterator<Item = &'a str>,
    secret_targets: impl IntoIterator<Item = &'a str>,
) -> bool {
    label_keys
        .into_iter()
        .any(|key| key.ends_with(".managed") && key != LABEL_MANAGED)
        && secret_targets
            .into_iter()
            .any(|target| target.ends_with("-token"))
}

pub const MAX_FLEET_NAME: usize = 19;
pub const MAX_TRIPS: u32 = 50;

pub fn service_name(fleet: &str, passenger: TicketId, trip_number: u32) -> String {
    format!("depot-{fleet}-{}-a{trip_number}", passenger.0.simple())
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretMount {
    pub secret: String,
    pub target: String,
    #[serde(skip)]
    pub data: Option<String>,
}

impl std::fmt::Debug for SecretMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretMount({} -> {})", self.secret, self.target)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub fleet: String,
    pub ticket_id: TicketId,
    pub trip_id: TripId,
    pub trip_number: u32,
    pub image: String,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub resources: ResourceRequest,
    pub reserve_memory_bytes: Option<u64>,
    pub pids_limit: u32,
    pub platform: Platform,
    pub bus: Option<String>,
    pub secrets: Vec<SecretMount>,
    pub gpus: u32,
    #[serde(default)]
    pub caches: Vec<crate::cache::CacheMount>,
    pub binds: Vec<(String, String)>,
    #[serde(default)]
    pub manifest: Option<PassengerManifest>,
    #[serde(default)]
    pub blobs: Option<PathBuf>,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    #[serde(default)]
    pub sidecars: bool,
    #[serde(default)]
    pub nested_engine: bool,
    #[serde(default)]
    pub quiet_host: bool,
}

impl Launch {
    pub fn seat_reservation(&self) -> ResourceRequest {
        ResourceRequest {
            nano_cpus: self.resources.nano_cpus,
            memory_bytes: self
                .reserve_memory_bytes
                .unwrap_or(self.resources.memory_bytes),
        }
    }

    pub fn name(&self) -> String {
        service_name(&self.fleet, self.ticket_id, self.trip_number)
    }

    pub fn labels(&self) -> BTreeMap<String, String> {
        [
            (LABEL_MANAGED, "true".to_string()),
            (LABEL_FLEET, self.fleet.clone()),
            (LABEL_PASSENGER, self.ticket_id.to_string()),
            (LABEL_TRIP, self.trip_id.to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingReason {
    InsufficientResources,
    NoSuitableBus,
    ImagePull,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum TaskState {
    Pending(PendingReason),
    Starting,
    Running,
    Complete,
    Failed,
    Rejected,
    Shutdown,
    Orphaned,
    Unknown,
}

impl TaskState {
    pub fn passenger_state(self) -> PassengerState {
        match self {
            Self::Pending(PendingReason::InsufficientResources | PendingReason::NoSuitableBus) => {
                PassengerState::PendingCapacity
            }
            Self::Pending(PendingReason::ImagePull | PendingReason::Other) | Self::Starting => {
                PassengerState::Starting
            }
            Self::Running => PassengerState::Running,
            Self::Complete | Self::Failed => PassengerState::Collecting,
            Self::Rejected => PassengerState::InfrastructureFailed,
            Self::Shutdown | Self::Orphaned | Self::Unknown => PassengerState::OutcomeUnknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FleetObservation {
    pub buses: Vec<BusInfo>,
    pub services: Vec<Observation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub name: String,
    pub labels: BTreeMap<String, String>,
    pub task: TaskState,
    pub bus_id: Option<String>,
    pub exit_code: Option<i32>,
    pub message: Option<String>,
    pub oom_killed: Option<bool>,
    #[serde(default)]
    pub gpus: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pull {
    Pulling,
    Pulled,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leftover {
    pub service: String,
    pub bus: String,
    pub container: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverErrorKind {
    Unavailable,
    AlreadyExists,
    NotOwned,
    Rejected,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    Retryable,
    Fatal,
    UnknownOutcome,
    Adopt,
}

impl DriverErrorKind {
    pub fn class(self) -> ErrorClass {
        match self {
            Self::Unavailable => ErrorClass::Retryable,
            Self::Rejected | Self::NotOwned => ErrorClass::Fatal,
            Self::Ambiguous => ErrorClass::UnknownOutcome,
            Self::AlreadyExists => ErrorClass::Adopt,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DriverError {
    pub kind: DriverErrorKind,
    pub message: String,
}

impl DriverError {
    pub fn new(kind: DriverErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Runner,
    Driver,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub name: &'static str,
    pub contract: u32,
    pub stop_grace_ms: u64,
    pub delivery: Delivery,
    pub own_queue: bool,
    pub bus_gate: bool,
    pub reports_reservations: bool,
    pub gpus: bool,
    pub sidecars: bool,
    pub volumes: bool,
    pub secret_files: bool,
    pub hard_limits: bool,
    pub nested_engine: bool,
    pub quiet_host: bool,
    pub outlives_driver: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub gpus: bool,
    pub volumes: bool,
    pub secret_files: bool,
    pub sidecars: bool,
    pub nested_engine: bool,
    pub quiet_host: bool,
}

impl Needs {
    pub fn of(launch: &Launch) -> Self {
        Self {
            gpus: launch.gpus > 0,
            volumes: !launch.caches.is_empty(),
            secret_files: !launch.secrets.is_empty(),
            sidecars: launch.sidecars,
            nested_engine: launch.nested_engine,
            quiet_host: launch.quiet_host,
        }
    }
}

impl Capabilities {
    pub fn lacks(&self, needs: Needs) -> Option<&'static str> {
        [
            (needs.gpus, self.gpus, "gpus"),
            (needs.volumes, self.volumes, "volumes"),
            (needs.secret_files, self.secret_files, "secret_files"),
            (needs.sidecars, self.sidecars, "sidecars"),
            (needs.nested_engine, self.nested_engine, "nested_engine"),
            (needs.quiet_host, self.quiet_host, "quiet_host"),
        ]
        .into_iter()
        .find_map(|(needed, declared, name)| (needed && !declared).then_some(name))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Health {
    pub calls: u64,
    pub slowest_call: Option<(String, u64)>,
    pub stale_reads: Vec<(String, u64)>,
    pub not_yet_listed: HashSet<String>,
    pub placement_wait: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogPage {
    pub chunks: Vec<LogChunk>,
    pub truncated: bool,
}

#[async_trait]
pub trait Driver: Send + Sync {
    fn capabilities(&self) -> Capabilities;

    async fn health(&self) -> Result<String, DriverError>;

    fn readings(&self) -> Health {
        Health::default()
    }

    fn take_slowest_call(&self) -> Option<(String, u64)> {
        None
    }

    async fn buses(&self) -> Result<Vec<BusInfo>, DriverError>;

    async fn other_coordinator_services(&self) -> Result<Vec<String>, DriverError> {
        Ok(Vec::new())
    }

    async fn fleet(&self) -> Result<FleetObservation, DriverError>;

    async fn launch(&self, launch: &Launch) -> Result<(), DriverError>;

    async fn inspect(&self, name: &str) -> Result<Option<Observation>, DriverError>;

    async fn list_owned(&self) -> Result<Vec<Observation>, DriverError>;

    async fn output(
        &self,
        name: &str,
        after_seq: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DriverError>;

    async fn tail(&self, _name: &str, _lines: u32) -> Result<Vec<LogChunk>, DriverError> {
        Ok(Vec::new())
    }

    async fn collect(&self, _name: &str) -> Result<Option<FinalReport>, DriverError> {
        Ok(None)
    }

    async fn stop(&self, name: &str) -> Result<(), DriverError>;

    fn doubtful(&self, _name: &str) -> Vec<String> {
        Vec::new()
    }

    fn remember_doubtful(&self, _name: &str, _buses: Vec<String>) {}

    async fn gate_bus(&self, _hostname: &str, _open: bool) -> Result<(), DriverError> {
        Ok(())
    }

    fn set_bus_roles(&self, _roles: Vec<(String, crate::config::Role)>) {}

    async fn settle_work_volumes(&self) -> Result<(), DriverError> {
        Ok(())
    }

    async fn prepare(&self, _image: &str, _bus_id: &str) -> Result<Pull, DriverError> {
        Ok(Pull::Pulled)
    }

    async fn sweep(&self) -> Result<Vec<Leftover>, DriverError> {
        Ok(Vec::new())
    }

    async fn reap(&self, _leftover: &Leftover) -> Result<(), DriverError> {
        Err(DriverError::new(
            DriverErrorKind::Rejected,
            "this driver cannot reach a bus's engine",
        ))
    }
}
