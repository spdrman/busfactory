//! What the coordinator asks of a container fleet. Swarm implements it (#413);
//! [`crate::fake::FakeBackend`] stands in for it in tests. Only the coordinator calls it.
//!
//! Every implementation creates one service per trip in `replicated-job` mode with one
//! replica, `restart-condition none`, seat reservation equal to limit, a PID limit, `--init` and an
//! image pinned by digest, and never touches a service that lacks this fleet's labels.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::bus::{BusInfo, Platform};
use crate::id::{TicketId, TripId};
use crate::report::LogChunk;
use crate::resources::ResourceRequest;
use crate::state::PassengerState;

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

/// Swarm stops service names at 63 characters; this is what is left for the fleet name next to
/// `depot-`, a 32 digit passenger id and `-a999`.
pub const MAX_FLEET_NAME: usize = 19;
pub const MAX_TRIPS: u32 = 50;

/// `depot-<fleet>-<passenger>-a<trip>`. Deterministic, so a crash after create is found again by name.
/// The passenger id goes in without hyphens, because Swarm stops service names at 63 characters.
pub fn service_name(fleet: &str, passenger: TicketId, trip_number: u32) -> String {
    format!("depot-{fleet}-{}-a{trip_number}", passenger.0.simple())
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretMount {
    /// The Swarm secret's name.
    pub secret: String,
    /// The file name under `/run/secrets`.
    pub target: String,
    /// What to put in the secret. With it the backend makes the secret and removes it with the
    /// service; without it the secret has to be there already. Never serialised or printed.
    #[serde(skip)]
    pub data: Option<String>,
}

impl std::fmt::Debug for SecretMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretMount({} -> {})", self.secret, self.target)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSpec {
    pub fleet: String,
    pub ticket_id: TicketId,
    pub trip_id: TripId,
    pub trip_number: u32,
    /// `repository@sha256:<digest>`.
    pub image: String,
    pub command: Vec<String>,
    /// Never credentials: those go in `secrets`.
    pub env: BTreeMap<String, String>,
    pub resources: ResourceRequest,
    pub reserve_memory_bytes: Option<u64>,
    pub pids_limit: u32,
    pub platform: Platform,
    /// Placement constraints such as `node.labels.depot.enabled==true`.
    pub constraints: Vec<String>,
    pub secrets: Vec<SecretMount>,
    pub gpus: u32,
    #[serde(default)]
    pub caches: Vec<crate::cache::CacheMount>,
    pub binds: Vec<(String, String)>,
}

impl ServiceSpec {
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

    /// The ownership labels the service carries.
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

/// Why a task has not started. Only the first is "wait and it will run".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingReason {
    InsufficientResources,
    /// Constraints or platform rule out every bus right now.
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
    /// The container exited zero. Not success on its own: the runner's report decides.
    Complete,
    Failed,
    /// The bus refused the task.
    Rejected,
    Shutdown,
    /// The bus holding it stopped answering.
    Orphaned,
    /// The service exists and no task is visible.
    Unknown,
}

impl TaskState {
    /// Where a trip stands given this observation. A finished container only means there is
    /// something to collect; a lost one means the outcome is unknown.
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
    pub services: Vec<ServiceObservation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceObservation {
    pub name: String,
    pub labels: BTreeMap<String, String>,
    pub task: TaskState,
    pub bus_id: Option<String>,
    pub exit_code: Option<i32>,
    /// The engine's own words: its pending message or task error.
    pub message: Option<String>,
    /// `None` when the manager cannot tell.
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
pub enum BackendErrorKind {
    /// The manager cannot be reached. Nothing may be placed, nothing is concluded.
    Unavailable,
    /// A service of this name exists: inspect and adopt it.
    AlreadyExists,
    /// The service exists and is not this fleet's. Nothing was changed.
    NotOwned,
    /// The request was refused and nothing was created.
    Rejected,
    /// It may or may not have happened: inspect by name before doing anything else.
    Ambiguous,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BackendError {
    pub kind: BackendErrorKind,
    pub message: String,
}

impl BackendError {
    pub fn new(kind: BackendErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

#[async_trait]
pub trait Backend: Send + Sync {
    /// Reaches the manager; the text names what answered, e.g. engine and API versions.
    async fn health(&self) -> Result<String, BackendError>;

    async fn buses(&self) -> Result<Vec<BusInfo>, BackendError>;

    async fn fleet_observation(&self) -> Result<FleetObservation, BackendError>;

    async fn other_coordinator_services(&self) -> Result<Vec<String>, BackendError> {
        Ok(Vec::new())
    }

    async fn create(&self, spec: &ServiceSpec) -> Result<(), BackendError>;

    /// `None` when no service of this fleet has the name.
    async fn inspect(&self, name: &str) -> Result<Option<ServiceObservation>, BackendError>;

    /// Every service carrying this fleet's labels, for reconciliation.
    async fn list_owned(&self) -> Result<Vec<ServiceObservation>, BackendError>;

    /// The task's output so far, at most `max_bytes`. Gone once the service is removed.
    async fn logs(&self, name: &str, max_bytes: u32) -> Result<Vec<LogChunk>, BackendError>;

    async fn last_lines(&self, _name: &str, _lines: u32) -> Result<Vec<LogChunk>, BackendError> {
        Ok(Vec::new())
    }

    /// Stops and deletes. Removing a service that is not there succeeds.
    async fn remove(&self, name: &str) -> Result<(), BackendError>;

    fn doubtful(&self, _name: &str) -> Vec<String> {
        Vec::new()
    }

    fn remember_doubtful(&self, _name: &str, _buses: Vec<String>) {}

    async fn restore_node_label(&self, _hostname: &str) -> Result<(), BackendError> {
        Ok(())
    }

    async fn drop_node_label(&self, _hostname: &str) -> Result<(), BackendError> {
        Ok(())
    }

    fn set_bus_roles(&self, _roles: Vec<(String, crate::config::Role)>) {}

    fn calls(&self) -> u64 {
        0
    }

    fn take_slowest_call(&self) -> Option<(String, u64)> {
        None
    }

    fn stale_reads(&self) -> Vec<(String, u64)> {
        Vec::new()
    }

    fn take_waited_ms(&self) -> u64 {
        0
    }

    fn not_yet_listed(&self) -> std::collections::HashSet<String> {
        std::collections::HashSet::new()
    }

    fn placement_wait(&self) -> Option<String> {
        (!self.stale_reads().is_empty()).then(|| "waiting for an answer from the manager".into())
    }

    async fn settle_work_volumes(&self) -> Result<(), BackendError> {
        Ok(())
    }

    async fn prepull(&self, _image: &str, _bus_id: &str) -> Result<Pull, BackendError> {
        Ok(Pull::Pulled)
    }

    async fn leftovers(&self) -> Result<Vec<Leftover>, BackendError> {
        Ok(Vec::new())
    }

    async fn remove_container(&self, _bus: &str, _container: &str) -> Result<(), BackendError> {
        Err(BackendError::new(
            BackendErrorKind::Rejected,
            "this backend cannot reach a bus's engine",
        ))
    }
}
