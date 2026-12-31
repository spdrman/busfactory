use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;

use crate::api::ParcelInfo;
use crate::bus::{Availability, BusInfo, Platform};
use crate::clock::{Clock, FakeClock};
use crate::driver::{
    looks_like_another_coordinator, Capabilities, Delivery, Driver, DriverError, DriverErrorKind,
    FleetObservation, Health, Launch, Leftover, LogPage, Needs, Observation, PendingReason, Pull,
    TaskState, CONTRACT,
};
use crate::report::{FinalReport, LogChunk, LogStream, Termination};
use crate::resources::ResourceRequest;
use sha2::{Digest, Sha256};

pub struct FakeDriver {
    clock: Arc<FakeClock>,
    state: Arc<Mutex<State>>,
    caps: Capabilities,
}

#[derive(Default)]
struct State {
    buses: Vec<BusInfo>,
    services: BTreeMap<String, Service>,
    unavailable: bool,
    next_create: Option<DriverErrorKind>,
    lose_request: bool,
    creates: usize,
    stuck: Vec<String>,
    removals: usize,
    stalled: bool,
    delays: std::collections::HashMap<&'static str, std::time::Duration>,
    slowest_call: Option<(String, u64)>,
    stale_reads: Vec<(String, u64)>,
    not_yet_listed: std::collections::HashSet<String>,
    calls: u64,
    pulls: BTreeMap<(String, String), Pull>,
    failing_pulls: bool,
    pull_calls: usize,
    leftovers: Vec<Leftover>,
    removed_containers: Vec<(String, String)>,
    container_removal_refused: bool,
    removals_fail: bool,
    work_settles: usize,
    halting: Vec<String>,
    halted: Vec<String>,
    resumers: Vec<std::task::Waker>,
    doubtful: BTreeMap<String, Vec<String>>,
    foreign: Vec<(String, Vec<String>, Vec<String>)>,
    labels_dropped: Vec<String>,
    owning: Option<String>,
    created: BTreeMap<String, usize>,
    ended: BTreeMap<String, FinalReport>,
    spool_full: bool,
    tracking: bool,
    residue: BTreeSet<String>,
}

struct Service {
    spec: Launch,
    task: TaskState,
    bus: Option<String>,
    exit_code: Option<i32>,
    oom: Option<bool>,
    logs: Vec<LogChunk>,
    assigned_gpus: Vec<String>,
    started_ms: u64,
    finished_ms: u64,
    termination: Termination,
    signal: Option<i32>,
    lost_logs: bool,
    parcels: Vec<ParcelInfo>,
    missing: Vec<String>,
}

impl Service {
    fn report(&self) -> Option<FinalReport> {
        matches!(self.task, TaskState::Complete | TaskState::Failed).then(|| FinalReport {
            ticket_id: self.spec.ticket_id,
            trip_id: self.spec.trip_id,
            termination: self.termination,
            command_exit_code: (self.termination == Termination::Exited)
                .then_some(self.exit_code)
                .flatten(),
            signal: self.signal,
            started_at_ms: self.started_ms,
            finished_at_ms: self.finished_ms,
            last_log_seq: self.logs.len() as u64,
            logs_truncated: self.lost_logs,
            parcels: self.parcels.clone(),
            missing_parcels: self.missing.clone(),
            oom_killed: false,
            peak_memory_bytes: None,
            peak_anon_bytes: None,
            cpu_usec: None,
            memory_stall_percent: None,
            refault_bytes: None,
            message: None,
            collection_error: None,
            cache: None,
            keep: None,
        })
    }
}

impl State {
    fn owns(&self, spec: &Launch) -> bool {
        self.owning
            .as_deref()
            .is_none_or(|fleet| fleet == spec.fleet)
    }

    fn reserved(&self, bus: &str) -> ResourceRequest {
        self.services
            .values()
            .filter(|s| s.bus.as_deref() == Some(bus))
            .filter(|s| {
                let down = self.buses.iter().any(|w| {
                    w.id == bus
                        && matches!(w.availability, Availability::Down | Availability::Unknown)
                });
                matches!(s.task, TaskState::Starting | TaskState::Running)
                    || (down && matches!(s.task, TaskState::Orphaned | TaskState::Unknown))
            })
            .fold(ResourceRequest::default(), |sum, s| ResourceRequest {
                nano_cpus: sum.nano_cpus + s.spec.seat_reservation().nano_cpus,
                memory_bytes: sum.memory_bytes + s.spec.seat_reservation().memory_bytes,
            })
    }

    fn gpus_used(&self, bus: &str) -> u32 {
        self.services
            .values()
            .filter(|s| s.bus.as_deref() == Some(bus))
            .filter(|s| matches!(s.task, TaskState::Starting | TaskState::Running))
            .map(|s| s.spec.gpus)
            .sum()
    }

    fn place(&mut self) {
        let pending: Vec<String> = self
            .services
            .iter()
            .filter(|(_, s)| matches!(s.task, TaskState::Pending(_)))
            .map(|(n, _)| n.clone())
            .collect();
        for name in pending {
            let (want, platform, gpus) = {
                let s = &self.services[&name].spec;
                (s.seat_reservation(), s.platform, s.gpus)
            };
            let pinned: Vec<&str> = self.services[&name]
                .spec
                .bus
                .iter()
                .map(String::as_str)
                .collect();
            let candidates: Vec<&BusInfo> = self
                .buses
                .iter()
                .filter(|w| {
                    w.availability == Availability::Ready && w.could_fit(&want, platform, &[], gpus)
                })
                .filter(|w| pinned.iter().all(|id| *id == w.id))
                .collect();
            let chosen = candidates.iter().find(|w| {
                let used = self.reserved(&w.id);
                gpus + self.gpus_used(&w.id) <= w.gpus.total
                    && want.fits(&ResourceRequest {
                        nano_cpus: w.total.nano_cpus.saturating_sub(used.nano_cpus),
                        memory_bytes: w.total.memory_bytes.saturating_sub(used.memory_bytes),
                    })
            });
            let (task, bus) = match chosen {
                Some(w) => (TaskState::Running, Some(w.id.clone())),
                None if candidates.is_empty() => {
                    (TaskState::Pending(PendingReason::NoSuitableBus), None)
                }
                None => (
                    TaskState::Pending(PendingReason::InsufficientResources),
                    None,
                ),
            };
            if let Some(s) = self.services.get_mut(&name) {
                s.task = task;
                s.bus = bus;
            }
        }
    }

    fn observe(name: &str, s: &Service) -> Observation {
        Observation {
            name: name.to_string(),
            labels: s.spec.labels(),
            task: s.task,
            bus_id: s.bus.clone(),
            exit_code: s.exit_code,
            message: match s.task {
                TaskState::Pending(PendingReason::InsufficientResources) => {
                    Some("no suitable node (insufficient resources)".into())
                }
                TaskState::Pending(PendingReason::NoSuitableBus) => Some("no suitable node".into()),
                _ => None,
            },
            oom_killed: s.oom,
            gpus: s.assigned_gpus.clone(),
        }
    }
}

impl FakeDriver {
    pub fn new(clock: Arc<FakeClock>) -> Self {
        Self {
            clock,
            state: Arc::new(Mutex::new(State::default())),
            caps: Capabilities {
                name: "fake",
                stop_grace_ms: 120_000,
                contract: CONTRACT,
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

    pub fn owning(self, fleet: &str) -> Self {
        self.lock().owning = Some(fleet.to_string());
        self
    }

    pub fn tracking_residue(self) -> Self {
        self.lock().tracking = true;
        self
    }

    pub fn with_capabilities(mut self, caps: Capabilities) -> Self {
        self.caps = caps;
        self
    }

    pub fn rebuilt(&self) -> Self {
        self.lock().doubtful.clear();
        Self {
            clock: self.clock.clone(),
            state: self.state.clone(),
            caps: self.caps,
        }
    }

    pub fn plant_foreign_job(&self, spec: &Launch) {
        let now = self.clock.now_ms();
        self.lock().services.insert(
            spec.name(),
            Service::new(spec.clone(), TaskState::Running, now),
        );
    }

    pub fn side_effects_of(&self, name: &str) -> usize {
        self.lock().created.get(name).copied().unwrap_or(0)
    }

    pub fn is_running(&self, name: &str) -> bool {
        self.lock()
            .services
            .get(name)
            .is_some_and(|s| matches!(s.task, TaskState::Starting | TaskState::Running))
    }

    pub fn final_report(&self, name: &str) -> Option<FinalReport> {
        let state = self.lock();
        match state.services.get(name) {
            Some(s) => s.report(),
            None => state.ended.get(name).cloned(),
        }
    }

    pub fn finish_signalled(&self, name: &str, signal: i32) {
        let now = self.clock.now_ms();
        let mut state = self.lock();
        if let Some(s) = state.services.get_mut(name) {
            s.task = TaskState::Failed;
            s.exit_code = None;
            s.termination = Termination::Signalled;
            s.signal = Some(signal);
            s.finished_ms = now;
        }
        state.place();
    }

    pub fn produce(&self, name: &str, files: &[(&str, &[u8])], unmatched: &[&str]) {
        if let Some(s) = self.lock().services.get_mut(name) {
            s.parcels = files
                .iter()
                .map(|(path, bytes)| {
                    let sha256: String = Sha256::digest(bytes)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    ParcelInfo {
                        id: sha256.clone(),
                        name: (*path).to_string(),
                        size: bytes.len() as u64,
                        sha256,
                    }
                })
                .collect();
            s.missing = unmatched.iter().map(|p| (*p).to_string()).collect();
        }
    }

    pub fn residue(&self) -> Vec<String> {
        self.lock().residue.iter().cloned().collect()
    }

    pub fn records(&self) -> String {
        let state = self.lock();
        let specs: Vec<&Launch> = state.services.values().map(|s| &s.spec).collect();
        format!("{specs:?} {:?}", state.ended)
    }

    pub fn set_spool_full(&self, full: bool) {
        self.lock().spool_full = full;
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn buses_of(&self, state: &State) -> Vec<BusInfo> {
        let now = self.clock.now_ms();
        state
            .buses
            .iter()
            .map(|w| BusInfo {
                reserved: Some(state.reserved(&w.id)),
                observed_at_ms: now,
                ..w.clone()
            })
            .collect()
    }

    fn up(&self) -> Result<MutexGuard<'_, State>, DriverError> {
        let mut state = self.lock();
        state.calls += 1;
        let now = self.clock.now_ms();
        let mut expired = false;
        for s in state.services.values_mut() {
            let due = s
                .spec
                .deadline_ms
                .is_some_and(|d| now >= s.started_ms.saturating_add(d));
            if due && matches!(s.task, TaskState::Starting | TaskState::Running) {
                s.task = TaskState::Failed;
                s.termination = Termination::TimedOut;
                s.finished_ms = now;
                expired = true;
            }
        }
        if expired {
            state.place();
        }
        if state.unavailable {
            return Err(DriverError::new(
                DriverErrorKind::Unavailable,
                "fake manager is unavailable",
            ));
        }
        Ok(state)
    }

    pub fn add_foreign_service(&self, name: &str, label_keys: &[&str], secret_targets: &[&str]) {
        self.lock().foreign.push((
            name.into(),
            label_keys.iter().map(|k| k.to_string()).collect(),
            secret_targets.iter().map(|t| t.to_string()).collect(),
        ));
    }

    pub fn add_bus(&self, id: &str, total: ResourceRequest) {
        let mut state = self.lock();
        state.buses.push(BusInfo {
            id: id.into(),
            hostname: id.into(),
            platform: Platform::default(),
            eligible: true,
            ineligible_reasons: Vec::new(),
            availability: Availability::Ready,
            total,
            reserved: None,
            observed_at_ms: self.clock.now_ms(),
            host: None,
            availability_reason: None,
            disk: None,
            labels: Vec::new(),
            exclusive: Vec::new(),
            hardware: None,
            engine: None,
            declared: None,
            gpus: Default::default(),
            guard: None,
            held_back: None,
            hosts_coordinator: false,
            driver: None,
            disk_note: None,
            disk_cache_bytes: None,
            load: None,
        });
        state.place();
    }

    pub fn set_disk(&self, id: &str, free: u64, total: u64) {
        let mut state = self.lock();
        for w in state.buses.iter_mut().filter(|w| w.id == id) {
            w.disk = Some(crate::bus::DiskInfo {
                free: Some(free),
                total: Some(total),
                ..Default::default()
            });
        }
    }

    pub fn set_gpus(&self, id: &str, total: u32) {
        let mut state = self.lock();
        if let Some(w) = state.buses.iter_mut().find(|w| w.id == id) {
            w.gpus.total = total;
        }
    }

    pub fn assign_gpus(&self, name: &str, gpus: &[&str]) {
        if let Some(s) = self.lock().services.get_mut(name) {
            s.assigned_gpus = gpus.iter().map(|g| (*g).into()).collect();
        }
    }

    pub fn remove_bus(&self, id: &str) {
        self.lock().buses.retain(|w| w.id != id);
    }

    pub fn set_availability(&self, id: &str, availability: Availability) {
        for bus in self.lock().buses.iter_mut().filter(|w| w.id == id) {
            bus.availability = availability;
        }
    }

    pub fn set_removals_fail(&self, fail: bool) {
        self.lock().removals_fail = fail;
    }

    pub fn add_bus_info(&self, bus: BusInfo) {
        let mut state = self.lock();
        state.buses.push(bus);
        state.place();
    }

    pub fn set_label_present(&self, id: &str, present: bool) {
        Self::label(&mut self.lock(), |bus| bus.id == id, present);
    }

    fn label(state: &mut State, wanted: impl Fn(&BusInfo) -> bool, present: bool) {
        const NO_LABEL: &str = "no bus label depot.enabled=true";
        for bus in state.buses.iter_mut().filter(|bus| wanted(bus)) {
            bus.ineligible_reasons.retain(|reason| reason != NO_LABEL);
            if !present {
                bus.ineligible_reasons.push(NO_LABEL.to_owned());
            }
            bus.eligible = bus.ineligible_reasons.is_empty();
        }
    }

    pub fn labels_dropped(&self) -> Vec<String> {
        self.lock().labels_dropped.clone()
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.lock().unavailable = unavailable;
    }

    pub fn set_not_yet_listed(&self, names: &[&str]) {
        self.lock().not_yet_listed = names.iter().map(|n| (*n).to_string()).collect();
    }

    pub fn set_stale_reads(&self, reads: &[(&str, u64)]) {
        self.lock().stale_reads = reads
            .iter()
            .map(|(call, age_ms)| ((*call).to_string(), *age_ms))
            .collect();
    }

    pub fn delay(&self, call: &'static str, by: std::time::Duration) {
        self.lock().delays.insert(call, by);
    }

    fn lag(&self, call: &'static str) {
        let Some(by) = self.lock().delays.get(call).copied() else {
            return;
        };
        std::thread::sleep(by);
        let ms = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        let mut state = self.lock();
        if state
            .slowest_call
            .as_ref()
            .is_none_or(|(_, slowest)| ms > *slowest)
        {
            state.slowest_call = Some((call.to_string(), ms));
        }
    }

    pub fn set_stalled(&self, stalled: bool) {
        self.lock().stalled = stalled;
    }

    pub fn stick_removal(&self, name: &str) {
        self.lock().stuck.push(name.to_string());
    }

    pub fn unstick_removal(&self, name: &str) {
        self.lock().stuck.retain(|n| n != name);
    }

    pub fn lose_service(&self, name: &str) {
        let mut state = self.lock();
        state.stuck.retain(|n| n != name);
        state.services.remove(name);
    }

    pub fn halt_after_removing(&self, name: &str) {
        self.lock().halting.push(name.to_string());
    }

    pub fn resume_removals(&self) {
        let mut state = self.lock();
        state.halting.clear();
        state.halted.clear();
        for resumer in std::mem::take(&mut state.resumers) {
            resumer.wake();
        }
    }

    pub fn doubtful_buses(&self, name: &str) -> Vec<String> {
        self.lock().doubtful.get(name).cloned().unwrap_or_default()
    }

    pub fn forget_doubtful(&self) {
        self.lock().doubtful.clear();
    }

    pub fn api_calls(&self) -> u64 {
        self.lock().calls
    }

    pub fn work_settles(&self) -> usize {
        self.lock().work_settles
    }

    pub fn removals(&self) -> usize {
        self.lock().removals
    }

    pub fn set_leftover(&self, service: &str, bus: &str, container: &str) {
        self.lock().leftovers.push(Leftover {
            service: service.into(),
            bus: bus.into(),
            container: container.into(),
        });
    }

    pub fn refuse_container_removal(&self) {
        self.lock().container_removal_refused = true;
    }

    pub fn containers_removed(&self) -> Vec<(String, String)> {
        self.lock().removed_containers.clone()
    }

    pub fn has_service(&self, name: &str) -> bool {
        self.lock().services.contains_key(name)
    }

    async fn stall(&self) {
        if self.lock().stalled {
            std::future::pending::<()>().await;
        }
    }

    pub fn lose_next_launch_request(&self) {
        self.lock().lose_request = true;
    }

    pub fn fail_next_create(&self, kind: DriverErrorKind) {
        self.lock().next_create = Some(kind);
    }

    pub fn fail_pulls(&self) {
        self.lock().failing_pulls = true;
    }

    pub fn pulls(&self) -> Vec<((String, String), Pull)> {
        self.lock().pulls.clone().into_iter().collect()
    }

    pub fn pull_calls(&self) -> usize {
        self.lock().pull_calls
    }

    pub fn creates(&self) -> usize {
        self.lock().creates
    }

    pub fn spec(&self, name: &str) -> Option<Launch> {
        self.lock().services.get(name).map(|s| s.spec.clone())
    }

    pub fn finish(&self, name: &str, exit_code: i32) {
        let now = self.clock.now_ms();
        let mut state = self.lock();
        if let Some(s) = state.services.get_mut(name) {
            s.task = if exit_code == 0 {
                TaskState::Complete
            } else {
                TaskState::Failed
            };
            s.exit_code = Some(exit_code);
            s.termination = Termination::Exited;
            s.finished_ms = now;
        }
        state.place();
    }

    pub fn set_task(&self, name: &str, task: TaskState, oom_killed: Option<bool>) {
        let mut state = self.lock();
        if let Some(s) = state.services.get_mut(name) {
            s.task = task;
            s.oom = oom_killed;
        }
        state.place();
    }

    pub fn push_log(&self, name: &str, data: &str) {
        self.push_stream(name, LogStream::Stdout, data);
    }

    pub fn push_stream(&self, name: &str, stream: LogStream, data: &str) {
        let at_ms = self.clock.now_ms();
        let mut state = self.lock();
        let full = state.spool_full;
        if let Some(s) = state.services.get_mut(name) {
            if full {
                s.lost_logs = true;
                return;
            }
            let seq = s.logs.len() as u64 + 1;
            s.logs.push(LogChunk {
                seq,
                stream,
                data: data.into(),
                at_ms,
            });
        }
    }
}

impl Service {
    fn new(spec: Launch, task: TaskState, now: u64) -> Self {
        Self {
            spec,
            task,
            bus: None,
            exit_code: None,
            oom: None,
            logs: Vec::new(),
            assigned_gpus: Vec::new(),
            started_ms: now,
            finished_ms: 0,
            termination: Termination::Exited,
            signal: None,
            lost_logs: false,
            parcels: Vec::new(),
            missing: Vec::new(),
        }
    }
}

impl FakeDriver {
    fn exact_bus(&self, name: &str) -> Result<(), DriverError> {
        let state = self.lock();
        let near = state
            .buses
            .iter()
            .any(|w| w.hostname.eq_ignore_ascii_case(name));
        let exact = state.buses.iter().any(|w| w.hostname == name);
        if near && !exact {
            return Err(DriverError::new(
                DriverErrorKind::Rejected,
                format!("no bus named {name}"),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl Driver for FakeDriver {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    async fn gate_bus(&self, hostname: &str, open: bool) -> Result<(), DriverError> {
        self.exact_bus(hostname)?;
        let mut state = self.lock();
        if !open {
            state.labels_dropped.push(hostname.to_owned());
        }
        Self::label(&mut state, |bus| bus.hostname == hostname, open);
        Ok(())
    }

    async fn health(&self) -> Result<String, DriverError> {
        self.lag("health");
        self.up().map(|_| "fake driver".to_string())
    }

    async fn buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        self.stall().await;
        let state = self.up()?;
        Ok(self.buses_of(&state))
    }

    async fn other_coordinator_services(&self) -> Result<Vec<String>, DriverError> {
        Ok(self
            .up()?
            .foreign
            .iter()
            .filter(|(_, labels, targets)| {
                looks_like_another_coordinator(
                    labels.iter().map(String::as_str),
                    targets.iter().map(String::as_str),
                )
            })
            .map(|(name, _, _)| name.clone())
            .collect())
    }

    async fn fleet(&self) -> Result<FleetObservation, DriverError> {
        self.stall().await;
        self.lag("fleet_observation");
        let state = self.up()?;
        Ok(FleetObservation {
            buses: self.buses_of(&state),
            services: state
                .services
                .iter()
                .filter(|(_, s)| state.owns(&s.spec))
                .map(|(n, s)| State::observe(n, s))
                .collect(),
        })
    }

    async fn launch(&self, spec: &Launch) -> Result<(), DriverError> {
        let mut state = self.up()?;
        let caps = self.caps;
        let lacks = caps
            .lacks(Needs::of(spec))
            .or_else(|| (spec.bus.is_none() && !caps.own_queue).then_some("a named bus"));
        if let Some(what) = lacks {
            return Err(DriverError::new(
                DriverErrorKind::Rejected,
                format!("this driver cannot run a job that needs {what}"),
            ));
        }
        if std::mem::take(&mut state.lose_request) {
            return Err(DriverError::new(
                DriverErrorKind::Ambiguous,
                "injected: the request was lost before it was placed",
            ));
        }
        let fail = state.next_create.take();
        if let Some(kind) = fail.filter(|k| *k != DriverErrorKind::Ambiguous) {
            return Err(DriverError::new(kind, "injected create failure"));
        }
        let name = spec.name();
        if state.services.contains_key(&name) {
            return Err(DriverError::new(
                DriverErrorKind::AlreadyExists,
                format!("{name} exists"),
            ));
        }
        state.creates += 1;
        *state.created.entry(name.clone()).or_default() += 1;
        if state.tracking {
            let held = [format!("container:{name}"), format!("process:{name}")]
                .into_iter()
                .chain(
                    spec.secrets
                        .iter()
                        .map(|s| format!("secret:{name}:{}", s.secret)),
                )
                .chain(spec.caches.iter().map(|c| format!("cache:{}", c.volume)))
                .chain([format!("volume:depot-work-{}", spec.ticket_id.0.simple())])
                .chain((caps.delivery == Delivery::Driver).then(|| format!("stage:{name}")));
            state.residue.extend(held);
        }
        let now = self.clock.now_ms();
        state.services.insert(
            name,
            Service::new(spec.clone(), TaskState::Pending(PendingReason::Other), now),
        );
        state.place();
        match fail {
            Some(kind) => Err(DriverError::new(kind, "injected: the response was lost")),
            None => Ok(()),
        }
    }

    async fn prepare(&self, image: &str, bus_id: &str) -> Result<Pull, DriverError> {
        let mut state = self.up()?;
        state.pull_calls += 1;
        let key = (image.to_string(), bus_id.to_string());
        let next = match state.pulls.get(&key) {
            None => Pull::Pulling,
            Some(Pull::Pulling) if state.failing_pulls => Pull::Failed("pull access denied".into()),
            Some(Pull::Pulling) => Pull::Pulled,
            Some(done) => done.clone(),
        };
        state.pulls.insert(key, next.clone());
        Ok(next)
    }

    async fn sweep(&self) -> Result<Vec<Leftover>, DriverError> {
        Ok(self.up()?.leftovers.clone())
    }

    async fn reap(&self, leftover: &Leftover) -> Result<(), DriverError> {
        let (bus, container) = (leftover.bus.as_str(), leftover.container.as_str());
        let mut state = self.up()?;
        if state.container_removal_refused {
            return Err(DriverError::new(DriverErrorKind::Rejected, "refused"));
        }
        state.residue.remove(container);
        state
            .removed_containers
            .push((bus.into(), container.into()));
        state.leftovers.retain(|l| l.container != container);
        Ok(())
    }

    async fn inspect(&self, name: &str) -> Result<Option<Observation>, DriverError> {
        let state = self.up()?;
        match state.services.get(name) {
            Some(s) if !state.owns(&s.spec) => Err(DriverError::new(
                DriverErrorKind::NotOwned,
                format!("{name} belongs to another fleet"),
            )),
            found => Ok(found.map(|s| State::observe(name, s))),
        }
    }

    async fn list_owned(&self) -> Result<Vec<Observation>, DriverError> {
        let state = self.up()?;
        Ok(state
            .services
            .iter()
            .filter(|(_, s)| state.owns(&s.spec))
            .map(|(n, s)| State::observe(n, s))
            .collect())
    }

    async fn output(
        &self,
        name: &str,
        after_seq: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DriverError> {
        let state = self.up()?;
        let mut left = max_bytes as usize;
        let mut truncated = false;
        let chunks = state
            .services
            .get(name)
            .map(|s| s.logs.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|c| c.seq > after_seq)
            .take_while(|c| {
                let fits = left.checked_sub(c.data.len()).map(|n| left = n).is_some();
                truncated |= !fits;
                fits
            })
            .cloned()
            .collect();
        Ok(LogPage { chunks, truncated })
    }

    async fn tail(&self, name: &str, lines: u32) -> Result<Vec<LogChunk>, DriverError> {
        let state = self.up()?;
        let logs = state
            .services
            .get(name)
            .map(|s| s.logs.as_slice())
            .unwrap_or_default();
        Ok(logs[logs.len().saturating_sub(lines as usize)..].to_vec())
    }

    fn take_slowest_call(&self) -> Option<(String, u64)> {
        self.lock().slowest_call.take()
    }

    fn readings(&self) -> Health {
        let state = self.lock();
        Health {
            calls: state.calls,
            slowest_call: state.slowest_call.clone(),
            stale_reads: state.stale_reads.clone(),
            not_yet_listed: state.not_yet_listed.clone(),
            placement_wait: (!state.stale_reads.is_empty())
                .then(|| "waiting for an answer from the manager".into()),
        }
    }

    fn doubtful(&self, name: &str) -> Vec<String> {
        self.doubtful_buses(name)
    }

    fn remember_doubtful(&self, name: &str, buses: Vec<String>) {
        self.lock().doubtful.insert(name.to_string(), buses);
    }

    async fn settle_work_volumes(&self) -> Result<(), DriverError> {
        self.lock().work_settles += 1;
        Ok(())
    }

    async fn stop(&self, name: &str) -> Result<(), DriverError> {
        let halt = {
            let mut state = self.up()?;
            state.removals += 1;
            if state
                .services
                .get(name)
                .is_some_and(|s| !state.owns(&s.spec))
            {
                return Err(DriverError::new(
                    DriverErrorKind::NotOwned,
                    format!("{name} belongs to another fleet"),
                ));
            }
            if state.removals_fail {
                return Err(DriverError::new(
                    DriverErrorKind::Unavailable,
                    "fake removal is stuck",
                ));
            }
            if state.stuck.iter().any(|n| n == name) {
                return Err(DriverError::new(
                    DriverErrorKind::Ambiguous,
                    format!("{name} is removed but its task is not confirmed stopped"),
                ));
            }
            let answering = |state: &State, bus: &str| {
                state.buses.iter().any(|w| {
                    w.id == bus
                        && !matches!(w.availability, Availability::Down | Availability::Unknown)
                })
            };
            let away: Vec<String> = state
                .services
                .get(name)
                .and_then(|s| s.bus.clone())
                .filter(|w| state.buses.iter().any(|x| &x.id == w) && !answering(&state, w))
                .into_iter()
                .collect();
            if !away.is_empty() {
                state.doubtful.insert(name.to_string(), away);
            }
            if let Some(gone) = state.services.remove(name) {
                if let Some(report) = gone.report() {
                    state.ended.insert(name.to_string(), report);
                }
                if state.tracking {
                    state.residue.retain(|held| {
                        ![
                            format!("container:{name}"),
                            format!("process:{name}"),
                            format!("stage:{name}"),
                        ]
                        .contains(held)
                            && !held.starts_with(&format!("secret:{name}:"))
                    });
                    state.leftovers.push(Leftover {
                        service: name.to_string(),
                        bus: gone.bus.clone().unwrap_or_default(),
                        container: format!("volume:depot-work-{}", gone.spec.ticket_id.0.simple()),
                    });
                }
            }
            state.place();
            let unconfirmed = state
                .doubtful
                .get(name)
                .is_some_and(|buses| buses.iter().any(|n| !answering(&state, n)));
            if unconfirmed {
                return Err(DriverError::new(
                    DriverErrorKind::Ambiguous,
                    format!(
                        "{name} is removed but its bus is not ready, so the stop is unconfirmed"
                    ),
                ));
            }
            state.doubtful.remove(name);
            let halt = state.halting.iter().any(|n| n == name);
            if halt {
                state.halting.retain(|n| n != name);
                state.halted.push(name.to_string());
            }
            halt
        };
        if halt {
            std::future::poll_fn(|cx| {
                let mut state = self.lock();
                if state.halted.iter().any(|n| n == name) {
                    state.resumers.push(cx.waker().clone());
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(())
                }
            })
            .await;
        }
        Ok(())
    }
}
