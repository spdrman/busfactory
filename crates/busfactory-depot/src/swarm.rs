use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::drivers::FleetService;
use crate::pass_waits::Waiting;
use async_trait::async_trait;
use base64::Engine as _;
use bollard::errors::Error;
use bollard::models::{
    self, Limit, Mount, MountType, MountVolumeOptions, MountVolumeOptionsDriverConfig,
    NodeSpecAvailabilityEnum, NodeState, ResourceObject, Service, ServiceSpecMode,
    ServiceSpecModeReplicatedJob, Task, TaskSpec, TaskSpecContainerSpec, TaskSpecContainerSpecFile,
    TaskSpecContainerSpecPrivileges, TaskSpecContainerSpecSecrets, TaskSpecPlacement,
    TaskSpecResources, TaskSpecRestartPolicy, TaskSpecRestartPolicyConditionEnum,
};
use bollard::query_parameters::{
    ListContainersOptionsBuilder, ListSecretsOptionsBuilder, ListServicesOptionsBuilder,
    ListTasksOptions, ListTasksOptionsBuilder, ListVolumesOptionsBuilder, LogsOptionsBuilder,
    RemoveContainerOptionsBuilder, RemoveVolumeOptionsBuilder,
};
use bollard::Docker;
use busfactory_depot_core::bus::{availability_reason, disk_from_labels, EngineInfo};
use busfactory_depot_core::clock::{Clock, SystemClock};
use busfactory_depot_core::config::Role;
use busfactory_depot_core::driver::{
    looks_like_another_coordinator, Capabilities, Delivery, Driver, DriverError, DriverErrorKind,
    FleetObservation, Health, Launch, Leftover, LogPage, Needs, Observation, PendingReason, Pull,
    TaskState, CONTRACT, GPU_RESOURCE, LABEL_FLEET, LABEL_MANAGED, LABEL_TRIP,
};
use busfactory_depot_core::report::{LogChunk, LogStream};
use busfactory_depot_core::{Arch, Availability, BusInfo, Gpus, Platform, ResourceRequest};
use futures_util::StreamExt;
use tokio::sync::OnceCell;

const WORK_VOLUME_PREFIX: &str = "depot-work-";
const ENGINE_CALL_TIMEOUT: Duration = Duration::from_secs(10);
const ENGINE_BACKOFF_BASE: Duration = Duration::from_secs(5);
const ENGINE_BACKOFF_CAP: Duration = Duration::from_secs(300);
const KEEP_VOLUME_PREFIX: &str = "depot-keep-";

/// Also on the container spec, which task records keep after their service is gone.
const LABEL_SERVICE: &str = "depot.service";

#[derive(Clone)]
struct WorkVolume {
    volume: String,
    bus_ids: Vec<String>,
    mounted: bool,
}

pub struct SwarmDriver {
    /// `None` takes `DOCKER_HOST`, the docker context or the local socket.
    host: Option<String>,
    fleet: String,
    /// `(key, value)` of the bus label that opts a bus in.
    node_label: (String, String),
    docker: OnceCell<Docker>,
    doubtful: Mutex<HashMap<String, Vec<String>>>,
    work_volumes: Mutex<HashMap<String, WorkVolume>>,
    work_volumes_scanned: Mutex<HashSet<String>>,
    engine_backoff: Mutex<HashMap<String, (u32, std::time::Instant)>>,
    engineless_warned: Mutex<HashSet<String>>,
    stopping: Mutex<HashMap<String, Stopping>>,
    calls: AtomicU64,
    slowest_call: Mutex<Option<(String, u64)>>,
    reserve: ResourceRequest,
    manager_takes_passengers: bool,
    roles: Mutex<HashMap<String, Role>>,
    engines: HashMap<String, String>,
    call_timeout: Duration,
    stale_limit: Duration,
    slots: Arc<Mutex<HashMap<&'static str, Slot>>>,
    stale: Mutex<HashMap<&'static str, (String, std::time::Instant)>>,
    writes: Arc<Mutex<HashMap<String, Writing>>>,
    unsure: Arc<Mutex<HashSet<String>>>,
    done_writes: Arc<Mutex<HashMap<String, std::time::Instant>>>,
    not_yet_listed: Mutex<HashSet<String>>,
    pass_info: Mutex<Option<(models::SystemInfo, std::time::Instant)>>,
    placement_wait: Mutex<Option<String>>,
    declared: Capabilities,
}

type Writing = tokio::sync::watch::Receiver<Option<Result<(), Arc<Error>>>>;
type Fetching<T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, Error>> + Send>>;
type Fetch<T> = fn(Docker) -> Fetching<T>;

const WRITE_LIMIT: Duration = Duration::from_secs(120);

fn fetch_nodes(docker: Docker) -> Fetching<Vec<models::Node>> {
    Box::pin(async move { docker.list_nodes(None).await })
}

fn fetch_services(docker: Docker) -> Fetching<Vec<Service>> {
    Box::pin(async move { docker.list_services(None).await })
}

fn fetch_tasks(docker: Docker) -> Fetching<Vec<Task>> {
    Box::pin(async move { docker.list_tasks(None::<ListTasksOptions>).await })
}

fn fetch_info(docker: Docker) -> Fetching<models::SystemInfo> {
    Box::pin(async move { docker.info().await })
}

#[derive(Default)]
struct Slot {
    answer: Option<Landed>,
    flight: Option<Flight>,
    wanted: bool,
    asked: Option<std::time::Instant>,
}

struct Landed {
    value: Box<dyn std::any::Any + Send + Sync>,
    started: std::time::Instant,
}

struct Flight {
    outcome: tokio::sync::watch::Receiver<Option<Outcome>>,
}

#[derive(Clone)]
enum Outcome {
    Landed,
    TimedOut,
    Failed(String),
}

impl Slot {
    fn running(&self) -> bool {
        self.flight
            .as_ref()
            .is_some_and(|flight| flight.outcome.has_changed().is_ok())
    }

    fn latest<T: Clone + 'static>(&self) -> Option<(T, std::time::Instant)> {
        let answer = self.answer.as_ref()?;
        Some((answer.value.downcast_ref::<T>()?.clone(), answer.started))
    }
}

const STOP_GRACE: Duration = Duration::from_secs(120);

struct Stopping {
    since: tokio::time::Instant,
    containers: Vec<(String, String)>,
}

fn failed(kind: DriverErrorKind, what: &str, e: &Error) -> DriverError {
    DriverError::new(kind, format!("{what}: {e}"))
}

/// A read that did not work says nothing about the fleet.
fn unavailable(what: &'static str) -> impl Fn(Error) -> DriverError {
    move |e| failed(DriverErrorKind::Unavailable, what, &e)
}

fn status_code(e: &Error) -> Option<u16> {
    match e {
        Error::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

fn already_in_progress(e: &Error) -> bool {
    status_code(e) == Some(409) && e.to_string().contains("already in progress")
}

fn labels_of(service: &Service) -> Option<&HashMap<String, String>> {
    service.spec.as_ref()?.labels.as_ref()
}

fn container_labels(task: &Task) -> Option<&HashMap<String, String>> {
    task.spec.as_ref()?.container_spec.as_ref()?.labels.as_ref()
}

fn state_of(task: &Task) -> Option<models::TaskState> {
    task.status.as_ref()?.state
}

/// Handed to a bus and not over yet: its container exists or is about to.
fn on_a_bus(task: &Task) -> bool {
    use models::TaskState as S;
    task.node_id.as_deref().is_some_and(|n| !n.is_empty())
        && matches!(
            state_of(task),
            Some(S::ASSIGNED | S::ACCEPTED | S::PREPARING | S::READY | S::STARTING | S::RUNNING)
        )
}

/// What the manager's record of a task amounts to, and the command's exit code when there is one.
/// A `running` task reads exit code 0, and so can a task that lost its container, so a code only
/// counts for `complete` and for `failed` with the engine's non-zero exit wording.
fn read_task(task: &Task) -> (TaskState, Option<i32>) {
    use models::TaskState as S;
    let err = task
        .status
        .as_ref()
        .and_then(|s| s.err.as_deref())
        .unwrap_or_default();
    let state = match state_of(task) {
        Some(S::NEW | S::ALLOCATED | S::PENDING) => {
            // "Full right now" and "never fits" read the same; the coordinator tells them apart.
            TaskState::Pending(if err.contains("insufficient resources") {
                PendingReason::InsufficientResources
            } else if err.starts_with("no suitable node") {
                PendingReason::NoSuitableBus
            } else {
                PendingReason::Other
            })
        }
        Some(S::ASSIGNED | S::ACCEPTED | S::PREPARING | S::READY | S::STARTING) => {
            TaskState::Starting
        }
        Some(S::RUNNING) => TaskState::Running,
        Some(S::COMPLETE) => return (TaskState::Complete, Some(0)),
        Some(S::FAILED) => {
            let code = err
                .strip_prefix("task: non-zero exit (")
                .and_then(|rest| rest.split_once(')'))
                .and_then(|(code, _)| code.parse().ok());
            return match code {
                Some(code) => (TaskState::Failed, Some(code)),
                // The infrastructure lost it; the command did not report an end.
                None => (TaskState::Rejected, None),
            };
        }
        Some(S::REJECTED) => TaskState::Rejected,
        Some(S::SHUTDOWN | S::REMOVE) => TaskState::Shutdown,
        Some(S::ORPHANED) => TaskState::Orphaned,
        None => TaskState::Unknown,
    };
    (state, None)
}

fn observation(
    name: &str,
    labels: Option<&HashMap<String, String>>,
    task: Option<&Task>,
    ready: &HashSet<String>,
) -> Observation {
    // A service whose task the orchestrator has not made yet is still waiting to start.
    let (mut state, mut exit_code) =
        task.map_or((TaskState::Pending(PendingReason::Other), None), read_task);
    let mut message = task
        .and_then(|t| t.status.as_ref()?.err.clone())
        .filter(|m| !m.is_empty());
    let bus_id = task
        .and_then(|t| t.node_id.clone())
        .filter(|n| !n.is_empty());
    // The manager keeps saying `running` for a task on a bus that stopped answering.
    if task.is_some_and(on_a_bus) && !bus_id.as_ref().is_some_and(|n| ready.contains(n)) {
        state = TaskState::Orphaned;
        exit_code = None;
        message = Some("the bus holding the task is not ready".into());
    }
    Observation {
        name: name.to_string(),
        labels: labels
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        task: state,
        bus_id,
        exit_code,
        message,
        // The flag stays on the bus; the runner reads it there (#416).
        oom_killed: None,
        gpus: task
            .and_then(|t| t.assigned_generic_resources.as_ref())
            .into_iter()
            .flatten()
            .filter_map(|r| r.named_resource_spec.as_ref())
            .filter(|r| r.kind.as_deref() == Some(GPU_RESOURCE))
            .filter_map(|r| r.value.clone())
            .collect(),
    }
}

const CARD_READ_TIMEOUT: Duration = Duration::from_secs(3);

fn reserves_a_card(task: &Task) -> bool {
    task.spec
        .as_ref()
        .and_then(|s| s.resources.as_ref())
        .and_then(|r| r.reservations.as_ref())
        .and_then(|r| r.generic_resources.as_ref())
        .is_some_and(|g| {
            g.iter().any(|r| {
                r.discrete_resource_spec
                    .as_ref()
                    .is_some_and(|d| d.kind.as_deref() == Some(GPU_RESOURCE))
            })
        })
}

#[derive(serde::Deserialize)]
struct RawTask {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "GenericResources")]
    generic_resources: Option<models::GenericResources>,
}

async fn engine_get<S>(stream: S, target: &str) -> Result<bytes::Bytes, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use http_body_util::BodyExt;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .map_err(|e| e.to_string())?;
    tokio::spawn(connection);
    let request = hyper::Request::get(target)
        .header("host", "docker")
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .map_err(|e| e.to_string())?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("the engine answered {}", response.status()));
    }
    Ok(response
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes())
}

/// The one task of a passenger service; the newest if there were ever more.
fn latest(tasks: &[Task]) -> Option<&Task> {
    tasks
        .iter()
        .max_by_key(|t| t.version.as_ref().and_then(|v| v.index))
}

fn removed_view(name: &str, task: &Task, ready: &HashSet<String>) -> Observation {
    let mut seen = observation(name, container_labels(task), Some(task), ready);
    if !matches!(
        seen.task,
        TaskState::Pending(_) | TaskState::Starting | TaskState::Orphaned
    ) {
        seen.task = TaskState::Running;
    }
    seen.exit_code = None;
    seen.message = Some("removed; waiting for the container to be gone".into());
    seen
}

fn swarm_arch(arch: Arch) -> &'static str {
    match arch {
        Arch::Amd64 => "x86_64",
        Arch::Arm64 => "aarch64",
    }
}

fn seat_reservation(task: &Task) -> ResourceRequest {
    let r = task
        .spec
        .as_ref()
        .and_then(|s| s.resources.as_ref()?.reservations.as_ref());
    let positive = |v: Option<i64>| v.and_then(|v| u64::try_from(v).ok()).unwrap_or(0);
    ResourceRequest {
        nano_cpus: positive(r.and_then(|r| r.nano_cpus)),
        memory_bytes: positive(r.and_then(|r| r.memory_bytes)),
    }
}

pub fn not_taking_passengers(manager_takes_passengers: bool, is_local: bool) -> Option<String> {
    (!manager_takes_passengers && is_local).then(|| {
        "fleet.manager_takes_passengers is false and the coordinator runs here".to_string()
    })
}

pub fn held_back(
    guarded: ResourceRequest,
    reserve: ResourceRequest,
    is_local: bool,
) -> ResourceRequest {
    if !is_local {
        return guarded;
    }
    ResourceRequest {
        nano_cpus: guarded.nano_cpus.saturating_add(reserve.nano_cpus),
        memory_bytes: guarded.memory_bytes.saturating_add(reserve.memory_bytes),
    }
}

impl SwarmDriver {
    /// Nothing is contacted until the first call, so a manager that is down at start-up only makes
    /// the fleet unhealthy.
    pub fn new(host: Option<String>, fleet: &str, node_label: &str) -> Self {
        let (key, value) = node_label.split_once('=').unwrap_or((node_label, ""));
        Self {
            host,
            fleet: fleet.to_string(),
            node_label: (key.to_string(), value.to_string()),
            docker: OnceCell::new(),
            doubtful: Mutex::default(),
            work_volumes: Mutex::default(),
            work_volumes_scanned: Mutex::default(),
            engine_backoff: Mutex::default(),
            engineless_warned: Mutex::default(),
            stopping: Mutex::default(),
            calls: AtomicU64::new(0),
            slowest_call: Mutex::default(),
            reserve: ResourceRequest::default(),
            manager_takes_passengers: true,
            roles: Mutex::default(),
            engines: HashMap::new(),
            call_timeout: Duration::from_secs(5),
            stale_limit: Duration::from_secs(30),
            slots: Arc::default(),
            stale: Mutex::default(),
            writes: Arc::default(),
            unsure: Arc::default(),
            done_writes: Arc::default(),
            not_yet_listed: Mutex::default(),
            pass_info: Mutex::default(),
            placement_wait: Mutex::default(),
            declared: Capabilities {
                name: "swarm",
                contract: CONTRACT,
                stop_grace_ms: STOP_GRACE.as_millis() as u64,
                delivery: Delivery::Runner,
                own_queue: true,
                bus_gate: true,
                reports_reservations: true,
                gpus: true,
                sidecars: false,
                volumes: true,
                secret_files: true,
                hard_limits: true,
                nested_engine: false,
                quiet_host: false,
                outlives_driver: true,
            },
        }
    }

    pub fn with_capabilities(mut self, declared: Capabilities) -> Self {
        self.declared = declared;
        self
    }

    pub fn with_stale_limit(mut self, limit: Duration) -> Self {
        self.stale_limit = limit;
        self
    }

    pub fn with_call_timeout(mut self, limit: Duration) -> Self {
        self.call_timeout = limit;
        self
    }

    pub fn with_manager_takes_passengers(mut self, takes: bool) -> Self {
        self.manager_takes_passengers = takes;
        self
    }

    pub fn with_bus_roles(mut self, roles: impl IntoIterator<Item = (String, Role)>) -> Self {
        self.roles = Mutex::new(
            roles
                .into_iter()
                .map(|(name, role)| (name.to_ascii_lowercase(), role))
                .collect(),
        );
        self
    }

    fn role_reason(&self, hostname: &str, is_local: bool) -> Option<String> {
        let role = self
            .roles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&hostname.to_ascii_lowercase())
            .copied();
        match (role, is_local) {
            (Some(Role::Control), _) => Some(format!("buses.{hostname}.role is control")),
            (Some(Role::Bus), true) if self.reserve == ResourceRequest::default() => Some(format!(
                "buses.{hostname}.role is bus and the coordinator runs here, which needs server.reserve"
            )),
            (Some(Role::Bus), _) => None,
            (None, _) => not_taking_passengers(self.manager_takes_passengers, is_local),
        }
    }

    pub fn with_bus_engines(mut self, engines: impl IntoIterator<Item = (String, String)>) -> Self {
        self.engines = engines.into_iter().collect();
        self
    }

    pub fn with_reserve(mut self, reserve: ResourceRequest) -> Self {
        self.reserve = reserve;
        self
    }

    async fn docker(&self) -> Result<&Docker, DriverError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.docker
            .get_or_try_init(|| async {
                match &self.host {
                    Some(host) => Docker::connect_with_host(host),
                    None => Docker::connect_with_defaults(),
                }?
                .negotiate_version()
                .await
            })
            .await
            .map_err(unavailable("cannot reach Docker"))
    }

    fn note_call(&self, call: &str, began: std::time::Instant) {
        let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut slowest = self.slowest_call.lock().unwrap_or_else(|e| e.into_inner());
        if slowest.as_ref().is_none_or(|(_, kept)| ms > *kept) {
            *slowest = Some((call.to_string(), ms));
        }
    }

    fn timed_out(&self, limit: Duration) -> Error {
        Error::IOError {
            err: std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "did not answer within {} ms on {}",
                    limit.as_millis(),
                    self.host.as_deref().unwrap_or("the local engine")
                ),
            ),
        }
    }

    async fn timed<T>(
        &self,
        call: &str,
        running: impl std::future::Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let _waiting = Waiting::start();
        let began = std::time::Instant::now();
        let answer = match tokio::time::timeout(self.flight_limit(), running).await {
            Ok(answer) => answer,
            Err(_) => Err(self.timed_out(self.flight_limit())),
        };
        self.note_call(call, began);
        answer
    }

    fn judge_placement(&self, lists_started: std::time::Instant) {
        let mut done = self
            .done_writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        done.retain(|_, at| at.elapsed() <= self.stale_limit);
        let behind_a_change = done.values().any(|written| lists_started < *written);
        let mut unlisted: HashSet<String> = done
            .iter()
            .filter(|(_, written)| lists_started < **written)
            .filter_map(|(key, _)| key.strip_prefix("create service "))
            .map(str::to_string)
            .collect();
        drop(done);
        let writing: Vec<String> = self
            .writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        unlisted.extend(
            writing
                .iter()
                .filter_map(|key| key.strip_prefix("create service "))
                .map(str::to_string),
        );
        *self
            .not_yet_listed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = unlisted;
        *self
            .placement_wait
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = match (!writing.is_empty(), behind_a_change)
        {
            (true, _) => Some("a change to the manager is still being made".to_string()),
            (false, true) => {
                Some("the service and task lists were read before the last change here".into())
            }
            (false, false) => None,
        };
    }

    fn flight_limit(&self) -> Duration {
        (self.stale_limit / 2).max(self.call_timeout)
    }

    fn launch<T>(
        &self,
        slot: &mut Slot,
        key: &'static str,
        docker: &Docker,
        fetch: Fetch<T>,
    ) -> tokio::sync::watch::Receiver<Option<Outcome>>
    where
        T: Clone + Send + Sync + 'static,
    {
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let started = std::time::Instant::now();
        slot.flight = Some(Flight {
            outcome: receiver.clone(),
        });
        slot.wanted = false;
        let slots = Arc::clone(&self.slots);
        let docker = docker.clone();
        let limit = self.flight_limit();
        let stale_limit = self.stale_limit;
        let refresh_after = self.stale_limit / 2;
        tokio::spawn(async move {
            let (mut sender, mut started) = (sender, started);
            loop {
                let finished = tokio::time::timeout(limit, fetch(docker.clone())).await;
                let (outcome, next) = {
                    let mut slots = slots.lock().unwrap_or_else(PoisonError::into_inner);
                    let slot = slots.entry(key).or_default();
                    slot.flight = None;
                    let outcome = match finished {
                        Ok(Ok(value)) => {
                            slot.answer = Some(Landed {
                                value: Box::new(value),
                                started,
                            });
                            Outcome::Landed
                        }
                        Ok(Err(e)) => Outcome::Failed(e.to_string()),
                        Err(_) => Outcome::TimedOut,
                    };
                    let again =
                        std::mem::take(&mut slot.wanted) && !matches!(outcome, Outcome::Failed(_));
                    let next = again.then(|| {
                        let (sender, receiver) = tokio::sync::watch::channel(None);
                        let started = std::time::Instant::now();
                        slot.flight = Some(Flight { outcome: receiver });
                        (sender, started)
                    });
                    (outcome, next)
                };
                let landed = matches!(outcome, Outcome::Landed);
                let _ = sender.send(Some(outcome));
                let next = match next {
                    Some(next) => Some(next),
                    None if landed => {
                        tokio::time::sleep(refresh_after.saturating_sub(started.elapsed())).await;
                        let mut slots = slots.lock().unwrap_or_else(PoisonError::into_inner);
                        let slot = slots.entry(key).or_default();
                        let wanted = !slot.running()
                            && slot
                                .answer
                                .as_ref()
                                .is_some_and(|a| a.started.elapsed() >= refresh_after)
                            && slot.asked.is_some_and(|at| at.elapsed() <= stale_limit * 4);
                        wanted.then(|| {
                            let (sender, receiver) = tokio::sync::watch::channel(None);
                            slot.flight = Some(Flight { outcome: receiver });
                            (sender, std::time::Instant::now())
                        })
                    }
                    None => None,
                };
                match next {
                    Some((next_sender, next_started)) => {
                        sender = next_sender;
                        started = next_started;
                    }
                    None => break,
                }
            }
        });
        receiver
    }

    fn kick<T>(&self, key: &'static str, docker: &Docker, fetch: Fetch<T>)
    where
        T: Clone + Send + Sync + 'static,
    {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = slots.entry(key).or_default();
        slot.asked = Some(std::time::Instant::now());
        if !slot.running() {
            self.launch(slot, key, docker, fetch);
        }
    }

    async fn read<T>(
        &self,
        key: &'static str,
        call: &str,
        docker: &Docker,
        fetch: Fetch<T>,
        not_before: Option<std::time::Instant>,
    ) -> Result<(T, std::time::Instant), Error>
    where
        T: Clone + Send + Sync + 'static,
    {
        let _waiting = Waiting::start();
        let began = std::time::Instant::now();
        let deadline = tokio::time::Instant::now()
            + match not_before {
                Some(_) => self.flight_limit() * 2,
                None => self.call_timeout,
            };
        let mut cut_off = false;
        let mut dead_flights = 0;
        let answered = loop {
            let mut flight = {
                let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
                let slot = slots.entry(key).or_default();
                slot.asked = Some(std::time::Instant::now());
                if let Some(found) =
                    not_before.and_then(|since| slot.latest::<T>().filter(|(_, at)| *at >= since))
                {
                    break Some(found);
                }
                match slot.flight.as_ref().filter(|_| slot.running()) {
                    Some(flight) => {
                        let outcome = flight.outcome.clone();
                        slot.wanted = true;
                        outcome
                    }
                    None => self.launch(slot, key, docker, fetch),
                }
            };
            let outcome =
                match tokio::time::timeout_at(deadline, flight.wait_for(Option::is_some)).await {
                    Ok(Ok(done)) => done.clone(),
                    Ok(Err(_)) => {
                        dead_flights += 1;
                        if dead_flights < 2 {
                            continue;
                        }
                        None
                    }
                    Err(_) => None,
                };
            match outcome {
                Some(Outcome::Landed) if not_before.is_none() => {
                    break self
                        .slots
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(key)
                        .and_then(Slot::latest::<T>);
                }
                Some(Outcome::Landed) => {}
                Some(Outcome::Failed(why)) => {
                    return Err(Error::IOError {
                        err: std::io::Error::other(why),
                    })
                }
                Some(Outcome::TimedOut) => {
                    cut_off = true;
                    break None;
                }
                None => break None,
            }
        };
        self.note_call(call, began);
        if let Some(found) = answered {
            self.stale
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(key);
            return Ok(found);
        }
        let err = self.timed_out(if cut_off {
            self.flight_limit()
        } else {
            self.call_timeout
        });
        let kept = self
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .and_then(Slot::latest::<T>)
            .filter(|(_, at)| not_before.is_none() && at.elapsed() <= self.stale_limit);
        let Some((old, at)) = kept else {
            return Err(err);
        };
        tracing::warn!(
            call,
            host = self.host.as_deref().unwrap_or("the local engine"),
            age_ms = at.elapsed().as_millis() as u64,
            "{err}; going on with the last answer"
        );
        self.stale
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, (call.to_string(), at));
        Ok((old, at))
    }

    async fn write(
        &self,
        key: String,
        call: &str,
        running: impl std::future::Future<Output = Result<(), Error>> + Send + 'static,
    ) -> Result<(), Arc<Error>> {
        let began = std::time::Instant::now();
        let mut waiting = {
            let mut writes = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
            match writes.get(&key).filter(|w| w.has_changed().is_ok()) {
                Some(writing) => writing.clone(),
                None => {
                    let (sender, receiver) = tokio::sync::watch::channel(None);
                    writes.insert(key.clone(), receiver.clone());
                    let writes = Arc::clone(&self.writes);
                    let unsure = Arc::clone(&self.unsure);
                    let done_writes = Arc::clone(&self.done_writes);
                    let timed_out = self.timed_out(WRITE_LIMIT);
                    tokio::spawn(async move {
                        let (done, may_have_changed) =
                            match tokio::time::timeout(WRITE_LIMIT, running).await {
                                Ok(Ok(())) => (Ok(()), true),
                                Ok(Err(e)) => (Err(Arc::new(e)), false),
                                Err(_) => {
                                    unsure
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .insert(key.clone());
                                    (Err(Arc::new(timed_out)), true)
                                }
                            };
                        if may_have_changed {
                            done_writes
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .insert(key.clone(), std::time::Instant::now());
                        }
                        writes
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove(&key);
                        let _ = sender.send(Some(done));
                    });
                    receiver
                }
            }
        };
        let done = match tokio::time::timeout(self.call_timeout, waiting.wait_for(Option::is_some))
            .await
        {
            Ok(Ok(done)) => done.clone(),
            _ => None,
        };
        self.note_call(call, began);
        done.unwrap_or_else(|| Err(Arc::new(self.timed_out(self.call_timeout))))
    }

    fn ours(&self, labels: Option<&HashMap<String, String>>) -> bool {
        labels.is_some_and(|l| {
            l.get(LABEL_MANAGED).is_some_and(|v| v == "true")
                && l.get(LABEL_FLEET) == Some(&self.fleet)
        })
    }

    async fn service(&self, name: &str) -> Result<Option<Service>, DriverError> {
        // The API also takes an id (prefix) here, so check what came back is the name asked for.
        let docker = self.docker().await?;
        match self
            .timed("inspect service", docker.inspect_service(name, None))
            .await
        {
            Ok(s) => {
                Ok(Some(s)
                    .filter(|s| s.spec.as_ref().and_then(|s| s.name.as_deref()) == Some(name)))
            }
            Err(e) if status_code(&e) == Some(404) => Ok(None),
            Err(e) => Err(unavailable("inspect service")(e)),
        }
    }

    async fn tasks(&self, service_id: Option<&str>) -> Result<Vec<Task>, DriverError> {
        let docker = self.docker().await?;
        let options = service_id.map(|id| {
            let filters = HashMap::from([("service", vec![id])]);
            ListTasksOptionsBuilder::new().filters(&filters).build()
        });
        let tasks = self
            .timed("list tasks", docker.list_tasks(options))
            .await
            .map_err(unavailable("list tasks"))?;
        Ok(self.with_cards(tasks, service_id).await)
    }

    async fn observed_tasks(&self) -> Result<(Vec<Task>, std::time::Instant), DriverError> {
        let docker = self.docker().await?;
        let (tasks, started) = self
            .read("tasks", "list tasks", docker, fetch_tasks, None)
            .await
            .map_err(unavailable("list tasks"))?;
        Ok((self.with_cards(tasks, None).await, started))
    }

    async fn with_cards(&self, mut tasks: Vec<Task>, service_id: Option<&str>) -> Vec<Task> {
        if tasks
            .iter()
            .any(|t| t.assigned_generic_resources.is_none() && reserves_a_card(t))
        {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let read = tokio::time::timeout(CARD_READ_TIMEOUT, self.assigned_cards(service_id))
                .await
                .unwrap_or_else(|_| Err("timed out".into()));
            match read {
                Ok(mut cards) => {
                    for task in &mut tasks {
                        if let Some(cards) = task.id.as_ref().and_then(|id| cards.remove(id)) {
                            task.assigned_generic_resources.get_or_insert(cards);
                        }
                    }
                }
                Err(why) => tracing::debug!(%why, "could not read the cards assigned to tasks"),
            }
        }
        tasks
    }

    async fn assigned_cards(
        &self,
        service_id: Option<&str>,
    ) -> Result<HashMap<String, models::GenericResources>, String> {
        let host = self
            .host
            .clone()
            .or_else(|| std::env::var("DOCKER_HOST").ok())
            .unwrap_or_else(|| "unix:///var/run/docker.sock".into());
        let target = match service_id {
            Some(id) => format!("/tasks?filters=%7B%22service%22%3A%5B%22{id}%22%5D%7D"),
            None => "/tasks".to_string(),
        };
        let body = if let Some(path) = host.strip_prefix("unix://") {
            let stream = tokio::net::UnixStream::connect(path)
                .await
                .map_err(|e| e.to_string())?;
            engine_get(stream, &target).await?
        } else if let Some(address) = host
            .strip_prefix("tcp://")
            .or_else(|| host.strip_prefix("http://"))
        {
            let stream = tokio::net::TcpStream::connect(address)
                .await
                .map_err(|e| e.to_string())?;
            engine_get(stream, &target).await?
        } else {
            return Err(format!("no plain engine address in {host}"));
        };
        let tasks: Vec<RawTask> = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        Ok(tasks
            .into_iter()
            .filter_map(|t| Some((t.id, t.generic_resources?)))
            .collect())
    }

    /// This fleet's task records for a service name, which outlive the service until the
    /// container is really gone.
    async fn lingering(&self, name: &str) -> Result<Vec<Task>, DriverError> {
        let not_before = std::time::Instant::now();
        let docker = self.docker().await?;
        let (tasks, _) = self
            .read("tasks", "list tasks", docker, fetch_tasks, Some(not_before))
            .await
            .map_err(unavailable("list tasks"))?;
        let mut tasks = self.with_cards(tasks, None).await;
        tasks.retain(|t| {
            let labels = container_labels(t);
            self.ours(labels)
                && labels
                    .and_then(|l| l.get(LABEL_SERVICE))
                    .map(String::as_str)
                    == Some(name)
        });
        Ok(tasks)
    }

    async fn running_containers(
        &self,
        tasks: &[Task],
    ) -> Result<Vec<(String, String)>, DriverError> {
        let hostnames: HashMap<String, String> = self
            .timed("list buses", self.docker().await?.list_nodes(None))
            .await
            .map_err(unavailable("list buses"))?
            .into_iter()
            .filter_map(|n| Some((n.id?, n.description?.hostname?)))
            .collect();
        Ok(tasks
            .iter()
            .filter(|t| {
                !matches!(
                    t.status.as_ref().and_then(|s| s.state),
                    Some(
                        models::TaskState::COMPLETE
                            | models::TaskState::FAILED
                            | models::TaskState::REJECTED
                            | models::TaskState::SHUTDOWN
                    )
                )
            })
            .filter_map(|t| {
                let container = t
                    .status
                    .as_ref()?
                    .container_status
                    .as_ref()?
                    .container_id
                    .clone()?;
                let bus = t.node_id.clone()?;
                (!container.is_empty())
                    .then(|| (hostnames.get(&bus).cloned().unwrap_or(bus), container))
            })
            .collect())
    }

    async fn engines_confirm(&self, name: &str) -> Result<(), DriverError> {
        let Some((since, containers)) = self
            .stopping
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .map(|s| (s.since, s.containers.clone()))
        else {
            return Ok(());
        };
        let mut unconfirmed = Vec::new();
        for (bus, container) in containers {
            let Some(host) = self.engines.get(&bus) else {
                if since.elapsed() < STOP_GRACE {
                    unconfirmed.push(format!("{bus} has no address in fleet.bus_engines"));
                }
                continue;
            };
            let engine = Docker::connect_with_host(host).map_err(|e| {
                failed(
                    DriverErrorKind::Ambiguous,
                    "connect to the bus's engine",
                    &e,
                )
            })?;
            match self
                .timed(
                    "inspect container",
                    engine.inspect_container(&container, None),
                )
                .await
            {
                Ok(found) if found.state.as_ref().and_then(|s| s.running) == Some(true) => {
                    unconfirmed.push(format!("{container} is still running on {bus}"));
                }
                Ok(_) => {}
                Err(e) if status_code(&e) == Some(404) => {}
                Err(e) => unconfirmed.push(format!("could not ask {bus} about {container}: {e}")),
            }
        }
        if !unconfirmed.is_empty() {
            return Err(DriverError::new(
                DriverErrorKind::Ambiguous,
                format!(
                    "{name} is removed but its stop not confirmed on the bus: {}",
                    unconfirmed.join("; ")
                ),
            ));
        }
        self.stopping
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
        Ok(())
    }

    async fn ready_buses(&self) -> Result<HashSet<String>, DriverError> {
        let buses = self
            .timed("list buses", self.docker().await?.list_nodes(None))
            .await
            .map_err(unavailable("list buses"))?;
        Ok(buses
            .into_iter()
            .filter(|n| n.status.as_ref().and_then(|s| s.state) == Some(NodeState::READY))
            .filter_map(|n| n.id)
            .collect())
    }

    /// Makes the secrets that came with their content, labelled so they go with the service. One
    /// that is already there is from an earlier try of the same create.
    async fn make_secrets(&self, spec: &Launch) -> Result<(), DriverError> {
        for mount in &spec.secrets {
            let Some(data) = &mount.data else {
                continue;
            };
            let mut labels: HashMap<String, String> = spec.labels().into_iter().collect();
            labels.insert(LABEL_SERVICE.into(), spec.name());
            let secret = models::SecretSpec {
                name: Some(mount.secret.clone()),
                data: Some(base64::engine::general_purpose::STANDARD.encode(data)),
                labels: Some(labels),
                ..Default::default()
            };
            let docker = self.docker().await?.clone();
            if let Err(e) = self
                .write(
                    format!("create secret {}", mount.secret),
                    "create secret",
                    async move { docker.create_secret(secret).await.map(drop) },
                )
                .await
            {
                let kind = match status_code(&e) {
                    Some(409) => continue,
                    Some(400) => DriverErrorKind::Rejected,
                    _ => DriverErrorKind::Unavailable,
                };
                // The engine's message does not repeat the data.
                return Err(failed(kind, &format!("create secret {}", mount.secret), &e));
            }
        }
        Ok(())
    }

    fn engine_backed_off(&self, hostname: &str) -> bool {
        self.engine_backoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(hostname)
            .is_some_and(|(_, until)| std::time::Instant::now() < *until)
    }

    fn engine_answered(&self, hostname: &str, answered: bool) {
        let mut backoff = self
            .engine_backoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if answered {
            backoff.remove(hostname);
            return;
        }
        let failures = backoff
            .get(hostname)
            .map_or(0, |(n, _)| *n)
            .saturating_add(1);
        let wait = ENGINE_BACKOFF_BASE
            .saturating_mul(1 << failures.min(10))
            .min(ENGINE_BACKOFF_CAP);
        backoff.insert(
            hostname.to_string(),
            (failures, std::time::Instant::now() + wait),
        );
    }

    async fn engine_call<T>(
        &self,
        hostname: &str,
        call: impl std::future::Future<Output = Result<T, bollard::errors::Error>>,
    ) -> Result<Result<T, bollard::errors::Error>, DriverError> {
        match tokio::time::timeout(ENGINE_CALL_TIMEOUT, call).await {
            Ok(answer) => {
                let answered = answer
                    .as_ref()
                    .map_or_else(|e| status_code(e).is_some(), |_| true);
                self.engine_answered(hostname, answered);
                Ok(answer)
            }
            Err(_) => {
                self.engine_answered(hostname, false);
                Err(DriverError::new(
                    DriverErrorKind::Unavailable,
                    format!("{hostname}'s engine did not answer in time"),
                ))
            }
        }
    }

    async fn remove_holders(
        &self,
        engine: &Docker,
        hostname: &str,
        volume: &str,
    ) -> Result<(), DriverError> {
        let trip = volume.strip_prefix("depot-work-").unwrap_or(volume);
        let filters = HashMap::from([("volume", vec![volume.to_string()])]);
        let options = ListContainersOptionsBuilder::new()
            .all(true)
            .filters(&filters)
            .build();
        let held = self
            .engine_call(hostname, engine.list_containers(Some(options)))
            .await?
            .map_err(unavailable("list the containers holding the work volume"))?;
        let mut foreign = Vec::new();
        for id in held.into_iter().filter_map(|c| c.id) {
            let found = match self
                .engine_call(hostname, engine.inspect_container(&id, None))
                .await?
            {
                Ok(found) => found,
                Err(e) if status_code(&e) == Some(404) => continue,
                Err(e) => {
                    return Err(failed(
                        DriverErrorKind::Unavailable,
                        "inspect the container holding the work volume",
                        &e,
                    ))
                }
            };
            let labels = found.config.and_then(|c| c.labels);
            let of_this_trip = labels
                .as_ref()
                .and_then(|l| l.get(LABEL_TRIP))
                .is_some_and(|t| t == trip);
            if !of_this_trip || !self.ours(labels.as_ref()) {
                foreign.push(id);
                continue;
            }
            let gone = RemoveContainerOptionsBuilder::new().force(true).build();
            match self
                .engine_call(hostname, engine.remove_container(&id, Some(gone)))
                .await?
            {
                Ok(()) => {}
                Err(e) if status_code(&e) == Some(404) => {}
                Err(e) if already_in_progress(&e) => {
                    tracing::debug!(bus = %hostname, container = %id, "its removal is already in progress");
                }
                Err(e) => {
                    return Err(failed(
                        DriverErrorKind::Unavailable,
                        &format!("remove {id}, which holds the work volume on {hostname}"),
                        &e,
                    ))
                }
            }
        }
        if foreign.is_empty() {
            return Ok(());
        }
        Err(DriverError::new(
            DriverErrorKind::Unavailable,
            format!(
                "the work volume {volume} on {hostname} is held by {}, which is not this trip's, so it stays",
                foreign.join(", ")
            ),
        ))
    }

    async fn drop_work_volume(&self, name: &str) -> Result<(), DriverError> {
        let pending = self
            .work_volumes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned();
        let Some(WorkVolume {
            volume,
            bus_ids,
            mounted,
        }) = pending
        else {
            return Ok(());
        };
        let hostnames: HashMap<String, String> = self
            .timed("list buses", self.docker().await?.list_nodes(None))
            .await
            .map_err(unavailable("list buses"))?
            .into_iter()
            .filter_map(|n| Some((n.id?, n.description?.hostname?)))
            .collect();
        for id in &bus_ids {
            let hostname = hostnames.get(id).unwrap_or(id);
            let Some(host) = self.engines.get(hostname) else {
                let first = mounted
                    && self
                        .engineless_warned
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(hostname.clone());
                if first {
                    tracing::warn!(service = %name, bus = %hostname, volume = %volume, "fleet.bus_engines has no address for the bus, so its work volume stays");
                } else {
                    tracing::debug!(service = %name, bus = %hostname, volume = %volume, "fleet.bus_engines has no address for the bus, so its work volume stays");
                }
                continue;
            };
            if self.engine_backed_off(hostname) {
                return Ok(());
            }
            let engine = Docker::connect_with_host(host)
                .map_err(unavailable("connect to the bus's engine"))?;
            let options = RemoveVolumeOptionsBuilder::new().force(true).build();
            match tokio::time::timeout(
                ENGINE_CALL_TIMEOUT,
                engine.remove_volume(&volume, Some(options)),
            )
            .await
            {
                Err(_) => {
                    self.engine_answered(hostname, false);
                    return Err(DriverError::new(
                        DriverErrorKind::Unavailable,
                        format!("{hostname}'s engine did not answer in time"),
                    ));
                }
                Ok(Ok(())) => self.engine_answered(hostname, true),
                Ok(Err(e)) if status_code(&e) == Some(404) => self.engine_answered(hostname, true),
                Ok(Err(e)) if status_code(&e) == Some(409) => {
                    self.engine_answered(hostname, true);
                    self.remove_holders(&engine, hostname, &volume).await?;
                    let options = RemoveVolumeOptionsBuilder::new().force(true).build();
                    match self
                        .engine_call(hostname, engine.remove_volume(&volume, Some(options)))
                        .await?
                    {
                        Ok(()) => {}
                        Err(e) if status_code(&e) == Some(404) => {}
                        Err(e) if already_in_progress(&e) => {
                            tracing::debug!(bus = %hostname, volume = %volume, "its removal is already in progress");
                        }
                        Err(e) => {
                            return Err(failed(
                                DriverErrorKind::Unavailable,
                                &format!("remove the work volume {volume} on {hostname}"),
                                &e,
                            ))
                        }
                    }
                }
                Ok(Err(e)) => {
                    self.engine_answered(hostname, status_code(&e).is_some());
                    return Err(failed(
                        DriverErrorKind::Unavailable,
                        "remove the work volume",
                        &e,
                    ));
                }
            }
        }
        self.work_volumes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
        Ok(())
    }

    /// Deletes the secrets made for a service of this fleet.
    async fn drop_secrets(&self, name: &str) -> Result<(), DriverError> {
        let filters = HashMap::from([("label", vec![format!("{LABEL_SERVICE}={name}")])]);
        let options = ListSecretsOptionsBuilder::new().filters(&filters).build();
        let docker = self.docker().await?;
        let found = self
            .timed("list secrets", docker.list_secrets(Some(options)))
            .await
            .map_err(unavailable("list secrets"))?;
        for secret in found {
            let labels = secret.spec.as_ref().and_then(|s| s.labels.as_ref());
            // The manager's filter is not what ownership rests on.
            let made_for_it = labels
                .and_then(|l| l.get(LABEL_SERVICE))
                .is_some_and(|v| v == name);
            let Some(id) = secret
                .id
                .as_deref()
                .filter(|_| made_for_it && self.ours(labels))
            else {
                continue;
            };
            if let Err(e) = self.timed("delete secret", docker.delete_secret(id)).await {
                if status_code(&e) != Some(404) {
                    return Err(failed(DriverErrorKind::Ambiguous, "delete secret", &e));
                }
            }
        }
        Ok(())
    }

    async fn secrets(
        &self,
        spec: &Launch,
    ) -> Result<Vec<TaskSpecContainerSpecSecrets>, DriverError> {
        if spec.secrets.is_empty() {
            return Ok(Vec::new());
        }
        let names: Vec<&str> = spec.secrets.iter().map(|s| s.secret.as_str()).collect();
        let filters = HashMap::from([("name", names)]);
        let options = ListSecretsOptionsBuilder::new().filters(&filters).build();
        let known = self
            .timed(
                "list secrets",
                self.docker().await?.list_secrets(Some(options)),
            )
            .await
            .map_err(unavailable("list secrets"))?;
        spec.secrets
            .iter()
            .map(|mount| {
                // The name filter matches prefixes.
                let id = known.iter().find_map(|s| {
                    let name = s.spec.as_ref()?.name.as_ref()?;
                    (*name == mount.secret).then(|| s.id.clone())?
                });
                let id = id.ok_or_else(|| {
                    DriverError::new(
                        DriverErrorKind::Rejected,
                        format!("there is no Swarm secret {:?}", mount.secret),
                    )
                })?;
                Ok(TaskSpecContainerSpecSecrets {
                    secret_id: Some(id),
                    secret_name: Some(mount.secret.clone()),
                    file: Some(TaskSpecContainerSpecFile {
                        name: Some(mount.target.clone()),
                        // The bus image's user (docs/depot/RUNNER.md); nobody else reads it.
                        uid: Some("10001".into()),
                        gid: Some("10001".into()),
                        mode: Some(0o400),
                    }),
                })
            })
            .collect()
    }

    pub async fn explained_buses(&self) -> Result<Vec<(BusInfo, Vec<String>)>, DriverError> {
        let docker = self.docker().await?;
        let (buses, _) = self
            .read("nodes", "list buses", docker, fetch_nodes, None)
            .await
            .map_err(unavailable("list buses"))?;
        let filters = HashMap::from([("label", vec!["depot.guard=true"])]);
        let options = ListServicesOptionsBuilder::new().filters(&filters).build();
        let guards: HashSet<String> = self
            .timed("list services", docker.list_services(Some(options)))
            .await
            .map_err(unavailable("list services"))?
            .into_iter()
            .filter_map(|s| s.id)
            .collect();
        let local_bus = self
            .read("info", "docker info", docker, fetch_info, None)
            .await
            .map_err(unavailable("docker info"))?
            .0
            .swarm
            .and_then(|s| s.node_id);
        let (tasks, _) = self.observed_tasks().await?;
        Ok(self.describe(buses, &guards, &tasks, local_bus.as_ref()))
    }

    fn describe(
        &self,
        buses: Vec<models::Node>,
        guards: &HashSet<String>,
        tasks: &[Task],
        local_bus: Option<&String>,
    ) -> Vec<(BusInfo, Vec<String>)> {
        const MIN_ENGINE_MAJOR: u32 = 29;
        let now = SystemClock.now_ms();
        let (key, value) = &self.node_label;
        buses
            .into_iter()
            .filter_map(|bus| {
                let id = bus.id?;
                let description = bus.description.unwrap_or_default();
                let spec = bus.spec.unwrap_or_default();
                let arch = match description
                    .platform
                    .as_ref()
                    .and_then(|p| p.architecture.as_deref())
                {
                    Some("x86_64" | "amd64") => Some(Arch::Amd64),
                    Some("aarch64" | "arm64") => Some(Arch::Arm64),
                    _ => None,
                };
                let linux =
                    description.platform.as_ref().and_then(|p| p.os.as_deref()) == Some("linux");
                let engine_version = description
                    .engine
                    .as_ref()
                    .and_then(|e| e.engine_version.clone());
                let engine_ok = engine_version
                    .as_deref()
                    .and_then(|v| v.split('.').next()?.parse::<u32>().ok())
                    .is_some_and(|major| major >= MIN_ENGINE_MAJOR);
                let status = bus.status.unwrap_or_default();
                let said = |text: String| Some(text).filter(|t| !t.is_empty());
                let engine = EngineInfo {
                    version: engine_version,
                    os: description.platform.as_ref().and_then(|p| p.os.clone()),
                    arch: description
                        .platform
                        .as_ref()
                        .and_then(|p| p.architecture.clone()),
                    role: spec.role.as_ref().map(ToString::to_string).and_then(said),
                    state: status
                        .state
                        .as_ref()
                        .map(ToString::to_string)
                        .and_then(said),
                    availability: spec
                        .availability
                        .as_ref()
                        .map(ToString::to_string)
                        .and_then(said),
                    addr: status.addr.clone().and_then(said),
                    manager: bus.manager_status.as_ref().and_then(|m| {
                        if m.leader == Some(true) {
                            Some("leader".to_owned())
                        } else {
                            m.reachability
                                .as_ref()
                                .map(ToString::to_string)
                                .and_then(said)
                        }
                    }),
                };
                let availability = match status.state {
                    Some(NodeState::READY) => match spec.availability {
                        Some(NodeSpecAvailabilityEnum::ACTIVE) => Availability::Ready,
                        Some(NodeSpecAvailabilityEnum::DRAIN | NodeSpecAvailabilityEnum::PAUSE) => {
                            Availability::Draining
                        }
                        _ => Availability::Unknown,
                    },
                    Some(NodeState::DOWN | NodeState::DISCONNECTED) => Availability::Down,
                    _ => Availability::Unknown,
                };
                let spec_availability = match spec.availability {
                    Some(NodeSpecAvailabilityEnum::DRAIN) => Some("drain"),
                    Some(NodeSpecAvailabilityEnum::PAUSE) => Some("pause"),
                    _ => None,
                };
                let labels = spec.labels.clone().unwrap_or_default();
                let mut guarded = ResourceRequest::default();
                let mut reserved = ResourceRequest::default();
                for task in tasks.iter().filter(|t| t.node_id.as_ref() == Some(&id)) {
                    if !on_a_bus(task) {
                        continue;
                    }
                    let sum = if task.service_id.as_ref().is_some_and(|s| guards.contains(s)) {
                        &mut guarded
                    } else {
                        &mut reserved
                    };
                    let r = seat_reservation(task);
                    sum.nano_cpus = sum.nano_cpus.saturating_add(r.nano_cpus);
                    sum.memory_bytes = sum.memory_bytes.saturating_add(r.memory_bytes);
                }
                let has = description.resources.unwrap_or_default();
                let advertised: i64 = has
                    .generic_resources
                    .iter()
                    .flatten()
                    .map(|r| {
                        let counted = r
                            .discrete_resource_spec
                            .as_ref()
                            .filter(|d| d.kind.as_deref() == Some(GPU_RESOURCE))
                            .and_then(|d| d.value);
                        let named = r
                            .named_resource_spec
                            .as_ref()
                            .filter(|n| n.kind.as_deref() == Some(GPU_RESOURCE));
                        counted.unwrap_or_else(|| i64::from(named.is_some()))
                    })
                    .sum();
                let guard_service = guarded;
                let is_local = local_bus == Some(&id);
                let guarded = held_back(guard_service, self.reserve, is_local);
                let capacity = |total: Option<i64>, guard: u64| {
                    total
                        .and_then(|t| u64::try_from(t).ok())
                        .unwrap_or(0)
                        .saturating_sub(guard)
                };
                let mut why = Vec::new();
                if spec.labels.as_ref().and_then(|l| l.get(key)) != Some(value) {
                    why.push(format!("no bus label {key}={value}"));
                }
                if !engine_ok {
                    why.push(format!("Docker Engine older than {MIN_ENGINE_MAJOR}"));
                }
                if !linux {
                    why.push("not a Linux bus".to_string());
                }
                if arch.is_none() {
                    why.push("unsupported CPU architecture".to_string());
                }
                why.extend(self.role_reason(
                    description.hostname.as_deref().unwrap_or_default(),
                    is_local,
                ));
                let bus = BusInfo {
                    hostname: description.hostname.unwrap_or_default(),
                    platform: Platform {
                        arch: arch.unwrap_or_default(),
                    },
                    eligible: why.is_empty(),
                    ineligible_reasons: why.clone(),
                    availability,
                    total: ResourceRequest {
                        nano_cpus: capacity(has.nano_cpus, guarded.nano_cpus),
                        memory_bytes: capacity(has.memory_bytes, guarded.memory_bytes),
                    },
                    reserved: Some(reserved),
                    observed_at_ms: now,
                    host: labels.get("depot.host").cloned(),
                    availability_reason: availability_reason(spec_availability, &labels),
                    disk: disk_from_labels(&labels),
                    labels: Vec::new(),
                    exclusive: Vec::new(),
                    hardware: None,
                    engine: Some(engine),
                    declared: None,
                    gpus: Gpus {
                        total: u32::try_from(advertised).unwrap_or(0),
                        ..Gpus::default()
                    },
                    load: None,
                    held_back: None,
                    guard: Some(guard_service),
                    hosts_coordinator: is_local,
                    driver: None,
                    disk_note: None,
                    disk_cache_bytes: None,
                    queues: Vec::new(),
                    lent_to: Vec::new(),
                    id,
                };
                Some((bus, why))
            })
            .collect()
    }

    pub async fn fleet_services(&self) -> Result<Vec<FleetService>, DriverError> {
        use models::TaskState as S;
        let services = self
            .timed("list services", self.docker().await?.list_services(None))
            .await
            .map_err(unavailable("list services"))?;
        let tasks = self.tasks(None).await?;
        let mut found: Vec<FleetService> = services
            .into_iter()
            .filter_map(|service| {
                let id = service.id?;
                let spec = service.spec?;
                let name = spec.name?;
                let labels = spec.labels.unwrap_or_default();
                let guard = labels.get("depot.guard").is_some_and(|v| v == "true");
                if !guard && (!name.starts_with("depot-") || self.ours(Some(&labels))) {
                    return None;
                }
                let own: Vec<&Task> = tasks
                    .iter()
                    .filter(|t| t.service_id.as_deref() == Some(id.as_str()))
                    .collect();
                let running = own
                    .iter()
                    .filter(|t| state_of(t) == Some(S::RUNNING))
                    .count();
                let mut failed: Vec<String> = Vec::new();
                for task in own
                    .iter()
                    .filter(|t| matches!(state_of(t), Some(S::FAILED | S::REJECTED | S::ORPHANED)))
                {
                    let why = task
                        .status
                        .as_ref()
                        .and_then(|s| s.err.clone())
                        .filter(|e| !e.is_empty())
                        .unwrap_or_else(|| "failed".to_string());
                    if !failed.contains(&why) {
                        failed.push(why);
                    }
                }
                Some(FleetService {
                    name,
                    running: u32::try_from(running).unwrap_or(u32::MAX),
                    failed,
                })
            })
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }

    async fn change_labels(&self, hostname: &str, add: bool) -> Result<(), DriverError> {
        let docker = self.docker().await?;
        let buses = self
            .timed("list buses", docker.list_nodes(None))
            .await
            .map_err(unavailable("list buses"))?;
        let bus = buses
            .into_iter()
            .filter(|n| {
                n.description
                    .as_ref()
                    .and_then(|d| d.hostname.as_deref())
                    .is_some_and(|name| name.eq_ignore_ascii_case(hostname))
            })
            .max_by_key(|n| {
                let ready = n.status.as_ref().and_then(|s| s.state) == Some(NodeState::READY);
                (ready, n.created_at.clone())
            })
            .ok_or_else(|| {
                DriverError::new(
                    DriverErrorKind::Rejected,
                    format!("no bus named {hostname}"),
                )
            })?;
        let id = bus.id.unwrap_or_default();
        let version = bus.version.and_then(|v| v.index).unwrap_or_default();
        let mut spec = bus.spec.unwrap_or_default();
        let mut labels = spec.labels.take().unwrap_or_default();
        let (key, value) = &self.node_label;
        if add {
            labels.insert(key.clone(), value.clone());
        } else {
            labels.remove(key);
        }
        spec.labels = Some(labels);
        let options = bollard::query_parameters::UpdateNodeOptionsBuilder::new()
            .version(i64::try_from(version).unwrap_or_default())
            .build();
        let docker = docker.clone();
        self.write(format!("label {hostname}"), "update node", async move {
            docker.update_node(&id, spec, options).await
        })
        .await
        .map_err(|e| failed(DriverErrorKind::Unavailable, "update node", &e))
    }

    pub async fn drop_label(&self, hostname: &str) -> Result<(), DriverError> {
        self.change_labels(hostname, false).await
    }

    /// Asks the image's registry, through the manager, whether the pinned image is there.
    pub async fn check_image(&self, reference: &str) -> Result<(), DriverError> {
        self.docker()
            .await?
            .inspect_registry_image(reference, None)
            .await
            .map(drop)
            .map_err(|e| failed(DriverErrorKind::Rejected, "ask the registry", &e))
    }

    fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }

    fn placement_wait(&self) -> Option<String> {
        self.placement_wait
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn stale_reads(&self) -> Vec<(String, u64)> {
        let mut stale: Vec<(String, u64)> = self
            .stale
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|(_, at)| at.elapsed() <= self.stale_limit)
            .map(|(call, at)| {
                (
                    call.clone(),
                    u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX),
                )
            })
            .collect();
        stale.sort();
        stale
    }

    fn not_yet_listed(&self) -> HashSet<String> {
        self.not_yet_listed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn read_logs(
        &self,
        name: &str,
        after_seq: u64,
        max_bytes: u32,
        tail: Option<u32>,
    ) -> Result<(Vec<LogChunk>, bool), DriverError> {
        let Some(service) = self.service(name).await? else {
            return Ok((Vec::new(), false));
        };
        if !self.ours(labels_of(&service)) {
            return Ok((Vec::new(), false));
        }
        const LOG_TIMEOUT: Duration = Duration::from_secs(30);
        let options = match tail {
            Some(lines) => LogsOptionsBuilder::new()
                .stdout(true)
                .stderr(true)
                .tail(&lines.to_string())
                .build(),
            None => LogsOptionsBuilder::new().stdout(true).stderr(true).build(),
        };
        let mut stream = self.docker().await?.service_logs(name, Some(options));
        let read = async {
            let mut chunks: Vec<LogChunk> = Vec::new();
            let mut cut = false;
            let mut left = max_bytes as usize;
            let mut seen = 0u64;
            while let Some(item) = stream.next().await {
                let item = match item {
                    Err(e)
                        if e.to_string()
                            .contains("invalid multiplexed frame header: [3,") =>
                    {
                        tracing::warn!(service = %name, error = %e, "the manager ended the output with an error frame, so the output ends there");
                        if seen + 1 > after_seq {
                            chunks.push(LogChunk {
                                seq: seen + 1,
                                stream: LogStream::Stderr,
                                data: "depot: the manager ended the output with an error, so the rest of it is lost\n".into(),
                                at_ms: SystemClock.now_ms(),
                            });
                        }
                        break;
                    }
                    item => item.map_err(unavailable("read logs"))?,
                };
                let (kind, bytes) = match item {
                    bollard::container::LogOutput::StdErr { message } => {
                        (LogStream::Stderr, message)
                    }
                    bollard::container::LogOutput::StdOut { message }
                    | bollard::container::LogOutput::Console { message } => {
                        (LogStream::Stdout, message)
                    }
                    bollard::container::LogOutput::StdIn { .. } => continue,
                };
                seen += 1;
                if seen <= after_seq {
                    continue;
                }
                let data = String::from_utf8_lossy(&bytes).into_owned();
                match left.checked_sub(data.len()) {
                    Some(rest) => left = rest,
                    None if chunks.is_empty() => left = 0,
                    None => {
                        cut = true;
                        break;
                    }
                }
                chunks.push(LogChunk {
                    seq: seen,
                    stream: kind,
                    data,
                    at_ms: SystemClock.now_ms(),
                });
            }
            Ok((chunks, cut))
        };
        tokio::time::timeout(LOG_TIMEOUT, read).await.map_err(|_| {
            DriverError::new(
                DriverErrorKind::Unavailable,
                format!("the output of {name} did not arrive in time"),
            )
        })?
    }
}

#[async_trait]
impl Driver for SwarmDriver {
    fn capabilities(&self) -> Capabilities {
        self.declared
    }

    fn take_slowest_call(&self) -> Option<(String, u64)> {
        self.slowest_call
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    fn readings(&self) -> Health {
        Health {
            calls: self.calls(),
            slowest_call: self
                .slowest_call
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            stale_reads: self.stale_reads(),
            not_yet_listed: self.not_yet_listed(),
            placement_wait: self.placement_wait(),
        }
    }

    fn set_bus_roles(&self, roles: Vec<(String, Role)>) {
        *self.roles.lock().unwrap_or_else(|e| e.into_inner()) = roles
            .into_iter()
            .map(|(name, role)| (name.to_ascii_lowercase(), role))
            .collect();
    }

    async fn gate_bus(&self, hostname: &str, open: bool) -> Result<(), DriverError> {
        self.change_labels(hostname, open).await
    }

    async fn health(&self) -> Result<String, DriverError> {
        let docker = self.docker().await?;
        self.kick("nodes", docker, fetch_nodes);
        self.kick("services", docker, fetch_services);
        self.kick("tasks", docker, fetch_tasks);
        let (info, info_started) = self
            .read("info", "docker info", docker, fetch_info, None)
            .await
            .map_err(unavailable("docker info"))?;
        *self
            .pass_info
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((info.clone(), info_started));
        let version = info.server_version.unwrap_or_default();
        let manager = info.swarm.is_some_and(|s| {
            s.local_node_state == Some(models::LocalNodeState::ACTIVE)
                && s.control_available == Some(true)
        });
        if !manager {
            return Err(DriverError::new(
                DriverErrorKind::Unavailable,
                format!("Docker Engine {version} is not an active Swarm manager"),
            ));
        }
        Ok(format!("Docker Engine {version}, Swarm manager"))
    }

    async fn buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        Ok(self
            .explained_buses()
            .await?
            .into_iter()
            .map(|(w, _)| w)
            .collect())
    }

    async fn other_coordinator_services(&self) -> Result<Vec<String>, DriverError> {
        let services = self
            .timed("list services", self.docker().await?.list_services(None))
            .await
            .map_err(unavailable("list services"))?;
        Ok(services
            .iter()
            .filter(|s| {
                let targets = s
                    .spec
                    .as_ref()
                    .and_then(|spec| spec.task_template.as_ref())
                    .and_then(|task| task.container_spec.as_ref())
                    .and_then(|container| container.secrets.as_ref())
                    .into_iter()
                    .flatten()
                    .filter_map(|secret| secret.file.as_ref()?.name.as_deref());
                looks_like_another_coordinator(
                    labels_of(s)
                        .into_iter()
                        .flat_map(|l| l.keys().map(String::as_str)),
                    targets,
                )
            })
            .filter_map(|s| s.spec.as_ref()?.name.clone())
            .collect())
    }

    async fn fleet(&self) -> Result<FleetObservation, DriverError> {
        let docker = self.docker().await?;
        self.calls.fetch_add(1, Ordering::Relaxed);
        let handed = self
            .pass_info
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .filter(|(_, started)| started.elapsed() <= self.stale_limit);
        let (buses, services, info, tasks) = tokio::join!(
            self.read("nodes", "list buses", docker, fetch_nodes, None),
            self.read("services", "list services", docker, fetch_services, None),
            async {
                match handed {
                    Some(handed) => Ok(handed),
                    None => {
                        self.read("info", "docker info", docker, fetch_info, None)
                            .await
                    }
                }
            },
            self.observed_tasks(),
        );
        let (buses, _) = buses.map_err(unavailable("list buses"))?;
        let (services, services_started) = services.map_err(unavailable("list services"))?;
        let local_bus = info
            .map_err(unavailable("docker info"))?
            .0
            .swarm
            .and_then(|s| s.node_id);
        let (tasks, tasks_started) = tasks?;
        self.judge_placement(services_started.min(tasks_started));
        let ready: HashSet<String> = buses
            .iter()
            .filter(|n| n.status.as_ref().and_then(|s| s.state) == Some(NodeState::READY))
            .filter_map(|n| n.id.clone())
            .collect();
        let guards: HashSet<String> = services
            .iter()
            .filter(|s| {
                labels_of(s)
                    .and_then(|l| l.get("depot.guard"))
                    .is_some_and(|v| v == "true")
            })
            .filter_map(|s| s.id.clone())
            .collect();
        let buses = self
            .describe(buses, &guards, &tasks, local_bus.as_ref())
            .into_iter()
            .map(|(w, _)| w)
            .collect();
        let mut live = HashSet::new();
        let mut seen = Vec::new();
        for service in services.iter().filter(|s| self.ours(labels_of(s))) {
            let Some(name) = service.spec.as_ref().and_then(|s| s.name.as_deref()) else {
                continue;
            };
            live.insert(name.to_string());
            let own: Vec<Task> = tasks
                .iter()
                .filter(|t| t.service_id == service.id)
                .cloned()
                .collect();
            seen.push(observation(name, labels_of(service), latest(&own), &ready));
        }
        let mut removed: BTreeMap<String, Vec<Task>> = BTreeMap::new();
        for task in &tasks {
            let labels = container_labels(task);
            let name = labels.and_then(|l| l.get(LABEL_SERVICE));
            if let Some(name) = name.filter(|n| self.ours(labels) && !live.contains(*n)) {
                removed.entry(name.clone()).or_default().push(task.clone());
            }
        }
        for (name, left) in removed {
            if let Some(task) = latest(&left) {
                seen.push(removed_view(&name, task, &ready));
            }
        }
        Ok(FleetObservation {
            buses,
            services: seen,
        })
    }

    fn doubtful(&self, name: &str) -> Vec<String> {
        self.doubtful
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    fn remember_doubtful(&self, name: &str, buses: Vec<String>) {
        self.doubtful
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(name.to_string())
            .or_insert(buses);
    }

    async fn launch(&self, spec: &Launch) -> Result<(), DriverError> {
        let name = spec.name();
        let rejected = |why: &str| DriverError::new(DriverErrorKind::Rejected, why);
        if spec.fleet != self.fleet {
            return Err(rejected("the service belongs to another fleet"));
        }
        if !spec.image.contains("@sha256:") {
            return Err(rejected("the image is not pinned by digest"));
        }
        let lacking = self
            .declared
            .lacks(Needs::of(spec))
            .or_else(|| (spec.bus.is_none() && !self.declared.own_queue).then_some("own_queue"));
        if let Some(what) = lacking {
            return Err(rejected(&format!("this driver does not declare {what}")));
        }
        let (Ok(nano_cpus), Ok(memory)) = (
            i64::try_from(spec.resources.nano_cpus),
            i64::try_from(spec.resources.memory_bytes),
        ) else {
            return Err(rejected("the resource request is out of range"));
        };
        let Ok(reserved_memory) = i64::try_from(spec.seat_reservation().memory_bytes) else {
            return Err(rejected("the resource request is out of range"));
        };
        let labels: HashMap<String, String> = spec.labels().into_iter().collect();
        let mut container_labels = labels.clone();
        container_labels.insert(LABEL_SERVICE.into(), name.clone());
        self.make_secrets(spec).await?;
        let secrets = self.secrets(spec).await?;
        let service = models::ServiceSpec {
            name: Some(name.clone()),
            labels: Some(labels),
            mode: Some(ServiceSpecMode {
                replicated_job: Some(ServiceSpecModeReplicatedJob {
                    max_concurrent: Some(1),
                    total_completions: Some(1),
                }),
                ..Default::default()
            }),
            task_template: Some(TaskSpec {
                container_spec: Some(TaskSpecContainerSpec {
                    image: Some(spec.image.clone()),
                    // Replaces the image's entrypoint, so the argv runs as it was given.
                    command: Some(spec.command.clone()),
                    env: Some(spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect()),
                    labels: Some(container_labels),
                    secrets: Some(secrets),
                    mounts: Some(
                        spec.binds
                            .iter()
                            .map(|(source, target)| Mount {
                                typ: Some(MountType::BIND),
                                source: Some(source.clone()),
                                target: Some(target.clone()),
                                ..Default::default()
                            })
                            .chain(spec.caches.iter().map(|cache| {
                                Mount {
                                    typ: Some(MountType::VOLUME),
                                    source: Some(cache.volume.clone()),
                                    target: Some(cache.target.clone()),
                                    read_only: Some(false),
                                    volume_options: Some(MountVolumeOptions {
                                        labels: Some(HashMap::from([
                                            (LABEL_MANAGED.to_string(), "true".to_string()),
                                            (LABEL_FLEET.to_string(), self.fleet.clone()),
                                            (
                                                if cache.volume.starts_with(WORK_VOLUME_PREFIX) {
                                                    "depot.work"
                                                } else if cache
                                                    .volume
                                                    .starts_with(KEEP_VOLUME_PREFIX)
                                                {
                                                    "depot.keep"
                                                } else {
                                                    "depot.cache"
                                                }
                                                .to_string(),
                                                "true".to_string(),
                                            ),
                                        ])),
                                        driver_config: cache.options.as_ref().map(|options| {
                                            MountVolumeOptionsDriverConfig {
                                                name: Some("local".into()),
                                                options: Some(
                                                    options.clone().into_iter().collect(),
                                                ),
                                            }
                                        }),
                                        ..Default::default()
                                    }),
                                    ..Default::default()
                                }
                            }))
                            .collect(),
                    ),
                    init: Some(true),
                    // A setuid program in the image gains nothing.
                    privileges: Some(TaskSpecContainerSpecPrivileges {
                        no_new_privileges: Some(true),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                resources: Some(TaskSpecResources {
                    limits: Some(Limit {
                        nano_cpus: Some(nano_cpus),
                        memory_bytes: Some(memory),
                        pids: Some(i64::from(spec.pids_limit)),
                    }),
                    reservations: Some(ResourceObject {
                        nano_cpus: Some(nano_cpus),
                        memory_bytes: Some(reserved_memory),
                        generic_resources: (spec.gpus > 0).then(|| {
                            vec![models::GenericResourcesInner {
                                discrete_resource_spec: Some(
                                    models::GenericResourcesInnerDiscreteResourceSpec {
                                        kind: Some(GPU_RESOURCE.into()),
                                        value: Some(i64::from(spec.gpus)),
                                    },
                                ),
                                named_resource_spec: None,
                            }]
                        }),
                    }),
                    // Without this a passenger gets as much swap again as its memory limit.
                    swap_bytes: Some(0),
                    ..Default::default()
                }),
                restart_policy: Some(TaskSpecRestartPolicy {
                    condition: Some(TaskSpecRestartPolicyConditionEnum::NONE),
                    ..Default::default()
                }),
                placement: Some(TaskSpecPlacement {
                    constraints: Some(
                        [format!(
                            "node.labels.{}=={}",
                            self.node_label.0, self.node_label.1
                        )]
                        .into_iter()
                        .chain(spec.bus.iter().map(|id| format!("node.id=={id}")))
                        .collect(),
                    ),
                    platforms: Some(vec![models::Platform {
                        architecture: Some(swarm_arch(spec.platform.arch).into()),
                        os: Some("linux".into()),
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let key = format!("create service {name}");
        let unsure = self
            .unsure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        if unsure && self.service(&name).await?.is_some() {
            return Err(DriverError::new(
                DriverErrorKind::AlreadyExists,
                format!("create {name}: it was made by the earlier create"),
            ));
        }
        let docker = self.docker().await?.clone();
        let Err(e) = self
            .write(key, "create service", async move {
                docker.create_service(service, None).await.map(drop)
            })
            .await
        else {
            return Ok(());
        };
        let kind = match status_code(&e) {
            Some(409) => {
                // Taken: ours to adopt, or somebody else's to leave alone.
                match self.service(&name).await? {
                    Some(there) if !self.ours(labels_of(&there)) => DriverErrorKind::NotOwned,
                    _ => DriverErrorKind::AlreadyExists,
                }
            }
            Some(400) => DriverErrorKind::Rejected,
            Some(503) => DriverErrorKind::Unavailable,
            // A create has come back `DeadlineExceeded` for a service that then ran.
            _ => DriverErrorKind::Ambiguous,
        };
        Err(failed(kind, &format!("create {name}"), &e))
    }

    /// A removed service whose task record is still there reads as not finished: the stop is not
    /// confirmed, and whatever the record says now is the removal's doing.
    async fn inspect(&self, name: &str) -> Result<Option<Observation>, DriverError> {
        let Some(service) = self.service(name).await? else {
            let left = self.lingering(name).await?;
            let Some(task) = latest(&left) else {
                return Ok(None);
            };
            return Ok(Some(removed_view(name, task, &self.ready_buses().await?)));
        };
        let labels = labels_of(&service);
        if !self.ours(labels) {
            return Ok(None);
        }
        let tasks = self.tasks(service.id.as_deref()).await?;
        Ok(Some(observation(
            name,
            labels,
            latest(&tasks),
            &self.ready_buses().await?,
        )))
    }

    async fn list_owned(&self) -> Result<Vec<Observation>, DriverError> {
        let filters = HashMap::from([(
            "label",
            vec![
                format!("{LABEL_MANAGED}=true"),
                format!("{LABEL_FLEET}={}", self.fleet),
            ],
        )]);
        let options = ListServicesOptionsBuilder::new().filters(&filters).build();
        let services = self
            .timed(
                "list services",
                self.docker().await?.list_services(Some(options)),
            )
            .await
            .map_err(unavailable("list services"))?;
        let tasks = self.tasks(None).await?;
        let ready = self.ready_buses().await?;
        Ok(services
            .iter()
            // The manager's filter is not what ownership rests on.
            .filter(|s| self.ours(labels_of(s)))
            .filter_map(|s| {
                let name = s.spec.as_ref()?.name.as_deref()?;
                let own: Vec<Task> = tasks
                    .iter()
                    .filter(|t| t.service_id == s.id)
                    .cloned()
                    .collect();
                Some(observation(name, labels_of(s), latest(&own), &ready))
            })
            .collect())
    }

    async fn output(
        &self,
        name: &str,
        after_seq: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DriverError> {
        let (chunks, truncated) = self.read_logs(name, after_seq, max_bytes, None).await?;
        Ok(LogPage { chunks, truncated })
    }

    async fn tail(&self, name: &str, lines: u32) -> Result<Vec<LogChunk>, DriverError> {
        Ok(self.read_logs(name, 0, 4 << 20, Some(lines)).await?.0)
    }

    async fn prepare(&self, image: &str, bus_id: &str) -> Result<Pull, DriverError> {
        let digest = image.rsplit(':').next().unwrap_or_default();
        let name = format!(
            "depot-{}-pull-{}-{}",
            self.fleet,
            digest.chars().take(12).collect::<String>(),
            bus_id.chars().take(12).collect::<String>()
        );
        let docker = self.docker().await?;
        let Some(service) = self.service(&name).await? else {
            let labels = HashMap::from([
                (LABEL_MANAGED.to_string(), "true".to_string()),
                (LABEL_FLEET.to_string(), self.fleet.clone()),
                ("depot.prepull".to_string(), "true".to_string()),
            ]);
            let spec = models::ServiceSpec {
                name: Some(name.clone()),
                labels: Some(labels.clone()),
                mode: Some(ServiceSpecMode {
                    replicated_job: Some(ServiceSpecModeReplicatedJob {
                        max_concurrent: Some(1),
                        total_completions: Some(1),
                    }),
                    ..Default::default()
                }),
                task_template: Some(TaskSpec {
                    container_spec: Some(TaskSpecContainerSpec {
                        image: Some(image.to_string()),
                        command: Some(vec!["true".to_string()]),
                        labels: Some(labels),
                        ..Default::default()
                    }),
                    restart_policy: Some(TaskSpecRestartPolicy {
                        condition: Some(TaskSpecRestartPolicyConditionEnum::NONE),
                        ..Default::default()
                    }),
                    placement: Some(TaskSpecPlacement {
                        constraints: Some(vec![format!("node.id=={bus_id}")]),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            };
            return match self
                .timed("create service", docker.create_service(spec, None))
                .await
            {
                Ok(_) => Ok(Pull::Pulling),
                Err(e) if status_code(&e) == Some(409) => Ok(Pull::Pulling),
                Err(e) => Err(failed(
                    DriverErrorKind::Rejected,
                    &format!("create {name}"),
                    &e,
                )),
            };
        };
        if !self.ours(labels_of(&service)) {
            return Err(DriverError::new(
                DriverErrorKind::NotOwned,
                format!("{name} is not this fleet's service"),
            ));
        }
        let tasks = self.tasks(service.id.as_deref()).await?;
        let Some(task) = latest(&tasks) else {
            return Ok(Pull::Pulling);
        };
        let err = task
            .status
            .as_ref()
            .and_then(|s| s.err.clone())
            .unwrap_or_default();
        let refused = [
            "no such image",
            "pull",
            "manifest",
            "denied",
            "unauthorized",
        ]
        .iter()
        .any(|word| err.to_lowercase().contains(word));
        let pull = match state_of(task) {
            Some(models::TaskState::COMPLETE) => Pull::Pulled,
            Some(models::TaskState::FAILED | models::TaskState::REJECTED) if refused => {
                Pull::Failed(err)
            }
            Some(models::TaskState::FAILED | models::TaskState::REJECTED) => Pull::Pulled,
            _ => return Ok(Pull::Pulling),
        };
        let _ = self
            .timed("remove service", docker.delete_service(&name))
            .await;
        Ok(pull)
    }

    async fn settle_work_volumes(&self) -> Result<(), DriverError> {
        for (hostname, host) in &self.engines {
            if self
                .work_volumes_scanned
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(hostname)
                || self.engine_backed_off(hostname)
            {
                continue;
            }
            let filters = HashMap::from([(
                "label",
                vec![
                    "depot.work=true".to_string(),
                    format!("{LABEL_MANAGED}=true"),
                    format!("{LABEL_FLEET}={}", self.fleet),
                ],
            )]);
            let listed = match Docker::connect_with_host(host) {
                Ok(engine) => {
                    tokio::time::timeout(
                        ENGINE_CALL_TIMEOUT,
                        engine.list_volumes(Some(
                            ListVolumesOptionsBuilder::new().filters(&filters).build(),
                        )),
                    )
                    .await
                }
                Err(e) => Ok(Err(e)),
            };
            let Ok(Ok(listed)) = listed else {
                self.engine_answered(hostname, false);
                continue;
            };
            self.engine_answered(hostname, true);
            let known: HashSet<String> = self
                .work_volumes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .values()
                .map(|work| work.volume.clone())
                .collect();
            let ours = |labels: &HashMap<String, String>| {
                labels.get(LABEL_MANAGED).is_some_and(|v| v == "true")
                    && labels.get(LABEL_FLEET) == Some(&self.fleet)
            };
            let candidates: Vec<(String, String)> = listed
                .volumes
                .unwrap_or_default()
                .into_iter()
                .filter(|v| ours(&v.labels) && !known.contains(&v.name))
                .filter_map(|v| {
                    Some((v.name.strip_prefix(WORK_VOLUME_PREFIX)?.to_string(), v.name))
                })
                .collect();
            if !candidates.is_empty() {
                let live: HashSet<String> = self
                    .timed("list services", self.docker().await?.list_services(None))
                    .await
                    .map_err(unavailable("list services"))?
                    .iter()
                    .filter_map(|s| labels_of(s)?.get(LABEL_TRIP).cloned())
                    .collect();
                for (trip, volume) in candidates.into_iter().filter(|(a, _)| !live.contains(a)) {
                    self.work_volumes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(
                            format!("{WORK_VOLUME_PREFIX}{trip}@{hostname}"),
                            WorkVolume {
                                volume,
                                bus_ids: vec![hostname.clone()],
                                mounted: true,
                            },
                        );
                }
            }
            self.work_volumes_scanned
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(hostname.clone());
        }
        let pending: Vec<String> = self
            .work_volumes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        let mut first_failure = None;
        for name in pending {
            if self.service(&name).await?.is_some() {
                continue;
            }
            if let Err(e) = self.drop_work_volume(&name).await {
                first_failure.get_or_insert(e);
            }
        }
        first_failure.map_or(Ok(()), Err)
    }

    async fn reap(&self, leftover: &Leftover) -> Result<(), DriverError> {
        let (bus, container) = (leftover.bus.as_str(), leftover.container.as_str());
        let Some(host) = self.engines.get(bus) else {
            return Err(DriverError::new(
                DriverErrorKind::Rejected,
                format!("fleet.bus_engines has no address for {bus}"),
            ));
        };
        let engine =
            Docker::connect_with_host(host).map_err(unavailable("connect to the bus's engine"))?;
        let found = engine
            .inspect_container(container, None)
            .await
            .map_err(unavailable("inspect the container"))?;
        let labels = found.config.and_then(|c| c.labels);
        if !self.ours(labels.as_ref()) {
            return Err(DriverError::new(
                DriverErrorKind::NotOwned,
                format!("{container} is not this fleet's container; it was left alone"),
            ));
        }
        let options = RemoveContainerOptionsBuilder::new().force(true).build();
        engine
            .remove_container(container, Some(options))
            .await
            .map_err(unavailable("remove the container"))
    }

    async fn sweep(&self) -> Result<Vec<Leftover>, DriverError> {
        let docker = self.docker().await?;
        let live: HashSet<String> = self
            .timed("list services", docker.list_services(None))
            .await
            .map_err(unavailable("list services"))?
            .into_iter()
            .filter_map(|s| s.id)
            .collect();
        let hostnames: HashMap<String, String> = self
            .timed("list buses", docker.list_nodes(None))
            .await
            .map_err(unavailable("list buses"))?
            .into_iter()
            .filter_map(|n| Some((n.id?, n.description?.hostname?)))
            .collect();
        Ok(self
            .tasks(None)
            .await?
            .into_iter()
            .filter(|t| self.ours(container_labels(t)) && on_a_bus(t))
            .filter(|t| !t.service_id.as_ref().is_some_and(|s| live.contains(s)))
            .filter_map(|t| {
                let service = container_labels(&t)?.get(LABEL_SERVICE)?.clone();
                let bus = t.node_id?;
                let container = t.status?.container_status?.container_id?;
                (!container.is_empty()).then(|| Leftover {
                    service,
                    bus: hostnames.get(&bus).cloned().unwrap_or(bus),
                    container,
                })
            })
            .collect())
    }

    async fn stop(&self, name: &str) -> Result<(), DriverError> {
        if let Some(service) = self.service(name).await? {
            if !self.ours(labels_of(&service)) {
                return Err(DriverError::new(
                    DriverErrorKind::NotOwned,
                    format!("{name} is not this fleet's service; it was left alone"),
                ));
            }
            let tasks = self.tasks(service.id.as_deref()).await?;
            if let Some(trip) = labels_of(&service).and_then(|l| l.get(LABEL_TRIP)) {
                let bus_ids: Vec<String> = tasks.iter().filter_map(|t| t.node_id.clone()).collect();
                let volume = format!("{WORK_VOLUME_PREFIX}{trip}");
                let mounted = service
                    .spec
                    .as_ref()
                    .and_then(|spec| spec.task_template.as_ref())
                    .and_then(|task| task.container_spec.as_ref())
                    .and_then(|container| container.mounts.as_ref())
                    .into_iter()
                    .flatten()
                    .any(|mount| mount.source.as_deref() == Some(volume.as_str()));
                self.work_volumes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(
                        name.to_string(),
                        WorkVolume {
                            volume,
                            bus_ids,
                            mounted,
                        },
                    );
            }
            let ready = self.ready_buses().await?;
            let away: Vec<String> = tasks
                .iter()
                .filter(|t| on_a_bus(t))
                .filter_map(|t| t.node_id.clone())
                .filter(|n| !ready.contains(n))
                .collect();
            if !away.is_empty() {
                self.doubtful
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(name.to_string(), away);
            }
            let containers = self.running_containers(&tasks).await?;
            if !containers.is_empty() {
                self.stopping
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .entry(name.to_string())
                    .or_insert_with(|| Stopping {
                        since: tokio::time::Instant::now(),
                        containers,
                    });
            }
            let docker = self.docker().await?.clone();
            let owned = name.to_string();
            let deleted = self
                .write(
                    format!("remove service {name}"),
                    "remove service",
                    async move { docker.delete_service(&owned).await },
                )
                .await;
            if let Err(e) = deleted {
                if status_code(&e) != Some(404) {
                    return Err(failed(
                        DriverErrorKind::Ambiguous,
                        &format!("remove {name}"),
                        &e,
                    ));
                }
            }
            // Now, not only once the task record goes: a passenger already journalled as over is not
            // asked about again, and its token would stay. The last step below tries once more.
            if let Err(e) = self.drop_secrets(name).await {
                tracing::warn!(service = %name, error = %e, "could not delete its secrets yet");
            }
        }
        if !self.lingering(name).await?.is_empty() {
            return Err(DriverError::new(
                DriverErrorKind::Ambiguous,
                format!("{name} is removed but its task is not confirmed stopped"),
            ));
        }
        self.engines_confirm(name).await?;
        let ready = self.ready_buses().await?;
        {
            let mut doubtful = self.doubtful.lock().unwrap_or_else(PoisonError::into_inner);
            if doubtful
                .get(name)
                .is_some_and(|buses| buses.iter().any(|n| !ready.contains(n)))
            {
                return Err(DriverError::new(
                    DriverErrorKind::Ambiguous,
                    format!(
                        "{name} is removed but its bus is not ready, so the stop is unconfirmed"
                    ),
                ));
            }
            doubtful.remove(name);
        }
        self.drop_work_volume(name).await?;
        self.drop_secrets(name).await
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_flight_whose_task_died_counts_as_no_flight_793() {
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let slot = super::Slot {
            flight: Some(super::Flight { outcome: receiver }),
            ..Default::default()
        };
        assert!(slot.running());
        drop(sender);
        assert!(!slot.running());
    }

    use super::*;

    #[test]
    fn the_default_cancel_limit_outlasts_the_stop_grace_by_a_minute() {
        let limit = Duration::from_secs(
            busfactory_depot_core::config::DepotConfig::default()
                .limits
                .cancel_confirm_seconds,
        );
        assert!(
            limit >= STOP_GRACE + Duration::from_secs(60),
            "{limit:?} against a grace of {STOP_GRACE:?}"
        );
    }
}
