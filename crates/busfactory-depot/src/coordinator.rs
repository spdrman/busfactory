use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use busfactory_depot_core::api::FleetLimits;
use busfactory_depot_core::api::{
    BusesResponse, CancelResponse, FleetStatus, HealthResponse, ListPage, ListQuery, LogPage,
    PassengerEvent, QueueBlock, QueueResponse, RetryResponse, StageResponse, Standing,
    SubmitResponse, WaitManyResponse, WaitResponse, API_VERSION, DEFAULT_LIST_LIMIT,
    MAX_LIST_LIMIT, MAX_LOG_PAGE_BYTES, MAX_WAIT_MS, MAX_WAIT_PASSENGERS,
};
use busfactory_depot_core::bus::{lender_of, BusLoad, BusQueue, DeclaredBus, DiskInfo, Hardware};
use busfactory_depot_core::cache::CacheMount;
use busfactory_depot_core::clock::Clock;
use busfactory_depot_core::config::{
    asked_labels, parse_duration_seconds, DepotConfig, DiskSlots, DiskUse, Fleet, Queue, Reloaded,
    RETRY_BRAKE_REASON,
};
use busfactory_depot_core::driver::{
    service_name, Capabilities, Delivery, Driver, DriverError, DriverErrorKind, ErrorClass,
    FleetObservation, Health, Launch, Needs, Observation, PendingReason, Pull, TaskState,
    LABEL_PASSENGER, LABEL_TRIP, MAX_TRIPS,
};
use busfactory_depot_core::error::RETRY_AFTER_SECONDS;
use busfactory_depot_core::estimates::Estimate;
use busfactory_depot_core::luggage::{unpack, LuggageLimits, LuggageManifest};
use busfactory_depot_core::report::{
    verify_report_line, FinalReport, LogChunk, LogStream, Termination, REPORT_LINE_PREFIX,
};
use busfactory_depot_core::request::{slug, BUS_LABEL, DRIVER_LABEL};
use busfactory_depot_core::resources::{
    format_bytes, format_cpu, format_memory, format_size, parse_bytes,
};
use busfactory_depot_core::target::target_of;
use busfactory_depot_core::{
    Availability, Blocker, BusFit, BusInfo, BusScore, DepotError, ErrorCode, GpuProbe, Gpus,
    OomEvidence, OutcomeKind, PassengerOutcome, PassengerRequest, PassengerState, PassengerStatus,
    Placement, Platform, ResourceRequest, TicketId, TripId,
};
use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::{watch, Notify};

use crate::audit;
use crate::auth::Principal;
use crate::backup;
use crate::journal_health;
use crate::removal;
use crate::role_lease::{self, RoleLeaseChange};
use crate::roster;
use crate::store::{self, int, internal, Record};
use crate::tuning;
use budget::{elapsed_ms, Phase};
use sha2::Digest;

mod arch_share;
mod budget;
mod cache;
mod cleaning;
mod drain;
mod drives;
mod fleet;
mod fleet_watch;
mod gc;
mod headroom;
mod luggage_objects;
mod reap;
mod routes;
mod runner;
mod seat_reservations;
mod seats;
mod series;

/// How often the loop looks at the backend when nothing wakes it.
const TICK: Duration = Duration::from_secs(1);
const GPU_REPORT_TTL_MS: u64 = 180_000;
const MEMBERSHIP_EVERY_MS: u64 = 30_000;
const STALLED_PASSES: usize = 3;
const PASS_WINDOW: usize = 200;
const MAINTAIN_WAIT_PASS_BUDGETS: u32 = 10;
const WAITS_FOR_ANSWER: &str = "waits for an answer from the manager";
const WAITS_FOR_ANSWER_AFTER_MS: u64 = 60_000;

type OverBudget = Option<(u64, busfactory_depot_core::slow_pass::SlowPass)>;
const FORCED_SETTLE: &str = "forced_settle";
const LAUNCH_QUARANTINE: &str = "quarantine:launch";
const AUTO_RETRY_BASE_MS: i64 = 30_000;
const AUTO_RETRY_WINDOW_MS: i64 = 3_600_000;

pub struct Coordinator {
    config: RwLock<Arc<DepotConfig>>,
    drivers: BTreeMap<String, Arc<dyn Driver>>,
    fleet_driver: String,
    routes: Mutex<routes::Routes>,
    bus_capabilities: Mutex<HashMap<String, Capabilities>>,
    clock: Arc<dyn Clock>,
    db: Mutex<Connection>,
    writes: Mutex<journal_health::WriteTimes>,
    journal_micros: AtomicU64,
    commits: Arc<AtomicU64>,
    observed: Mutex<Observed>,
    held_touches: Mutex<Option<Vec<TicketId>>>,
    last_heartbeat_ms: Mutex<Option<u64>>,
    recent_passes_ms: Mutex<VecDeque<u64>>,
    pass_window_ms: Mutex<VecDeque<u64>>,
    stale_reads: Mutex<Vec<(String, u64)>>,
    placement_held: Mutex<Option<(u64, String)>>,
    over_ceiling: Mutex<Option<String>>,
    state_volume: Mutex<Option<busfactory_depot_core::api::StateVolume>>,
    settled_parcel_bytes: Mutex<HashMap<String, u64>>,
    pass_seq: AtomicU64,
    phase_ran: Mutex<HashMap<Phase, u64>>,
    over_budget: Mutex<OverBudget>,
    changed: Mutex<HashMap<TicketId, watch::Sender<u64>>>,
    activity: AtomicU64,
    live: Mutex<HashMap<TicketId, u64>>,
    /// Wakes the loop early after a submission, cancel or retry.
    wake: Notify,
    backing_up: Arc<std::sync::atomic::AtomicBool>,
    /// One reconciliation at a time.
    tick: tokio::sync::Mutex<()>,
    label_changes: tokio::sync::Mutex<()>,
    /// `None` while the backend answers, else what it said.
    backend_error: Mutex<Option<String>>,
    seen_buses: Mutex<Vec<BusInfo>>,
    gpu_reports: Mutex<HashMap<String, (GpuProbe, u64)>>,
    warned: Mutex<HashMap<String, String>>,
    cooling: Mutex<HashMap<String, u64>>,
    disk_placed: Mutex<HashMap<String, u64>>,
    holding: Mutex<HashMap<String, Hold>>,
    loads: Mutex<HashMap<String, (BusLoad, u64)>>,
    disks: Mutex<HashMap<String, (u64, u64, u64)>>,
    host_disks: Mutex<HashMap<String, (u64, u64, u64)>>,
    load_history: Mutex<busfactory_depot_core::seats::LoadHistory>,
    hold_log: crate::holdback::HoldLog,
    mem_available: Mutex<HashMap<String, (u64, u64)>>,
    backoff: Mutex<busfactory_depot_core::headroom::Backoff>,
    hardware: Mutex<HashMap<String, Hardware>>,
    disk_rates: Mutex<HashMap<String, (Vec<busfactory_depot_core::io_attribution::DiskRate>, u64)>>,
    io_watch: Mutex<crate::io_watch::IoWatch>,
    readers: store::Readers,
    sampler: Mutex<series::Sampler>,
    /// What passenger tokens are made from; see [`runner`].
    runner_key: Vec<u8>,
    /// The CA handed to buses, when `server.bus_ca` names one.
    bus_ca: Option<String>,
    janitor: Mutex<Option<Arc<crate::cleanup::Janitor>>>,
    config_path: Mutex<Option<PathBuf>>,
    last_cleanup_ms: Mutex<Option<u64>>,
    live_services: Mutex<Option<(std::collections::HashSet<String>, std::time::Instant)>>,
    uncleaned: Mutex<HashMap<String, (TripId, String)>>,
    last_sweeps: Mutex<std::collections::BTreeMap<String, busfactory_depot_core::api::LastSweep>>,
    reaping: Mutex<reap::Reaping>,
    last_trim_ms: Mutex<Option<u64>>,
    pulls: Mutex<HashMap<(String, String), bool>>,
    unremoved: Mutex<HashMap<String, u64>>,
    stops_audited: Mutex<std::collections::HashSet<String>>,
    cache_swept_ms: AtomicU64,
    cache_forge_ms: AtomicU64,
    upkeep: tokio::sync::Mutex<()>,
    last_pass_ms: Mutex<Option<u64>>,
    last_membership_ms: Mutex<Option<u64>>,
    bus_watch: Mutex<busfactory_depot_core::fleet_watch::BusWatch>,
    last_restore_ms: Mutex<HashMap<String, u64>>,
    drift_since: Mutex<HashMap<String, u64>>,
    host_named: std::sync::atomic::AtomicBool,
    /// Held for the life of the coordinator; the locks go when the files close.
    _locks: Vec<File>,
}

struct TouchHold<'a>(&'a Coordinator);

impl<'a> TouchHold<'a> {
    fn hold(coordinator: &'a Coordinator) -> Self {
        *lock(&coordinator.held_touches) = Some(Vec::new());
        Self(coordinator)
    }
}

impl Drop for TouchHold<'_> {
    fn drop(&mut self) {
        let held = lock(&self.0.held_touches).take().unwrap_or_default();
        for passenger in held {
            self.0.touch(passenger);
        }
    }
}

#[derive(Default)]
struct Observed {
    confirmed: Vec<TripId>,
    gone: Vec<TripId>,
    moves: Vec<Move>,
    stopped: Vec<(Stop, PassengerOutcome)>,
    doubtful: Vec<(TripId, Vec<String>)>,
    reasons: Vec<(TripId, String)>,
    unconfirmed: Vec<(PassengerStatus, String)>,
}

struct Stop {
    passenger: PassengerStatus,
    name: String,
    intent: String,
    state: PassengerState,
    reason: String,
    outcome: PassengerOutcome,
    cool: Option<(String, u64)>,
}

struct KeptOutput {
    chunks: Vec<LogChunk>,
    truncated: bool,
    engine: String,
    seen_last: u64,
    stored: String,
}

struct Move {
    trip: TripId,
    next: PassengerState,
    reason: Option<String>,
    bus: Option<String>,
}

struct Hold {
    next_ms: u64,
    step_ms: u64,
    error: DriverError,
}

const LOAD_TTL_MS: u64 = 60_000;
const SAMPLE_WINDOW: usize = 20;
const HINT_AFTER: usize = 3;

fn resolve_queue(config: &DepotConfig, request: &PassengerRequest) -> Result<String, DepotError> {
    let mut queues: Vec<_> = config.queues().into_iter().collect();
    if let Some(name) = &request.queue {
        if queues.iter().any(|(known, _)| known == name) {
            return Ok(name.clone());
        }
        let known: Vec<_> = queues.iter().map(|(known, _)| known.as_str()).collect();
        return Err(DepotError::new(
            ErrorCode::InvalidArgument,
            format!(
                "there is no queue {name:?}; this fleet's queues are {}",
                known.join(", ")
            ),
        ));
    }
    queues.sort_by_key(|(name, queue)| (Reverse(queue.priority), name.clone()));
    let by_requires = queues.iter().find(|(_, queue)| {
        !queue.requires.is_empty() && queue.requires.iter().all(|r| request.requires.contains(r))
    });
    let by_profile = request
        .profile
        .as_deref()
        .and_then(|name| config.profiles.get(name))
        .and_then(|profile| profile.queue.clone());
    Ok(by_requires
        .map(|(name, _)| name.clone())
        .or(by_profile)
        .unwrap_or_else(|| "default".into()))
}

fn p95(peaks: &[u64]) -> u64 {
    busfactory_depot_core::estimates::p95(peaks).unwrap_or(0)
}

fn hint_from(peaks: &[u64], starved: &[u32], request: &PassengerRequest) -> Option<String> {
    if let Some(worst) = starved.iter().max() {
        return Some(format!(
            "{} of the last {} runs of passengers like this were starved of memory (up to {worst}% stalled), the request reserves {}, ask for more",
            starved.len(),
            starved.len() + peaks.len(),
            format_bytes(request.seat_reservation().memory_bytes)
        ));
    }
    (peaks.len() >= HINT_AFTER).then(|| {
        format!(
            "passengers like this peaked at {} over the last {} runs, the request reserves {}",
            format_bytes(p95(peaks)),
            peaks.len(),
            format_bytes(request.seat_reservation().memory_bytes)
        )
    })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn exclusive(path: &Path) -> Result<File, DepotError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| {
            DepotError::new(
                ErrorCode::InvalidConfig,
                format!("cannot open {}: {e}", path.display()),
            )
        })?;
    file.try_lock().map_err(|e| {
        DepotError::new(
            ErrorCode::InvalidState,
            format!(
                "another coordinator is running ({} is held: {e})",
                path.display()
            ),
        )
    })?;
    Ok(file)
}

/// The record of `passenger`, if `who` may see it.
fn owned(db: &Connection, who: &Principal, passenger: TicketId) -> Result<Record, DepotError> {
    let record = store::passenger(db, passenger)?
        .ok_or_else(|| DepotError::new(ErrorCode::NotFound, format!("no passenger {passenger}")))?;
    if !who.operator && record.passenger.principal != who.name {
        return Err(DepotError::new(
            ErrorCode::PermissionDenied,
            format!("passenger {passenger} belongs to somebody else"),
        ));
    }
    Ok(record)
}

#[derive(Clone)]
pub struct Told {
    pub state: Option<(PassengerState, u32)>,
    pub cursor: u64,
    pub ended: bool,
}

fn check_passenger_count(passengers: &[TicketId]) -> Result<(), DepotError> {
    if passengers.is_empty() || passengers.len() > MAX_WAIT_PASSENGERS {
        return Err(DepotError::new(
            ErrorCode::InvalidArgument,
            format!("wait for between 1 and {MAX_WAIT_PASSENGERS} passengers at a time"),
        ));
    }
    Ok(())
}

fn luggage_known(db: &Connection, digest: &str) -> Result<bool, DepotError> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM luggage WHERE digest = ?1)",
        [digest],
        |r| r.get(0),
    )
    .map_err(internal)
}

fn luggage_owned(db: &Connection, principal: &str, digest: &str) -> Result<bool, DepotError> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM luggage_owners WHERE digest = ?1 AND principal = ?2)",
        params![digest, principal],
        |r| r.get(0),
    )
    .map_err(internal)
}

fn grant_luggage(db: &Connection, principal: &str, digest: &str) -> Result<(), DepotError> {
    db.execute(
        "INSERT OR IGNORE INTO luggage_owners (digest, principal) VALUES (?1, ?2)",
        params![digest, principal],
    )
    .map(|_| ())
    .map_err(internal)
}

/// What changes with a state. `None` fields keep what is there.
#[derive(Default)]
struct Change<'a> {
    reason: Option<&'a str>,
    bus: Option<&'a str>,
    outcome: Option<PassengerOutcome>,
}

fn ended(kind: OutcomeKind, code: Option<ErrorCode>, message: &str) -> PassengerOutcome {
    PassengerOutcome {
        outcome: kind,
        command_exit_code: None,
        error_code: code,
        message: Some(message.to_string()),
        oom: OomEvidence::None,
    }
}

impl Coordinator {
    pub fn open(
        config: DepotConfig,
        fleet_locks: Option<&Path>,
        backend: Arc<dyn Driver>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>, DepotError> {
        Self::open_drivers(config, fleet_locks, vec![backend], clock)
    }

    pub fn open_drivers(
        config: DepotConfig,
        fleet_locks: Option<&Path>,
        given: Vec<Arc<dyn Driver>>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>, DepotError> {
        let invalid = |message: String| DepotError::new(ErrorCode::InvalidConfig, message);
        let mut drivers = BTreeMap::new();
        for driver in given {
            let name = driver.capabilities().name.to_string();
            if drivers.insert(name.clone(), driver).is_some() {
                return Err(invalid(format!("two drivers are called {name:?}")));
            }
        }
        let fleet_driver = match (&config.fleet.driver, drivers.len()) {
            (Some(name), _) => name.clone(),
            (None, 1) => drivers.keys().next().cloned().unwrap_or_default(),
            (None, _) => config.fleet_driver().to_string(),
        };
        let wanted = config
            .buses
            .values()
            .filter_map(|bus| bus.driver.as_deref())
            .chain([fleet_driver.as_str()]);
        for name in wanted {
            if !drivers.contains_key(name) {
                return Err(invalid(format!(
                    "driver {name:?} is configured but this coordinator was started without it; restart it with the driver in the config"
                )));
            }
        }
        config.validate()?;

        let dir = &config.server.state_dir;
        let make = |dir: &Path| {
            std::fs::create_dir_all(dir).map_err(|e| {
                DepotError::new(
                    ErrorCode::InvalidConfig,
                    format!("cannot create {}: {e}", dir.display()),
                )
            })
        };
        make(dir)?;
        let blobs = config.server.blob_dir();
        make(&blobs.join("luggage"))?;
        make(&blobs.join("staging"))?;
        make(&blobs.join("parcels"))?;
        make(&blobs.join("logs"))?;
        let mut locks = vec![exclusive(&dir.join("coordinator.lock"))?];
        if let Some(fleet_locks) = fleet_locks {
            make(fleet_locks)?;
            locks.push(exclusive(
                &fleet_locks.join(format!("{}.lock", config.fleet.name)),
            )?);
        }
        let mut db = store::open(&dir.join("journal.sqlite"), &config.fleet.name)?;
        store::backfill_queues(&mut db, |request| resolve_queue(&config, request))?;
        store::clamp_logs(&db, blobs)?;
        let readers = store::Readers::new(&dir.join("journal.sqlite"))?;
        // Whatever an upload left behind when the last coordinator died; the lock is ours now.
        for left in std::fs::read_dir(blobs.join("staging"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let _ = std::fs::remove_file(left.path());
        }
        let config_hash = sha2::Sha256::digest(serde_json::to_string(&config).unwrap_or_default())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if let Err(e) = audit::record_start(
            &db,
            clock.now_ms(),
            env!("CARGO_PKG_VERSION"),
            &config_hash,
            &config.fleet.name,
        ) {
            tracing::warn!(error = %e, "could not record the start in the audit");
        }
        if let Err(e) = roster::seed(
            &db,
            clock.now_ms(),
            &config.fleet.expected_buses,
            &crate::buses::removed(dir),
        ) {
            tracing::warn!(error = %e, "could not seed the bus roster");
        }
        if let Err(e) =
            role_lease::ensure(&db).and_then(|()| role_lease::lapse(&db, clock.now_ms()).map(drop))
        {
            tracing::warn!(error = %e, "could not read the role leases");
        }
        let roster_roles: Vec<_> = roster::all(&db)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|m| Some((m.hostname, m.role?)))
            .collect();
        match tuning::record_outage_on_start(&db, clock.now_ms()) {
            Ok(Some(seconds)) => {
                tracing::warn!(
                    seconds,
                    "the coordinator was down: the gap is recorded for tune"
                )
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "could not record the last outage"),
        }
        let runner_key = runner::key(dir)?;
        let bus_ca = config
            .server
            .bus_ca
            .as_ref()
            .map(|path| {
                std::fs::read_to_string(path).map_err(|e| {
                    DepotError::new(
                        ErrorCode::InvalidConfig,
                        format!("server.bus_ca {}: {e}", path.display()),
                    )
                })
            })
            .transpose()?;
        let cooling = store::cooling(&db, clock.now_ms())?;
        let backoff = Self::restored_backoff(&db, clock.now_ms())?;
        for (passenger, number, buses) in store::doubtful_removals(&db)? {
            let holder = buses.first().map_or(fleet_driver.as_str(), |bus| {
                routes::assigned_driver(&config, bus, &fleet_driver)
            });
            if let Some(driver) = drivers.get(holder) {
                driver
                    .remember_doubtful(&service_name(&config.fleet.name, passenger, number), buses);
            }
        }
        let generation = store::bump_generation(&db)?;
        tracing::info!(generation, "driver generation");
        let opened_ms = clock.now_ms();
        let commits = Arc::new(AtomicU64::new(0));
        let counted = commits.clone();
        db.commit_hook(Some(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            false
        }))
        .map_err(internal)?;
        Ok(Arc::new(Self {
            runner_key,
            bus_ca,
            sampler: Mutex::default(),
            config: RwLock::new(Arc::new(roster_roles.into_iter().fold(
                config,
                |mut c, (name, role)| {
                    c.set_bus_role(&name, role);
                    c
                },
            ))),
            drivers,
            fleet_driver,
            routes: Mutex::default(),
            clock,
            db: Mutex::new(db),
            writes: Mutex::default(),
            journal_micros: AtomicU64::new(0),
            commits,
            observed: Mutex::default(),
            held_touches: Mutex::default(),
            last_heartbeat_ms: Mutex::new(None),
            recent_passes_ms: Mutex::default(),
            pass_window_ms: Mutex::default(),
            stale_reads: Mutex::default(),
            placement_held: Mutex::default(),
            over_ceiling: Mutex::default(),
            state_volume: Mutex::default(),
            settled_parcel_bytes: Mutex::default(),
            pass_seq: AtomicU64::new(0),
            phase_ran: Mutex::default(),
            over_budget: Mutex::default(),
            changed: Mutex::default(),
            activity: AtomicU64::new(0),
            live: Mutex::default(),
            wake: Notify::new(),
            backing_up: Arc::default(),
            tick: tokio::sync::Mutex::new(()),
            label_changes: tokio::sync::Mutex::default(),
            backend_error: Mutex::new(Some("the backend has not been asked yet".into())),
            seen_buses: Mutex::default(),
            gpu_reports: Mutex::default(),
            warned: Mutex::default(),
            cooling: Mutex::new(cooling),
            disk_placed: Mutex::default(),
            holding: Mutex::default(),
            pulls: Mutex::default(),
            loads: Mutex::default(),
            disks: Mutex::default(),
            host_disks: Mutex::default(),
            load_history: Mutex::default(),
            hold_log: Default::default(),
            mem_available: Mutex::default(),
            backoff: Mutex::new(backoff),
            hardware: Mutex::default(),
            disk_rates: Mutex::default(),
            io_watch: Mutex::default(),
            readers,
            janitor: Mutex::default(),
            config_path: Mutex::default(),
            last_cleanup_ms: Mutex::default(),
            live_services: Mutex::default(),
            uncleaned: Mutex::default(),
            last_sweeps: Mutex::default(),
            reaping: Mutex::default(),
            last_trim_ms: Mutex::default(),
            unremoved: Mutex::new(HashMap::new()),
            stops_audited: Mutex::default(),
            bus_capabilities: Mutex::default(),
            cache_swept_ms: AtomicU64::new(opened_ms),
            cache_forge_ms: AtomicU64::new(opened_ms),
            upkeep: tokio::sync::Mutex::new(()),
            last_pass_ms: Mutex::new(None),
            last_membership_ms: Mutex::new(None),
            bus_watch: Mutex::default(),
            last_restore_ms: Mutex::default(),
            drift_since: Mutex::default(),
            host_named: std::sync::atomic::AtomicBool::new(false),
            _locks: locks,
        }))
    }

    pub fn record_stop(&self, signal: &str) {
        if let Err(e) = audit::record_stop(&lock(&self.db), self.clock.now_ms(), signal) {
            tracing::warn!(error = %e, "could not record the stop in the audit");
        }
    }

    pub fn audit_since(&self, from_ms: u64) -> Result<Vec<audit::Entry>, DepotError> {
        audit::since(&*self.readers.get()?, from_ms)
    }

    pub fn post_audit(&self, who: &Principal, posted: &audit::Posted) -> Result<(), DepotError> {
        if !who.operator {
            return Err(DepotError::new(
                ErrorCode::PermissionDenied,
                "only an operator token writes to the audit",
            ));
        }
        let db = lock(&self.db);
        let now = self.clock.now_ms();
        if posted.kind == "restart_intent" {
            let reason = posted.detail["reason"]
                .as_str()
                .unwrap_or("no reason given");
            return audit::record_intent(&db, now, &who.name, reason);
        }
        if !posted.kind.starts_with("bus_") && posted.kind != "doctor_fix" {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "{:?} is not a kind a client may post: bus_*, doctor_fix or restart_intent",
                    posted.kind
                ),
            ));
        }
        audit::record(
            &db,
            now,
            &who.name,
            &posted.kind,
            &posted.subject,
            posted.detail.clone(),
        )
    }

    pub fn roster(&self) -> Result<Vec<roster::Member>, DepotError> {
        roster::all(&*self.readers.get()?)
    }

    fn operator_naming_a_host(who: &Principal, name: &str) -> Result<(), DepotError> {
        if !who.operator {
            return Err(DepotError::new(
                ErrorCode::PermissionDenied,
                "only an operator token changes a bus",
            ));
        }
        let plain = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !plain {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("{name:?} must be a host name (letters, digits, `.`, `_`, `-`)"),
            ));
        }
        Ok(())
    }

    pub(crate) async fn bus_named(
        &self,
        name: &str,
        must_exist: bool,
    ) -> Result<String, DepotError> {
        let live = self.live_buses(None).await.ok();
        if let Some(buses) = &live {
            if let Some(bus) = buses
                .iter()
                .find(|bus| bus.hostname.eq_ignore_ascii_case(name))
            {
                return Ok(bus.hostname.clone());
            }
            let mut shown = buses.iter().filter(|bus| {
                bus.host
                    .as_deref()
                    .is_some_and(|host| host.eq_ignore_ascii_case(name))
            });
            if let (Some(bus), None) = (shown.next(), shown.next()) {
                return Ok(bus.hostname.clone());
            }
        }
        let config = self.config();
        let mut known: Vec<String> = live
            .iter()
            .flatten()
            .map(|bus| bus.hostname.clone())
            .collect();
        known.extend(self.roster()?.into_iter().map(|member| member.hostname));
        known.extend(config.fleet.expected_buses.iter().cloned());
        known.extend(config.buses.keys().cloned());
        if let Some(found) = known.iter().find(|bus| bus.eq_ignore_ascii_case(name)) {
            return Ok(found.clone());
        }
        if must_exist && live.is_some() {
            let mut listed: Vec<String> = Vec::new();
            for bus in known {
                if !listed.iter().any(|seen| seen.eq_ignore_ascii_case(&bus)) {
                    listed.push(bus);
                }
            }
            listed.sort_by_key(|bus| bus.to_ascii_lowercase());
            let said = if listed.is_empty() {
                "there are no buses".to_owned()
            } else {
                format!("the buses are {}", listed.join(", "))
            };
            return Err(DepotError::new(
                ErrorCode::NotFound,
                format!("no bus named {name}; {said}"),
            ));
        }
        Ok(name.to_owned())
    }

    pub async fn set_role(
        &self,
        who: &Principal,
        name: &str,
        change: &roster::RoleChange,
    ) -> Result<(), DepotError> {
        Self::operator_naming_a_host(who, name)?;
        let name = self.bus_named(name, false).await?;
        self.change_role(who, &name, change, None).await
    }

    async fn change_role(
        &self,
        who: &Principal,
        name: &str,
        change: &roster::RoleChange,
        lease: Option<&RoleLeaseChange>,
    ) -> Result<(), DepotError> {
        use busfactory_depot_core::config::Role;
        let hostname = match self.live_buses(Some(name)).await {
            Ok(buses) if !buses.iter().any(|w| w.hostname.eq_ignore_ascii_case(name)) => {
                let mut named = buses.iter().filter(|w| {
                    w.host
                        .as_deref()
                        .is_some_and(|host| host.eq_ignore_ascii_case(name))
                });
                named
                    .next()
                    .filter(|_| named.next().is_none())
                    .map(|w| w.hostname.clone())
            }
            _ => None,
        };
        let name = hostname.as_deref().unwrap_or(name);
        if change.role == Role::Bus && self.config().server.reserve.is_none() {
            let buses = self.live_buses(Some(name)).await.map_err(|e| {
                DepotError::new(
                    ErrorCode::ManagerUnavailable,
                    format!("the manager cannot be asked, so it is not known whether {name} runs the coordinator: {}", e.message),
                )
            })?;
            if buses
                .iter()
                .any(|w| w.hosts_coordinator && w.hostname.eq_ignore_ascii_case(name))
            {
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!("{name} runs the coordinator, so it can only be a bus together with server.reserve: set server.reserve first"),
                ));
            }
        }
        let _labels = self.label_changes.lock().await;
        {
            let db = lock(&self.db);
            let now = self.clock.now_ms();
            let tx = db.unchecked_transaction().map_err(internal)?;
            let held = match lease {
                Some(_) => Some(self.held_before_lease(&tx, name)?),
                None => None,
            };
            roster::set_role(&tx, now, name, change, &who.name)?;
            match lease.zip(held) {
                Some((lease, held)) => role_lease::grant(&tx, now, name, lease, held, &who.name)?,
                None => role_lease::release(&tx, name, change.role)?,
            }
            tx.commit().map_err(internal)?;
            let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
            let mut next = (**current).clone();
            next.set_bus_role(name, change.role);
            *current = Arc::new(next);
        }
        if change.role == Role::Control {
            self.bus_driver(name)
                .gate_bus(name, false)
                .await
                .map_err(|e| DepotError::new(ErrorCode::ManagerUnavailable, e.message))?;
        }
        self.wake.notify_one();
        Ok(())
    }

    pub async fn lease_role(
        &self,
        who: &Principal,
        name: &str,
        lease: &RoleLeaseChange,
    ) -> Result<(), DepotError> {
        Self::operator_naming_a_host(who, name)?;
        let name = self.bus_named(name, false).await?;
        let name = name.as_str();
        if lease.for_seconds == 0 || lease.for_seconds > role_lease::MAX_LEASE_SECONDS {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "a role lease lasts from 1 second to {} hours",
                    role_lease::MAX_LEASE_SECONDS / 3600
                ),
            ));
        }
        let change = roster::RoleChange {
            role: lease.role,
            why: lease.why.clone(),
        };
        self.change_role(who, name, &change, Some(lease)).await
    }

    fn held_before_lease(
        &self,
        db: &Connection,
        name: &str,
    ) -> Result<role_lease::Held, DepotError> {
        if let Some(held) = role_lease::held(db, name)? {
            return Ok(held);
        }
        let member = roster::all(db)?
            .into_iter()
            .find(|m| m.hostname.eq_ignore_ascii_case(name));
        let in_roster = member.as_ref().and_then(|m| m.role);
        let in_force = self
            .config()
            .bus_roles()
            .find(|(bus, _)| bus.eq_ignore_ascii_case(name))
            .map(|(_, role)| role);
        Ok(role_lease::Held {
            role: in_roster.or(in_force),
            role_from_file: in_roster.is_none() && in_force.is_some(),
            standing: member.map(|m| m.standing),
            standing_kept: true,
        })
    }

    async fn end_lapsed_role_leases(&self) {
        {
            let db = lock(&self.db);
            let lapsed = match role_lease::lapse(&db, self.clock.now_ms()) {
                Ok(lapsed) => lapsed,
                Err(e) => {
                    tracing::warn!(error = %e, "could not end the role leases that ran out");
                    return;
                }
            };
            for (name, role) in lapsed {
                let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
                let mut next = (**current).clone();
                match role {
                    Some(role) => next.set_bus_role(&name, role),
                    None => next
                        .buses
                        .iter_mut()
                        .filter(|(bus, _)| bus.eq_ignore_ascii_case(&name))
                        .for_each(|(_, bus)| bus.role = None),
                }
                *current = Arc::new(next);
                self.wake.notify_one();
            }
        }
        let Ok(_labels) = self.label_changes.try_lock() else {
            return;
        };
        let pending = role_lease::pending_labels(&lock(&self.db)).unwrap_or_default();
        for (name, label) in pending {
            let applied = if label == "restore" {
                self.bus_driver(&name).gate_bus(&name, true).await
            } else {
                self.bus_driver(&name).gate_bus(&name, false).await
            };
            let told = format!("role lease label {name}");
            match applied {
                Ok(()) => {
                    self.settled(&told);
                    if let Err(e) = role_lease::label_set(&lock(&self.db), &name) {
                        tracing::warn!(error = %e, bus = %name, "could not close the role lease after its label was set");
                    }
                }
                Err(e) if self.news(&told, &e.message) => {
                    tracing::warn!(error = %e.message, bus = %name, "the bus label for the end of its role lease is not set yet, trying again every pass")
                }
                Err(_) => {}
            }
        }
    }

    pub async fn set_bus(
        &self,
        who: &Principal,
        name: &str,
        change: &roster::BusChange,
    ) -> Result<usize, DepotError> {
        Self::operator_naming_a_host(who, name)?;
        let name = self.bus_named(name, true).await?;
        let name = name.as_str();
        if change.standing == roster::Standing::In {
            let config = self.config();
            let by_role = config.bus_roles().any(|(bus, role)| {
                role == busfactory_depot_core::config::Role::Control
                    && bus.eq_ignore_ascii_case(name)
            });
            let by_host = self.live_buses(Some(name)).await.is_ok_and(|buses| {
                buses
                    .iter()
                    .any(|w| w.hostname.eq_ignore_ascii_case(name) && config.is_control(w))
            });
            if by_role || by_host {
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!("{name} is a control bus, so it cannot be added to the roster: give it buses.{name}.role = \"bus\" together with server.reserve first"),
                ));
            }
        }
        let draining = change.standing == roster::Standing::Maintenance && !change.now;
        let _pass = match draining {
            true => {
                let patience = Duration::from_millis(self.config().limits.pass_budget_ms)
                    * MAINTAIN_WAIT_PASS_BUDGETS;
                let held = tokio::time::timeout(patience, self.tick.lock()).await;
                Some(held.map_err(|_| {
                    DepotError::new(
                        ErrorCode::CoordinatorUnavailable,
                        format!(
                            "a reconcile pass is still running after {} s, so {name} was not changed; try again in a minute, or use --now to skip the wait",
                            patience.as_secs()
                        ),
                    )
                })?)
            }
            false => None,
        };
        let _labels = self.label_changes.lock().await;
        {
            let db = lock(&self.db);
            let tx = db.unchecked_transaction().map_err(internal)?;
            roster::set(
                &tx,
                self.clock.now_ms(),
                name,
                change.standing,
                &change.why,
                &who.name,
            )?;
            role_lease::bus_changed_by_hand(&tx, name)?;
            tx.commit().map_err(internal)?;
        }
        let riding = match draining {
            true => self.riding_on(name).await.map_err(|e| {
                DepotError::new(
                    ErrorCode::ManagerUnavailable,
                    format!("{}; {name} is held for maintenance and keeps its label until a pass can count who rides", e.message),
                )
            })?,
            false => 0,
        };
        if riding > 0 {
            self.audit(
                &who.name,
                "bus_drain",
                name,
                serde_json::json!({ "riding": riding, "why": change.why }),
            );
            return Ok(riding);
        }
        let applied = match change.standing {
            roster::Standing::In => self.bus_driver(name).gate_bus(name, true).await,
            roster::Standing::Out | roster::Standing::Maintenance => {
                self.bus_driver(name).gate_bus(name, false).await
            }
        };
        applied
            .map(|()| 0)
            .map_err(|e| DepotError::new(ErrorCode::ManagerUnavailable, e.message))
    }

    pub(crate) fn audit(&self, actor: &str, kind: &str, subject: &str, detail: serde_json::Value) {
        if let Err(e) = audit::record(
            &lock(&self.db),
            self.clock.now_ms(),
            actor,
            kind,
            subject,
            detail,
        ) {
            tracing::warn!(error = %e, kind, "could not record in the audit");
        }
    }

    pub fn config(&self) -> Arc<DepotConfig> {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_config_path(&self, path: Option<PathBuf>) {
        *lock(&self.config_path) = path;
    }

    fn config_file(&self) -> Result<DepotConfig, DepotError> {
        let path = lock(&self.config_path).clone().ok_or_else(|| {
            DepotError::new(
                ErrorCode::InvalidState,
                "the coordinator was started without a config file, so there is nothing to reload",
            )
        })?;
        let mut next = DepotConfig::load(Some(&path))?;
        for member in self.roster()? {
            if let Some(role) = member.role {
                next.set_bus_role(&member.hostname, role);
            }
        }
        Ok(next)
    }

    pub fn pending_reload(&self) -> Result<Reloaded, DepotError> {
        let next = self.config_file()?;
        Ok(self.config().reloaded(next))
    }

    pub fn reload(&self, actor: &str) -> Result<Reloaded, DepotError> {
        let next = self.config_file()?;
        self.refuse_busy_moves(&next)?;
        let unfinished: BTreeMap<String, u64> = {
            let db = self.readers.get()?;
            let mut stmt = db
                .prepare(
                    "SELECT j.queue, COUNT(*) FROM passengers j JOIN trips a ON a.id = j.trip_id
                     WHERE a.finished_ms IS NULL AND a.gone = 0 GROUP BY j.queue",
                )
                .map_err(internal)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(internal)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(internal)?;
            rows.into_iter()
                .map(|(queue, count)| (queue, u64::try_from(count).unwrap_or(0)))
                .collect()
        };
        self.config().refuse_queue_removal(&next, &unfinished)?;
        let reloaded = {
            let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
            let reloaded = current.reloaded(next);
            let janitor = crate::drivers::janitor(&reloaded.config)?;
            *lock(&self.janitor) = janitor.map(Arc::new);
            *current = Arc::new(reloaded.config.clone());
            lock(&self.routes).bus.clear();
            reloaded
        };
        if !reloaded.changed.is_empty() || !reloaded.restart_needed.is_empty() {
            self.audit(
                actor,
                "config_reload",
                &reloaded.config.fleet.name,
                serde_json::json!({ "changed": reloaded.changed, "restart_needed": reloaded.restart_needed }),
            );
        }
        let config = self.config();
        for w in lock(&self.seen_buses).iter_mut() {
            let budget = budget_of(&config, w);
            let disk = DiskInfo {
                budget,
                ..w.disk.unwrap_or_default()
            };
            w.disk = (budget.is_some()
                || disk.reserved > 0
                || disk.free.is_some()
                || disk.total.is_some())
            .then_some(disk);
        }
        self.wake.notify_one();
        Ok(reloaded)
    }

    pub async fn run(&self) {
        tokio::join!(
            self.dispatch_loop(),
            self.upkeep_loop(),
            self.reap_loop(),
            self.cleanup_loop(),
            self.drive_loop()
        );
    }

    async fn drive_loop(&self) {
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            self.read_drives().await;
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    }

    async fn upkeep_loop(&self) {
        loop {
            if let Err(e) = self.cache_upkeep().await {
                tracing::warn!(error = %e, "cache upkeep failed");
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn dispatch_loop(&self) {
        const IDLE_TICK: Duration = Duration::from_secs(10);
        const BUSY_FOR: Duration = Duration::from_secs(10);
        let working: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding() || *s == PassengerState::Queued)
            .collect();
        let mut seen = self.activity.load(Ordering::Relaxed);
        let mut busy_until = tokio::time::Instant::now();
        loop {
            if let Err(e) = self.reconcile().await {
                tracing::error!(error = %e, "reconciliation failed");
            }
            self.heartbeat();
            self.backup_if_due();
            let now = tokio::time::Instant::now();
            if self.activity.load(Ordering::Relaxed) != seen {
                seen = self.activity.load(Ordering::Relaxed);
                busy_until = now + BUSY_FOR;
            }
            let working_now = self
                .readers
                .get()
                .and_then(|db| store::in_states(&db, &working))
                .map_or(true, |found| !found.is_empty());
            let pause = if now < busy_until || working_now {
                TICK
            } else {
                IDLE_TICK
            };
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(pause) => {}
            }
        }
    }

    fn backup_if_due(&self) {
        use std::sync::atomic::Ordering;
        let Some(settings) = self.config().server.backup.clone() else {
            return;
        };
        let now = self.clock.now_ms();
        let every_ms = parse_duration_seconds(&settings.every).unwrap_or(900) * 1000;
        let due = backup::status(&settings.to)
            .last_backup_ms
            .is_none_or(|at| now.saturating_sub(at) >= every_ms);
        if !due || self.backing_up.swap(true, Ordering::SeqCst) {
            return;
        }
        let state_dir = self.config().server.state_dir.clone();
        let blob_dir = self.config().server.blob_dir().to_path_buf();
        let fleet = self.config().fleet.name.clone();
        let running = self.backing_up.clone();
        tokio::task::spawn_blocking(move || {
            let docker = |args: &[String]| {
                let argv: Vec<String> = std::iter::once("docker".to_string())
                    .chain(args.iter().cloned())
                    .collect();
                backup::command(&argv)
            };
            match backup::cycle(&state_dir, &blob_dir, &settings, &fleet, now, &docker) {
                Ok(done) => {
                    tracing::info!(backup = %done.backup, pruned = done.pruned.len(), drilled = ?done.drilled, "backup taken")
                }
                Err(e) => tracing::error!(error = %e, "backup failed"),
            }
            running.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn degraded(&self) -> Option<String> {
        const STALL_MS: u64 = 5_000;
        let recent = lock(&self.recent_passes_ms);
        (recent.len() == STALLED_PASSES && recent.iter().all(|ms| *ms > STALL_MS)).then(|| {
            format!(
                "held: control plane degraded ({STALLED_PASSES} passes in a row over {} s)",
                STALL_MS / 1_000
            )
        })
    }

    fn track_budget(&self, slow: Option<busfactory_depot_core::slow_pass::SlowPass>) {
        let mut over = lock(&self.over_budget);
        let Some(slow) = slow else {
            *over = None;
            return;
        };
        let since = over
            .as_ref()
            .map_or(self.clock.now_ms(), |(since, _)| *since);
        *over = Some((since, slow));
    }

    fn slow_passes(&self) -> Option<(String, busfactory_depot_core::slow_pass::SlowPass)> {
        const SLOW_PASSES_MINUTES: u64 = 5;
        let (since, slow) = lock(&self.over_budget).clone()?;
        let minutes = self.clock.now_ms().saturating_sub(since) / 60_000;
        if minutes < SLOW_PASSES_MINUTES {
            return None;
        }
        let io = lock(&self.io_watch)
            .warning(self.clock.now_ms(), &lock(&self.seen_buses))
            .map_or_else(String::new, |said| format!("; io plateau on {said}"));
        let line = format!(
            "reconcile passes have been over limits.pass_budget_ms ({} ms) for {SLOW_PASSES_MINUTES} minutes; {}{io}",
            self.config().limits.pass_budget_ms,
            slow.detail()
        );
        Some((line, slow))
    }

    pub(crate) fn note_pass(&self, duration_ms: u64, waited_on_reads_ms: u64) {
        let mut recent = lock(&self.recent_passes_ms);
        if recent.len() == STALLED_PASSES {
            recent.pop_front();
        }
        recent.push_back(duration_ms.saturating_sub(waited_on_reads_ms));
        let mut window = lock(&self.pass_window_ms);
        if window.len() == PASS_WINDOW {
            window.pop_front();
        }
        window.push_back(duration_ms);
    }

    fn heartbeat(&self) {
        const HEARTBEAT_EVERY_MS: u64 = 60_000;
        let now = self.clock.now_ms();
        {
            let mut last = lock(&self.last_heartbeat_ms);
            if last.is_some_and(|at| now.saturating_sub(at) < HEARTBEAT_EVERY_MS) {
                return;
            }
            *last = Some(now);
        }
        match journal_health::record_heartbeat(&lock(&self.db), now) {
            Ok(ms) => {
                let mut writes = lock(&self.writes);
                writes.record(now, ms);
                if let Some(p99) = writes
                    .p99(now)
                    .filter(|p| *p > journal_health::SLOW_WRITE_MS)
                {
                    tracing::warn!(
                        p99_ms = p99,
                        "journal writes are slow: run busfactory doctor --depot"
                    );
                }
            }
            Err(e) => tracing::warn!(error = %e, "journal heartbeat failed"),
        }
    }

    fn watch(&self, passenger: TicketId) -> watch::Receiver<u64> {
        let mut channels = lock(&self.changed);
        channels.retain(|_, channel| channel.receiver_count() > 0);
        channels
            .entry(passenger)
            .or_insert_with(|| watch::Sender::new(0))
            .subscribe()
    }

    fn touch(&self, passenger: TicketId) {
        if let Some(held) = lock(&self.held_touches).as_mut() {
            held.push(passenger);
            return;
        }
        self.activity.fetch_add(1, Ordering::Relaxed);
        if let Some(channel) = lock(&self.changed).get(&passenger) {
            channel.send_modify(|n| *n += 1);
        }
    }

    fn touch_all(&self) {
        self.activity.fetch_add(1, Ordering::Relaxed);
        for channel in lock(&self.changed).values() {
            channel.send_modify(|n| *n += 1);
        }
    }

    /// Journals a move of a trip if the transition table allows it from where it is now, which
    /// may no longer be where the caller last saw it. Says whether it moved.
    fn advance(
        &self,
        db: &Connection,
        trip: TripId,
        next: PassengerState,
        change: Change<'_>,
    ) -> Result<bool, DepotError> {
        let id = trip.to_string();
        let (state, reason, bus): (String, Option<String>, Option<String>) = db
            .query_row(
                "SELECT state, reason, bus_id FROM trips WHERE id = ?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(internal)?;
        let current: PassengerState = state.parse()?;
        let moves = current.can_become(next);
        // A new reason or bus for the same state is still worth journalling.
        let news = change.reason.is_some_and(|r| reason.as_deref() != Some(r))
            || change.bus.is_some_and(|w| bus.as_deref() != Some(w));
        if !(moves || (current == next && news && !current.is_terminal())) {
            return Ok(false);
        }
        let now = int(self.clock.now_ms());
        let started =
            matches!(next, PassengerState::Running | PassengerState::Collecting).then_some(now);
        let finished = next.is_terminal().then_some(now);
        let ran_out = change
            .outcome
            .as_ref()
            .is_some_and(|o| o.error_code == Some(ErrorCode::ExecutionTimeout));
        let oomed = change.outcome.as_ref().is_some_and(|o| {
            o.oom != OomEvidence::None || o.error_code == Some(ErrorCode::OutOfMemory)
        });
        let outcome = change
            .outcome
            .map(|o| serde_json::to_string(&o))
            .transpose()
            .map_err(internal)?;
        let write_started = std::time::Instant::now();
        let synced = db.is_autocommit();
        db.execute(
            "UPDATE trips SET state = ?2, reason = ?3, bus_id = COALESCE(?4, bus_id),
                 updated_ms = ?5, started_ms = COALESCE(started_ms, ?6),
                 finished_ms = COALESCE(finished_ms, ?7), outcome = COALESCE(?8, outcome),
                 intent = CASE WHEN ?9 THEN NULL ELSE intent END
             WHERE id = ?1",
            params![
                id,
                next.as_str(),
                change.reason,
                change.bus,
                now,
                started,
                finished,
                outcome,
                moves && next.is_terminal()
            ],
        )
        .map_err(internal)?;
        self.note_write(write_started, synced);
        if moves {
            db.execute(
                "INSERT INTO events (id, trip_id, at_ms, state, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![TripId::new().to_string(), id, now, next.as_str(), change.reason],
            )
            .map_err(internal)?;
        }
        if moves && (next.is_terminal() || next == PassengerState::OutcomeUnknown) {
            store::settle_cache_key(db, &id, next, oomed)?;
            if next.is_terminal() {
                self.back_off_after(db, &id, oomed)?;
            }
        }
        let passenger: String = db
            .query_row("SELECT ticket_id FROM trips WHERE id = ?1", [&id], |r| {
                r.get(0)
            })
            .map_err(internal)?;
        if moves
            && (next == PassengerState::InfrastructureFailed
                || (next == PassengerState::TimedOut && ran_out))
        {
            self.retry_automatically(db, &id, next)?;
        }
        self.touch(passenger.parse::<TicketId>()?);
        Ok(moves)
    }

    fn note_write(&self, started: std::time::Instant, synced: bool) {
        let write_ms = started.elapsed().as_secs_f64() * 1000.0;
        if synced {
            lock(&self.writes).record(self.clock.now_ms(), write_ms);
        }
        self.journal_micros
            .fetch_add((write_ms * 1000.0) as u64, Ordering::Relaxed);
    }

    fn record_observed(&self) -> Result<(), DepotError> {
        let observed = std::mem::take(&mut *lock(&self.observed));
        if observed.confirmed.is_empty()
            && observed.gone.is_empty()
            && observed.moves.is_empty()
            && observed.stopped.is_empty()
            && observed.doubtful.is_empty()
            && observed.reasons.is_empty()
            && observed.unconfirmed.is_empty()
        {
            return Ok(());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let _held = TouchHold::hold(self);
        for trip in observed.confirmed {
            tx.execute(
                "UPDATE trips SET confirmed = 1 WHERE id = ?1",
                [trip.to_string()],
            )
            .map_err(internal)?;
        }
        for trip in observed.gone {
            tx.execute(
                "UPDATE trips SET gone = 1 WHERE id = ?1",
                [trip.to_string()],
            )
            .map_err(internal)?;
        }
        for seen in observed.moves {
            let change = Change {
                reason: seen.reason.as_deref(),
                bus: seen.bus.as_deref(),
                outcome: None,
            };
            if let Err(e) = self.advance(&tx, seen.trip, seen.next, change) {
                tracing::warn!(trip = %seen.trip, error = %e, "could not journal what the backend showed");
            }
        }
        for (trip, buses) in observed.doubtful {
            store::note_doubtful(&tx, &trip.to_string(), &buses)?;
        }
        for (trip, reason) in observed.reasons {
            store::note_reason(&tx, &trip.to_string(), &reason)?;
        }
        for (passenger, name) in observed.unconfirmed {
            if let Err(e) = self.settle_cancel(&tx, &passenger, &name) {
                tracing::warn!(passenger = %passenger.id, error = %e, "could not settle a cancel whose stop never confirmed");
            }
        }
        let mut requeued = false;
        for (stop, outcome) in observed.stopped {
            let trip = stop.passenger.trip.id;
            let now: String = tx
                .query_row(
                    "SELECT state FROM trips WHERE id = ?1",
                    [trip.to_string()],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            let cancel_asked = now == PassengerState::CancelRequested.as_str();
            let reclaimed = stop.intent == "reclaim";
            let requeues = reclaimed || stop.intent == "requeue";
            let requeue = requeues && !cancel_asked;
            let (state, reason, outcome) = if requeues && cancel_asked {
                let message = "cancelled on request";
                (
                    PassengerState::Cancelled,
                    message,
                    ended(OutcomeKind::Cancelled, None, message),
                )
            } else {
                (stop.state, stop.reason.as_str(), outcome)
            };
            let change = Change {
                reason: Some(reason),
                outcome: Some(outcome),
                ..Change::default()
            };
            match self.advance(&tx, trip, state, change) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    tracing::warn!(%trip, error = %e, "could not journal a stop");
                    continue;
                }
            }
            let next = stop.passenger.trip.number + 1;
            if requeue
                && (reclaimed || self.trips_used(&tx, &stop.passenger.id.to_string(), next)? <= 3)
            {
                let bus = stop.passenger.trip.bus_id.as_deref();
                let back = format!("{}, back in the queue", stop.reason);
                self.requeue_trip(
                    &tx,
                    stop.passenger.id,
                    next,
                    bus.filter(|_| reclaimed),
                    reclaimed.then_some(back.as_str()),
                )?;
                if reclaimed {
                    audit::record(
                        &tx,
                        self.clock.now_ms(),
                        "coordinator",
                        "queue_reclaim",
                        &stop.passenger.id.to_string(),
                        serde_json::json!({
                            "passenger": stop.passenger.id.to_string(),
                            "bus": bus,
                            "queue": stop.passenger.queue_name(),
                            "trip": stop.passenger.trip.number,
                        }),
                    )?;
                }
                requeued = true;
            }
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        if requeued {
            self.wake.notify_one();
        }
        Ok(())
    }

    fn retry_automatically(
        &self,
        db: &Connection,
        trip: &str,
        ended: PassengerState,
    ) -> Result<(), DepotError> {
        let (passenger, number, bus, request): (String, u32, Option<String>, String) = db
            .query_row(
                "SELECT a.ticket_id, a.number, a.bus_id, j.request
                 FROM trips a JOIN passengers j ON j.id = a.ticket_id WHERE a.id = ?1",
                [trip],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(internal)?;
        let request: PassengerRequest = serde_json::from_str(&request).map_err(internal)?;
        if ended == PassengerState::TimedOut && !request.retry_on_timeout {
            return Ok(());
        }
        let limits = &self.config().limits;
        let budget = request.retries.min(limits.max_auto_retries);
        let used: u32 = db
            .query_row(
                "SELECT COUNT(*) FROM trips WHERE ticket_id = ?1 AND auto = 1",
                [&passenger],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if used >= budget || self.trips_used(db, &passenger, number)? >= MAX_TRIPS {
            return Ok(());
        }
        for digest in request.luggage.iter().chain(request.extra_luggage.values()) {
            if !luggage_known(db, digest)? {
                return Ok(());
            }
        }
        let now = int(self.clock.now_ms());
        let delay = AUTO_RETRY_BASE_MS << used.min(10);
        let jitter = trip.bytes().map(i64::from).sum::<i64>() % (delay / 5);
        let mut not_before = now + delay + jitter;
        let mut reason = format!(
            "trip {} of {}, an automatic retry after {}",
            number + 1,
            budget + 1,
            ended.as_str()
        );
        let mut recent: Vec<i64> = db
            .prepare("SELECT created_ms FROM trips WHERE auto = 1 AND created_ms > ?1 ORDER BY created_ms")
            .map_err(internal)?
            .query_map([now - AUTO_RETRY_WINDOW_MS], |r| r.get(0))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        let per_hour = limits.max_auto_retries_per_hour as usize;
        if recent.len() >= per_hour {
            recent.reverse();
            let frees = recent
                .get(per_hour.saturating_sub(1))
                .map_or(now, |oldest| oldest + AUTO_RETRY_WINDOW_MS);
            not_before = not_before.max(frees);
            reason.push_str(&format!(
                "; {RETRY_BRAKE_REASON} {per_hour} automatic retries an hour (limits.max_auto_retries_per_hour)"
            ));
        }
        let next = self.insert_trip(db, passenger.parse()?, number + 1)?;
        db.execute(
            "UPDATE trips SET auto = 1, not_before_ms = ?2, avoid_bus = ?3, reason = ?4 WHERE id = ?1",
            params![next.to_string(), not_before, bus, reason],
        )
        .map_err(internal)?;
        db.execute(
            "UPDATE events SET reason = ?2 WHERE trip_id = ?1 AND state = 'queued'",
            params![next.to_string(), reason],
        )
        .map_err(internal)?;
        db.execute(
            "UPDATE passengers SET trip_id = ?2 WHERE id = ?1",
            [&passenger, &next.to_string()],
        )
        .map_err(internal)?;
        tracing::info!(passenger = %passenger, trip = number + 1, "{reason}");
        self.wake.notify_one();
        Ok(())
    }

    fn trips_used(&self, db: &Connection, passenger: &str, number: u32) -> Result<u32, DepotError> {
        let reclaimed: u32 = db
            .query_row(
                "SELECT COUNT(*) FROM trips WHERE ticket_id = ?1 AND auto = 0 AND avoid_bus IS NOT NULL",
                [passenger],
                |r| r.get(0),
            )
            .map_err(internal)?;
        Ok(number.saturating_sub(reclaimed))
    }

    fn requeue_trip(
        &self,
        db: &Connection,
        passenger: TicketId,
        number: u32,
        avoid: Option<&str>,
        reason: Option<&str>,
    ) -> Result<(), DepotError> {
        let created = self.insert_trip(db, passenger, number)?;
        if avoid.is_some() || reason.is_some() {
            db.execute(
                "UPDATE trips SET avoid_bus = ?2, reason = ?3 WHERE id = ?1",
                params![created.to_string(), avoid, reason],
            )
            .map_err(internal)?;
            db.execute(
                "UPDATE events SET reason = ?2 WHERE trip_id = ?1 AND state = 'queued'",
                params![created.to_string(), reason],
            )
            .map_err(internal)?;
        }
        db.execute(
            "UPDATE passengers SET trip_id = ?2 WHERE id = ?1",
            [passenger.to_string(), created.to_string()],
        )
        .map_err(internal)?;
        Ok(())
    }

    fn insert_trip(
        &self,
        db: &Connection,
        passenger: TicketId,
        number: u32,
    ) -> Result<TripId, DepotError> {
        let id = TripId::new();
        let now = int(self.clock.now_ms());
        db.execute(
            "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms)
             VALUES (?1, ?2, ?3, 'queued', ?4, ?4)",
            params![id.to_string(), passenger.to_string(), number, now],
        )
        .map_err(internal)?;
        db.execute(
            "INSERT INTO events (id, trip_id, at_ms, state) VALUES (?1, ?2, ?3, 'queued')",
            params![TripId::new().to_string(), id.to_string(), now],
        )
        .map_err(internal)?;
        Ok(id)
    }

    pub fn submit(
        &self,
        who: &Principal,
        request: &PassengerRequest,
    ) -> Result<SubmitResponse, DepotError> {
        self.submit_from(who, request, None)
    }

    pub fn submit_from(
        &self,
        who: &Principal,
        request: &PassengerRequest,
        git_repo: Option<&str>,
    ) -> Result<SubmitResponse, DepotError> {
        // One connection behind one lock: look up and insert cannot interleave with another submit.
        let mut db = lock(&self.db);
        // Before admission, so a repeat still finds its passenger after the fleet's rules changed.
        if let Some(Record { passenger, .. }) =
            store::passenger_by_key(&db, &who.name, &request.idempotency_key)?
        {
            let mut stored = passenger.request.clone();
            let mut incoming = request.clone();
            let asked = incoming.queue.take();
            incoming.submitter = None;
            incoming.group = None;
            if asked.is_some() && asked != passenger.queue {
                return Err(DepotError::new(
                    ErrorCode::IdempotencyConflict,
                    format!(
                        "idempotency key {:?} was used for a different request (passenger {})",
                        request.idempotency_key, passenger.id
                    ),
                ));
            }
            if request.reserve_memory_bytes.is_none() || stored.reserve_memory_bytes.is_none() {
                stored.reserve_memory_bytes = request.reserve_memory_bytes;
            }
            if !stored.alternatives.is_empty() {
                stored.image = request.image.clone();
                stored.platform = request.platform;
            }
            if stored != incoming {
                return Err(DepotError::new(
                    ErrorCode::IdempotencyConflict,
                    format!(
                        "idempotency key {:?} was used for a different request (passenger {})",
                        request.idempotency_key, passenger.id
                    ),
                ));
            }
            return Ok(SubmitResponse {
                ticket_id: passenger.id,
                trip_id: passenger.trip.id,
                state: passenger.state,
                luggage: passenger.request.luggage,
                deduplicated: true,
                hint: None,
            });
        }
        let store::ClassRuns {
            peaks,
            starved,
            measured,
            floor,
        } = store::recent_runs(&db, &who.name, request, SAMPLE_WINDOW)?;
        let derived = self
            .derived_reserve(request, &peaks)
            .or_else(|| self.without_reserve(request));
        let request = derived.as_ref().unwrap_or(request);
        self.config().admit(request)?;
        let seen = lock(&self.seen_buses).clone();
        for label in request.requires.iter().filter(|l| l.starts_with(BUS_LABEL)) {
            let named: Vec<&BusInfo> = seen.iter().filter(|w| w.carries(label)).collect();
            let by_id = named
                .iter()
                .filter(|w| Some(slug(&w.id).as_str()) == label.strip_prefix(BUS_LABEL))
                .count();
            if named.len() > 1 && by_id != 1 {
                let candidates: Vec<String> = named
                    .iter()
                    .map(|w| format!("{} ({})", w.id, w.hostname))
                    .collect();
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "{label} names {} buses: {}; pin one by its id",
                        named.len(),
                        candidates.join(", ")
                    ),
                ));
            }
        }
        let queue = resolve_queue(&self.config(), request)?;
        self.config().admit_to_queue(&queue, &who.name, request)?;
        let hint = [
            hint_from(&peaks, &starved, request),
            starved
                .is_empty()
                .then(|| {
                    busfactory_depot_core::estimates::ask_line(
                        &measured,
                        floor,
                        request.resources.memory_bytes,
                    )
                })
                .flatten(),
        ]
        .into_iter()
        .flatten()
        .reduce(|said, more| format!("{said}; {more}"));
        let tx = db.transaction().map_err(internal)?;
        for digest in request.luggage.iter().chain(request.extra_luggage.values()) {
            if !luggage_owned(&tx, &who.name, digest)? {
                return Err(DepotError::new(
                    ErrorCode::LuggageInvalid,
                    "that luggage was never staged",
                ));
            }
        }
        let open: u32 = tx
            .query_row(
                "SELECT COUNT(*) FROM passengers j JOIN trips a ON a.id = j.trip_id
                 WHERE a.finished_ms IS NULL AND a.gone = 0",
                [],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if open >= self.config().fleet.max_accepted_passengers {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                format!(
                    "the fleet already holds {open} unfinished passengers, its limit (fleet.max_accepted_passengers); retry in about {RETRY_AFTER_SECONDS}s"
                ),
            ));
        }
        let project = request.project.as_deref().unwrap_or("");
        let held: u32 = tx
            .query_row(
                "SELECT COUNT(*) FROM passengers j JOIN trips a ON a.id = j.trip_id
                 WHERE a.finished_ms IS NULL AND a.gone = 0 AND j.principal = ?1
                   AND COALESCE(json_extract(j.request, '$.project'), '') = ?2",
                [who.name.as_str(), project],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if held >= self.config().fleet.max_passengers_per_project {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                format!(
                    "{} already holds {held} unfinished passengers in project {project:?}, its share of the fleet (fleet.max_passengers_per_project); retry in about {RETRY_AFTER_SECONDS}s",
                    who.name
                ),
            ));
        }
        let rules = self.config().queues().remove(&queue).unwrap_or_default();
        if rules.max_unfinished > 0 {
            let in_queue: u32 = tx
                .query_row(
                    "SELECT COUNT(*) FROM passengers j JOIN trips a ON a.id = j.trip_id
                     WHERE a.finished_ms IS NULL AND a.gone = 0 AND j.queue = ?1",
                    [queue.as_str()],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            if in_queue >= rules.max_unfinished {
                return Err(DepotError::new(
                    ErrorCode::QuotaExceeded,
                    format!(
                        "queue {queue:?} already holds {in_queue} unfinished passengers, its limit (queues.{queue}.max_unfinished); retry in about {RETRY_AFTER_SECONDS}s"
                    ),
                ));
            }
        }
        if rules.max_unfinished_per_project > 0 {
            let held_in_queue: u32 = tx
                .query_row(
                    "SELECT COUNT(*) FROM passengers j JOIN trips a ON a.id = j.trip_id
                     WHERE a.finished_ms IS NULL AND a.gone = 0 AND j.principal = ?1
                       AND j.queue = ?2
                       AND COALESCE(json_extract(j.request, '$.project'), '') = ?3",
                    [who.name.as_str(), queue.as_str(), project],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            if held_in_queue >= rules.max_unfinished_per_project {
                return Err(DepotError::new(
                    ErrorCode::QuotaExceeded,
                    format!(
                        "{} already holds {held_in_queue} unfinished passengers in project {project:?} in queue {queue:?}, its share of that queue (queues.{queue}.max_unfinished_per_project); retry in about {RETRY_AFTER_SECONDS}s",
                        who.name
                    ),
                ));
            }
        }
        let passenger = TicketId::new();
        let mut stored = request.clone();
        stored.queue = None;
        stored.submitter = None;
        stored.group = None;
        tx.execute(
            "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms, cache_key, queue, git_repo, submit_group)
             VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, ?7, ?8, ?9)",
            params![
                passenger.to_string(),
                who.name,
                request.idempotency_key,
                serde_json::to_string(&stored).map_err(internal)?,
                int(self.clock.now_ms()),
                request.cache_key,
                queue,
                git_repo,
                request.group,
            ],
        )
        .map_err(internal)?;
        if let Some(submitter) = &request.submitter {
            tx.execute(
                "INSERT INTO passenger_submitters (passenger_id, submitter) VALUES (?1, ?2)",
                params![passenger.to_string(), submitter],
            )
            .map_err(internal)?;
        }
        if let Some(key) = &request.cache_key {
            for arch in request.arches() {
                store::check_key_may_run(&tx, &who.name, arch.as_str(), key)?;
                tx.execute(
                    "INSERT INTO cache_keys (principal, platform, key, pr, repo, created_ms, last_used_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                     ON CONFLICT (principal, platform, key) DO UPDATE SET
                        last_used_ms = excluded.last_used_ms,
                        pr = COALESCE(excluded.pr, pr),
                        repo = COALESCE(excluded.repo, repo)",
                    params![
                        who.name,
                        arch.as_str(),
                        key,
                        request.pr.map(int),
                        request.repo,
                        int(self.clock.now_ms()),
                    ],
                )
                .map_err(internal)?;
            }
        }
        let trip = self.insert_trip(&tx, passenger, 1)?;
        tx.execute(
            "UPDATE passengers SET trip_id = ?2 WHERE id = ?1",
            [passenger.to_string(), trip.to_string()],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
        drop(db);
        self.touch(passenger);
        self.wake.notify_one();
        Ok(SubmitResponse {
            ticket_id: passenger,
            trip_id: trip,
            state: PassengerState::Queued,
            luggage: request.luggage.clone(),
            deduplicated: false,
            hint,
        })
    }

    pub async fn queue(&self) -> Result<QueueResponse, DepotError> {
        let buses = self.buses().await.buses;
        let (mut queued, running) = self.queue_lists()?;
        let outstanding = running.len();
        queued.sort_by_key(|j| std::cmp::Reverse(j.request.priority));
        let head = queued
            .first()
            .map(|j| self.placement_of(&j.request, j.queue_name(), Some(1)));
        let mut response = QueueResponse::build(
            &self.config(),
            &buses,
            &queued,
            head,
            outstanding,
            self.clock.now_ms(),
        );
        response.held = self.degraded();
        response.load = lock(&self.sampler).load.clone();
        response.queues = QueueBlock::all(
            &self.config(),
            &buses,
            &queued,
            &running,
            response.load.as_ref(),
            self.clock.now_ms(),
        );
        if let Some((line, slow)) = self.slow_passes() {
            response.slow_passes = Some(line);
            response.slow_pass = Some(slow);
        }
        Ok(response)
    }

    fn queue_lists(&self) -> Result<(Vec<PassengerStatus>, Vec<PassengerStatus>), DepotError> {
        let db = self.readers.get()?;
        let read = |states: &[PassengerState]| -> Result<Vec<PassengerStatus>, DepotError> {
            Ok(store::in_states(&db, states)?
                .into_iter()
                .map(|r| r.passenger)
                .collect())
        };
        let outstanding: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        Ok((read(&[PassengerState::Queued])?, read(&outstanding)?))
    }

    fn placement_of(
        &self,
        request: &PassengerRequest,
        queue: &str,
        queue_position: Option<u32>,
    ) -> Placement {
        let arms = request.arms();
        let queues = self.config().queues();
        let heavy = self.is_heavy(request);
        let config = self.config();
        let buses = lock(&self.seen_buses)
            .iter()
            .map(|w| {
                let arm = arms.iter().find(|a| a.platform == w.platform);
                let arm = arm.unwrap_or(&arms[0]);
                let held = if heavy {
                    w.held_back.clone()
                } else {
                    self.pressure_held(
                        w.load.as_ref(),
                        w.hardware.as_ref().and_then(Hardware::threads),
                    )
                }
                .map(|why| {
                    let limit = if why.contains("io pressure") {
                        Some(config.fleet.max_io_pressure)
                    } else if why.contains("memory pressure") {
                        Some(config.fleet.max_memory_pressure)
                    } else {
                        None
                    };
                    match limit {
                        Some(limit) => format!("{why}, over its limit of {limit}%"),
                        None => why,
                    }
                });
                bus_fit(
                    &config,
                    w,
                    arm,
                    &queues,
                    queue,
                    self.bus_lacks(&w.id, arm),
                    held,
                )
            })
            .collect();
        Placement {
            queue_position,
            buses,
        }
    }

    pub fn status(
        &self,
        who: &Principal,
        passenger: TicketId,
    ) -> Result<PassengerStatus, DepotError> {
        let db = self.readers.get()?;
        let mut status = owned(&db, who, passenger)?.passenger;
        let queues = self.config().queues();
        let lent_bus = status
            .trip
            .bus_id
            .as_deref()
            .filter(|_| queues.values().any(|q| !q.lend_to.is_empty()))
            .and_then(|id| lock(&self.seen_buses).iter().find(|w| w.id == id).cloned())
            .filter(|bus| bus.serves(&queues, status.queue_name()));
        if let Some(bus) = lent_bus {
            let mut stmt = db
                .prepare(
                    "SELECT j.queue, MAX(a.finished_ms) FROM trips a JOIN passengers j ON j.id = a.ticket_id
                     WHERE a.bus_id = ?1 AND a.id <> ?2 AND a.finished_ms IS NOT NULL AND a.finished_ms <= ?3
                     GROUP BY j.queue",
                )
                .map_err(internal)?;
            let left = stmt
                .query_map(
                    params![
                        bus.id,
                        status.trip.id.to_string(),
                        status.trip.started_at_ms.map_or(i64::MAX, int)
                    ],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .map_err(internal)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(internal)?;
            status.trip.last_borrower_at_ms = left
                .into_iter()
                .filter(|(queue, _)| lender_of(&queues, &bus, queue).is_some())
                .filter_map(|(_, ms)| u64::try_from(ms).ok())
                .max();
        }
        if !status.state.is_terminal() {
            let runs = store::recent_runs(&db, &status.principal, &status.request, SAMPLE_WINDOW)?;
            status.hint = hint_from(&runs.peaks, &runs.starved, &status.request);
            status.target = Some(target_of(
                &status.request,
                &queues,
                status.queue_name(),
                &lock(&self.seen_buses),
            ));
        } else {
            let runs = store::recent_runs(&db, &status.principal, &status.request, SAMPLE_WINDOW)?;
            status.estimate =
                Estimate::of(&status.request, &status.trip, &runs.measured, runs.floor);
        }
        if matches!(
            status.state,
            PassengerState::Queued | PassengerState::Submitted | PassengerState::PendingCapacity
        ) {
            let queue_position = if status.state == PassengerState::Queued {
                let mut queued = store::in_states(&db, &[PassengerState::Queued])?;
                queued.sort_by_key(|r| std::cmp::Reverse(r.passenger.request.priority));
                queued
                    .iter()
                    .position(|r| r.passenger.id == status.id)
                    .and_then(|i| u32::try_from(i + 1).ok())
            } else {
                None
            };
            status.placement =
                Some(self.placement_of(&status.request, status.queue_name(), queue_position));
            if let (Some(position), Some(reason)) = (queue_position, status.reason.as_mut()) {
                *reason = with_position(reason, position);
            }
            if status.state == PassengerState::Queued {
                if let Some(why) = self.degraded() {
                    status.reason = Some(match status.reason.take() {
                        Some(reason) => format!("{why}; {reason}"),
                        None => why,
                    });
                }
            }
        }
        Ok(status)
    }

    fn derived_reserve(
        &self,
        request: &PassengerRequest,
        peaks: &[u64],
    ) -> Option<PassengerRequest> {
        let config = self.config();
        let overcommit = config.fleet.max_memory_overcommit;
        if request.reserve_memory_bytes.is_some()
            || overcommit <= 1.0
            || config.fleet.derive_reserve != busfactory_depot_core::config::DeriveReserve::Apply
            || self.class_held(request)
            || peaks.len() < busfactory_depot_core::seat_reservations::MIN_SAMPLES
        {
            return None;
        }
        let limit = request.resources.memory_bytes;
        let wanted = (p95(peaks) as f64 * busfactory_depot_core::seat_reservations::SUGGEST_MARGIN)
            .ceil() as u64;
        let floor = (limit as f64 / overcommit).ceil() as u64;
        let reserve = wanted.max(floor);
        (reserve < limit).then(|| PassengerRequest {
            reserve_memory_bytes: Some(reserve),
            ..request.clone()
        })
    }

    pub fn list(&self, who: &Principal, query: &ListQuery) -> Result<ListPage, DepotError> {
        let limit = query
            .limit
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .clamp(1, MAX_LIST_LIMIT);
        let owner = (!who.operator).then_some(who.name.as_str());
        let db = self.readers.get()?;
        let mut passengers = store::list(&db, owner, query, limit + 1)?;
        let more = passengers.len() > limit as usize;
        passengers.truncate(limit as usize);
        if passengers
            .iter()
            .any(|passenger| passenger.state == PassengerState::Queued)
        {
            let mut queued = store::in_states(&db, &[PassengerState::Queued])?;
            queued.sort_by_key(|r| std::cmp::Reverse(r.passenger.request.priority));
            for passenger in passengers
                .iter_mut()
                .filter(|passenger| passenger.state == PassengerState::Queued)
            {
                let position = queued.iter().position(|r| r.passenger.id == passenger.id);
                if let (Some(position), Some(reason)) = (
                    position.and_then(|i| u32::try_from(i + 1).ok()),
                    passenger.reason.as_mut(),
                ) {
                    *reason = with_position(reason, position);
                }
            }
        }
        let queues = self.config().queues();
        let buses = lock(&self.seen_buses).clone();
        for passenger in passengers.iter_mut().filter(|p| !p.state.is_terminal()) {
            passenger.target = Some(target_of(
                &passenger.request,
                &queues,
                passenger.queue_name(),
                &buses,
            ));
        }
        Ok(ListPage {
            next_cursor: passengers.last().filter(|_| more).map(|j| j.id),
            passengers,
            observed_at_ms: self.clock.now_ms(),
            buses: lock(&self.seen_buses).clone(),
        })
    }

    /// Returns when the passenger settles or after `timeout_ms`, whichever is first. Never touches the passenger.
    pub async fn wait(
        &self,
        who: &Principal,
        passenger: TicketId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        let mut changed = self.watch(passenger);
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        loop {
            changed.mark_unchanged();
            let status = self.status(who, passenger)?;
            let terminal = status.state.is_settled();
            if terminal
                || tokio::time::timeout_at(deadline, changed.changed())
                    .await
                    .is_err()
            {
                return Ok(WaitResponse {
                    passenger: status,
                    terminal,
                });
            }
        }
    }

    pub async fn wait_change(
        &self,
        who: &Principal,
        passenger: TicketId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        let mut changed = self.watch(passenger);
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        let (mut current, mut log) = self.pulse(who, passenger)?;
        let seen = (current.state, current.trip.id, log);
        loop {
            let terminal = current.state.is_settled();
            let moved = (current.state, current.trip.id, log) != seen;
            if terminal || moved || tokio::time::Instant::now() >= deadline {
                return Ok(WaitResponse {
                    passenger: current,
                    terminal,
                });
            }
            let _ = tokio::time::timeout_at(deadline, changed.changed()).await;
            (current, log) = self.pulse(who, passenger)?;
        }
    }

    fn pulse(
        &self,
        who: &Principal,
        passenger: TicketId,
    ) -> Result<(PassengerStatus, u64), DepotError> {
        let db = self.readers.get()?;
        let record = owned(&db, who, passenger)?;
        let last = store::last_log(&db, &record.passenger.trip.id.to_string())?;
        let live = lock(&self.live).get(&passenger).copied().unwrap_or(0);
        Ok((record.passenger, last.max(live)))
    }

    pub async fn wait_many(
        &self,
        who: &Principal,
        passengers: &[TicketId],
        all: bool,
        timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError> {
        check_passenger_count(passengers)?;
        let mut changed: Vec<_> = passengers
            .iter()
            .map(|&passenger| self.watch(passenger))
            .collect();
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        loop {
            changed.iter_mut().for_each(watch::Receiver::mark_unchanged);
            let waits = passengers
                .iter()
                .map(|&passenger| {
                    let status = self.status(who, passenger)?;
                    Ok(WaitResponse {
                        terminal: status.state.is_settled(),
                        passenger: status,
                    })
                })
                .collect::<Result<Vec<_>, DepotError>>()?;
            let done = if all {
                waits.iter().all(|w| w.terminal)
            } else {
                waits.iter().any(|w| w.terminal)
            };
            let woke =
                futures_util::future::select_all(changed.iter_mut().map(|c| Box::pin(c.changed())));
            if done || tokio::time::timeout_at(deadline, woke).await.is_err() {
                return Ok(WaitManyResponse {
                    passengers: waits,
                    done,
                });
            }
        }
    }

    pub async fn events(
        &self,
        who: &Principal,
        passengers: &[TicketId],
        seen: &mut [Told],
        timeout_ms: u64,
    ) -> Result<(Vec<PassengerEvent>, bool), DepotError> {
        check_passenger_count(passengers)?;
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        loop {
            let mut changed: Vec<_> = passengers
                .iter()
                .map(|&passenger| self.watch(passenger))
                .collect();
            let mut events = Vec::new();
            let mut again = false;
            for (&passenger, seen) in passengers.iter().zip(seen.iter_mut()) {
                if seen.ended {
                    continue;
                }
                let status = self.status(who, passenger)?;
                let now = (status.state, status.trip.number);
                if seen.state != Some(now) {
                    if seen.state.is_some_and(|(_, number)| number != now.1) {
                        seen.cursor = 0;
                    }
                    seen.state = Some(now);
                    events.push(PassengerEvent::State {
                        passenger: Box::new(status.clone()),
                    });
                }
                loop {
                    let page = self
                        .logs(who, passenger, seen.cursor, MAX_LOG_PAGE_BYTES)
                        .await?;
                    seen.cursor = page.next_cursor;
                    let more = !page.chunks.is_empty();
                    events.extend(
                        page.chunks
                            .into_iter()
                            .map(|chunk| PassengerEvent::Log { passenger, chunk }),
                    );
                    if page.eof {
                        if status.state.is_settled() {
                            seen.ended = true;
                            events.push(PassengerEvent::End { passenger });
                        } else {
                            again = true;
                        }
                        break;
                    }
                    if !more {
                        break;
                    }
                }
            }
            let finished = seen.iter().all(|s| s.ended);
            if !events.is_empty() || finished {
                return Ok((events, finished));
            }
            if again {
                continue;
            }
            let woke =
                futures_util::future::select_all(changed.iter_mut().map(|c| Box::pin(c.changed())));
            if tokio::time::timeout_at(deadline, woke).await.is_err() {
                return Ok((events, false));
            }
        }
    }

    async fn watch_output(&self) {
        if self.config().server.bus_url.is_some() {
            return;
        }
        let watched: Vec<TicketId> = lock(&self.changed)
            .iter()
            .filter(|(_, channel)| channel.receiver_count() > 0)
            .map(|(&passenger, _)| passenger)
            .collect();
        lock(&self.live).retain(|passenger, _| watched.contains(passenger));
        for passenger in watched {
            let record = self
                .readers
                .get()
                .and_then(|db| store::passenger(&db, passenger));
            let Ok(Some(record)) = record else { continue };
            if !record.confirmed || record.passenger.state.is_settled() {
                continue;
            }
            let name = service_name(
                &self.config().fleet.name,
                passenger,
                record.passenger.trip.number,
            );
            let Ok((chunks, _)) = self.output(&name).await else {
                continue;
            };
            let end = chunks.last().map_or(0, |c| c.seq);
            let before = lock(&self.live).insert(passenger, end).unwrap_or(0);
            if end > before {
                self.touch(passenger);
            }
        }
    }

    /// Output of the latest trip after `cursor`, from the journal. A fleet without runners has
    /// nothing there before collection, so until then the engine's own copy is read.
    pub async fn logs(
        &self,
        who: &Principal,
        passenger: TicketId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DepotError> {
        let max = max_bytes.min(MAX_LOG_PAGE_BYTES) as usize;
        let (record, purged_by, (mut page, mut end, mut truncated)) = {
            let db = self.readers.get()?;
            let record = owned(&db, who, passenger)?;
            let trip = record.passenger.trip.id.to_string();
            let kept = store::logs(&db, self.config().server.blob_dir(), &trip, cursor, max)?;
            (record, self.purged_by(&db, &trip)?, kept)
        };
        let settled = record.passenger.state.is_settled();
        let engine_only = self.config().server.bus_url.is_none();
        if engine_only && end == 0 && !settled && record.confirmed {
            let name = service_name(
                &self.config().fleet.name,
                passenger,
                record.passenger.trip.number,
            );
            let (live, cut) = self.output(&name).await.map_err(|e| {
                DepotError::new(
                    ErrorCode::ManagerUnavailable,
                    format!("cannot read the output now: {e}"),
                )
            })?;
            end = live.last().map_or(0, |c| c.seq);
            truncated = cut;
            let mut left = max;
            for chunk in live.into_iter().filter(|c| c.seq > cursor) {
                if chunk.data.len() > left && !page.is_empty() {
                    break;
                }
                left = left.saturating_sub(chunk.data.len());
                page.push(chunk);
            }
        }
        let next_cursor = page.last().map_or(cursor, |c| c.seq);
        Ok(LogPage {
            eof: settled && (purged_by.is_some() || next_cursor >= end),
            chunks: page,
            next_cursor,
            truncated,
            purged_by,
        })
    }

    /// A task's output up to the fleet's log limit, and whether the limit cut it.
    async fn output(&self, name: &str) -> Result<(Vec<LogChunk>, bool), DriverError> {
        let limit = parse_bytes(&self.config().limits.max_log_per_passenger).unwrap_or(0);
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        // Ask for a little more than is kept, so a cut shows.
        let ask = u32::try_from(limit.saturating_add(64 * 1024)).unwrap_or(u32::MAX);
        let mut chunks = self.service_driver(name).output(name, 0, ask).await?.chunks;
        let mut size = 0usize;
        let kept = chunks
            .iter()
            .take_while(|c| {
                size = size.saturating_add(c.data.len());
                size <= limit
            })
            .count();
        let cut = kept < chunks.len();
        chunks.truncate(kept);
        Ok((chunks, cut))
    }

    /// A queued passenger is cancelled on the spot; anything that may hold a service stays
    /// `cancel_requested` until the backend confirms it is gone.
    pub fn cancel(
        &self,
        who: &Principal,
        passenger: TicketId,
    ) -> Result<CancelResponse, DepotError> {
        self.cancel_with(who, passenger, None)
    }

    pub(crate) fn cancel_with(
        &self,
        who: &Principal,
        passenger: TicketId,
        reason: Option<&str>,
    ) -> Result<CancelResponse, DepotError> {
        let db = lock(&self.db);
        let record = owned(&db, who, passenger)?;
        let trip = record.passenger.trip.id;
        let queued = record.passenger.state == PassengerState::Queued;
        self.advance(
            &db,
            trip,
            PassengerState::CancelRequested,
            Change {
                reason,
                ..Change::default()
            },
        )?;
        if queued {
            let outcome = ended(
                OutcomeKind::Cancelled,
                None,
                reason.unwrap_or("cancelled before it was submitted"),
            );
            self.advance(
                &db,
                trip,
                PassengerState::Cancelled,
                Change {
                    outcome: Some(outcome),
                    reason,
                    ..Change::default()
                },
            )?;
        }
        let state = owned(&db, who, passenger)?.passenger.state;
        drop(db);
        self.wake.notify_one();
        Ok(CancelResponse {
            ticket_id: passenger,
            state,
        })
    }

    fn bus_lacks(&self, bus: &str, request: &PassengerRequest) -> Option<&'static str> {
        let capabilities = lock(&self.bus_capabilities)
            .get(bus)
            .copied()
            .unwrap_or_else(|| self.bus_driver(bus).capabilities());
        let config = self.config();
        let runner = config.server.bus_url.is_some() && capabilities.delivery == Delivery::Runner;
        let profile_caches = request
            .profile
            .as_deref()
            .and_then(|name| config.profile(name).ok())
            .is_some_and(|profile| !profile.caches.is_empty());
        capabilities.lacks(Needs {
            gpus: request.gpus > 0,
            volumes: runner || profile_caches,
            secret_files: runner,
            ..Needs::default()
        })
    }

    pub fn set_bus_capabilities(&self, bus: &str, capabilities: Capabilities) {
        lock(&self.bus_capabilities).insert(bus.to_string(), capabilities);
    }

    pub async fn cancel_force(
        &self,
        who: &Principal,
        passenger: TicketId,
    ) -> Result<CancelResponse, DepotError> {
        let record = owned(&*self.readers.get()?, who, passenger)?;
        let status = record.passenger;
        if status.state.is_terminal() || status.state == PassengerState::Queued {
            return self.cancel(who, passenger);
        }
        let trip = status.trip.id;
        let name = service_name(&self.config().fleet.name, passenger, status.trip.number);
        let audit = |settled: bool, why: &str| {
            self.audit(
                &who.name,
                "cancel_force",
                &passenger.to_string(),
                serde_json::json!({
                    "driver": self.driver_named(&self.service_driver_name(&name)).capabilities().name,
                    "state": status.state.as_str(),
                    "settled": settled,
                    "why": why,
                }),
            )
        };
        if status.state == PassengerState::OutcomeUnknown {
            self.settle_forced(&status, &name)?;
            audit(true, "the outcome could not be proven, settled by force");
            self.wake.notify_one();
            return Ok(CancelResponse {
                ticket_id: passenger,
                state: PassengerState::Cancelled,
            });
        }
        {
            let db = lock(&self.db);
            self.advance(
                &db,
                trip,
                PassengerState::CancelRequested,
                Change::default(),
            )?;
        }
        lock(&self.holding).remove(&name);
        let outcome = ended(OutcomeKind::Cancelled, None, "cancelled on request");
        let stopped = self
            .stop(
                &name,
                trip,
                PassengerState::Cancelled,
                "cancelled on request",
                outcome,
            )
            .await;
        if let Err(e) = stopped {
            tracing::warn!(passenger = %passenger, error = %e, "settling a forced cancel the backend could not confirm");
            let driver = self.service_driver(&name);
            for left in driver.sweep().await.unwrap_or_default() {
                if left.service != name {
                    continue;
                }
                match driver.reap(&left).await {
                    Ok(()) => {
                        tracing::info!(passenger = %passenger, bus = %left.bus, "removed the leftover container")
                    }
                    Err(e) => {
                        tracing::warn!(passenger = %passenger, bus = %left.bus, error = %e, "could not remove the leftover container")
                    }
                }
            }
            self.settle_forced(&status, &name)?;
            audit(true, "the stop was not confirmed, settled by force");
        } else {
            audit(false, "the driver confirmed the stop");
        }
        self.wake.notify_one();
        let state = owned(&*self.readers.get()?, who, passenger)?
            .passenger
            .state;
        Ok(CancelResponse {
            ticket_id: passenger,
            state,
        })
    }

    pub async fn release_cancel(
        &self,
        who: &Principal,
        passenger: TicketId,
    ) -> Result<(), DepotError> {
        let status = owned(&*self.readers.get()?, who, passenger)?.passenger;
        if status.state != PassengerState::CancelRequested {
            return Ok(());
        }
        let name = service_name(&self.config().fleet.name, passenger, status.trip.number);
        self.service_driver(&name)
            .health()
            .await
            .map_err(backend_error)?;
        lock(&self.holding).remove(&name);
        let outcome = ended(OutcomeKind::Cancelled, None, "cancelled on request");
        let stopped = self
            .stop(
                &name,
                status.trip.id,
                PassengerState::Cancelled,
                "cancelled on request",
                outcome,
            )
            .await;
        if stopped.is_err() {
            self.settle_cancel(&lock(&self.db), &status, &name)?;
        }
        Ok(())
    }

    pub fn retry(
        &self,
        who: &Principal,
        passenger: TicketId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError> {
        let mut db = lock(&self.db);
        let status = owned(&db, who, passenger)?.passenger;
        if !status.state.is_settled() {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!(
                    "passenger {passenger} is still {}; cancel it or wait for it before a retry",
                    status.state.as_str()
                ),
            ));
        }
        let unknown = status.state == PassengerState::OutcomeUnknown;
        if unknown && !acknowledge_unknown {
            return Err(DepotError::new(
                ErrorCode::RetryNeedsAcknowledge,
                format!("the outcome of passenger {passenger} is unknown and the command may already have run; acknowledge that to retry"),
            ));
        }
        let digests = status
            .request
            .luggage
            .iter()
            .chain(status.request.extra_luggage.values());
        for digest in digests {
            if !luggage_known(&db, digest)? {
                return Err(DepotError::new(
                    ErrorCode::LuggageExpired,
                    "the passenger's luggage has expired; submit it again",
                ));
            }
        }
        let number = status.trip.number + 1;
        if self.trips_used(&db, &passenger.to_string(), number)? > MAX_TRIPS {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!("passenger {passenger} is out of trips"),
            ));
        }
        let tx = db.transaction().map_err(internal)?;
        let trip = self.insert_trip(&tx, passenger, number)?;
        tx.execute(
            "UPDATE passengers SET trip_id = ?2 WHERE id = ?1",
            [passenger.to_string(), trip.to_string()],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
        if let Err(e) = audit::record(
            &db,
            self.clock.now_ms(),
            &who.name,
            "retry",
            &passenger.to_string(),
            serde_json::json!({ "trip": number, "acknowledged_unknown": unknown }),
        ) {
            tracing::warn!(error = %e, "could not record the retry in the audit");
        }
        drop(db);
        self.touch(passenger);
        self.wake.notify_one();
        Ok(RetryResponse {
            ticket_id: passenger,
            trip_id: trip,
            trip_number: number,
            previous_trip_id: status.trip.id,
            previous_outcome_unknown: unknown,
        })
    }

    pub fn health(&self) -> HealthResponse {
        let backend_error = lock(&self.backend_error).clone();
        HealthResponse {
            fleet: self.config().fleet.name.clone(),
            api_version: API_VERSION.into(),
            backend_healthy: backend_error.is_none(),
            backend_error,
        }
    }

    fn placed(&self) -> Vec<Record> {
        let outstanding: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        self.readers
            .get()
            .and_then(|db| store::in_states(&db, &outstanding))
            .unwrap_or_default()
    }

    fn floor_hold(&self, bus: &BusInfo) -> Option<String> {
        let limits = &self.config().limits;
        let disk = bus.disk?;
        let Some(mut why) = disk.below_floor(
            limits.disk_floor_percent,
            limits.floor_bytes(disk.total.unwrap_or(0)),
        ) else {
            return disk.host_below_floor(
                limits.disk_floor_percent,
                limits.floor_bytes(disk.host_total.unwrap_or(0)),
            );
        };
        if let Some(cache) = bus.disk_cache_bytes {
            why.push_str(&format!(
                ", {} of it held by saved build caches",
                format_size(cache)
            ));
        }
        Some(why)
    }

    fn overlay_disk(&self, buses: &mut [BusInfo], placed: &[Record]) {
        let config = self.config();
        let now = self.clock.now_ms();
        let reports = lock(&self.disks).clone();
        let host_reports = lock(&self.host_disks).clone();
        let cached = self
            .readers
            .get()
            .and_then(|db| store::cache_bytes_by_bus(&db))
            .unwrap_or_default();
        for w in buses {
            let budget = budget_of(&config, w);
            w.disk_cache_bytes = cached
                .get(&w.id)
                .or_else(|| cached.get(&w.hostname))
                .copied()
                .filter(|bytes| *bytes > 0);
            let reserved: u64 = placed
                .iter()
                .map(|r| &r.passenger)
                .filter(|passenger| passenger.trip.bus_id.as_deref() == Some(w.id.as_str()))
                .filter_map(|passenger| passenger.request.disk_bytes)
                .sum();
            let mut seen = w.disk.unwrap_or_default();
            if let Some((free, total, _)) = reports
                .get(&w.id)
                .filter(|(_, _, at)| now.saturating_sub(*at) <= LOAD_TTL_MS)
            {
                seen.free = Some(*free);
                seen.total = Some(*total);
            }
            if let Some((free, total, _)) = host_reports
                .get(&w.id)
                .filter(|(_, _, at)| now.saturating_sub(*at) <= LOAD_TTL_MS)
            {
                seen.host_free = Some(*free);
                seen.host_total = Some(*total);
            }
            w.disk_note = (seen.free.is_none() || seen.total.is_none())
                .then(|| "disk not reported".to_owned());
            if budget.is_none()
                && reserved == 0
                && seen.free.is_none()
                && seen.total.is_none()
                && seen.host_free.is_none()
            {
                continue;
            }
            let disk = DiskInfo {
                budget,
                reserved,
                ..seen
            };
            w.disk = Some(disk);
            if w.availability == Availability::Ready {
                if let Some(why) = self.floor_hold(w) {
                    w.availability = Availability::Draining;
                    w.availability_reason.get_or_insert(why);
                }
            }
        }
    }

    async fn fleet_buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        let mut merged = Vec::new();
        let mut failed = Vec::new();
        for (name, driver) in &self.drivers {
            match driver.buses().await {
                Ok(buses) => merged.extend(self.own_buses(name, buses)),
                Err(e) => failed.push((name, e)),
            }
        }
        if let (true, Some((name, e))) = (failed.len() == self.drivers.len(), failed.first()) {
            return Err(self.named_error(name, e.clone()));
        }
        for (name, e) in failed {
            merged.extend(self.parked_buses(name, &e.message));
        }
        Ok(self.with_driver(self.with_maintenance(self.with_disk(self.with_loads(merged)))))
    }

    fn with_driver(&self, mut buses: Vec<BusInfo>) -> Vec<BusInfo> {
        let declared = lock(&self.bus_capabilities);
        for bus in &mut buses {
            let own = bus
                .driver
                .take()
                .unwrap_or_else(|| self.fleet_driver.clone());
            bus.driver = Some(declared.get(&bus.id).map_or(own, |c| c.name.to_string()));
        }
        buses
    }

    fn with_disk(&self, mut buses: Vec<BusInfo>) -> Vec<BusInfo> {
        let placed = self.placed();
        self.overlay_disk(&mut buses, &placed);
        buses
    }

    pub async fn fleet_status(&self) -> FleetStatus {
        let reply = self.buses().await;
        let now = self.clock.now_ms();
        let cached = {
            let sampler = lock(&self.sampler);
            sampler.measured.clone().zip(sampler.load.clone())
        };
        let mut status = match cached {
            Some((mut status, load)) => {
                status.load = Some(load);
                status
            }
            None => self
                .measure_now(now)
                .map(|measured| measured.status)
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "could not measure the fleet");
                    FleetStatus::default()
                }),
        };
        status.observed_at_ms = now;
        let unremoved: Vec<(String, u64)> = lock(&self.unremoved)
            .iter()
            .map(|(name, since)| (name.clone(), *since))
            .collect();
        status.stuck_removals = unremoved
            .iter()
            .filter(|(name, since)| {
                removal::is_stuck(
                    *since,
                    now,
                    self.service_driver(name).capabilities().stop_grace_ms,
                )
            })
            .count() as u64;
        status.pass_duration_ms = *lock(&self.last_pass_ms);
        let passes = fleet::spread(lock(&self.pass_window_ms).iter().copied().collect());
        status.pass_duration_ms_p50 = (passes.count > 0).then_some(passes.p50);
        status.pass_duration_ms_p95 = (passes.count > 0).then_some(passes.p95);
        status.stale_reads = lock(&self.stale_reads)
            .iter()
            .map(|(call, age_ms)| format!("{call} {} s old", age_ms / 1000))
            .collect();
        status.state_over_ceiling = lock(&self.over_ceiling).clone();
        status.state_volume = lock(&self.state_volume).clone();
        status.placement_wait = lock(&self.placement_held)
            .as_ref()
            .map(|(since, why)| format!("{why}, for {} s", now.saturating_sub(*since) / 1000));
        status.buses = reply.buses.iter().map(fleet::bus_use).collect();
        status.queues = match self.queue_lists() {
            Ok((queued, running)) => QueueBlock::all(
                &self.config(),
                &reply.buses,
                &queued,
                &running,
                status.load.as_ref(),
                now,
            ),
            Err(e) => {
                tracing::warn!(error = %e, "could not split the queues");
                Vec::new()
            }
        };
        status.report_fields = busfactory_depot_core::api::REPORT_FIELDS
            .iter()
            .map(|f| (*f).to_string())
            .collect();
        status
    }

    pub fn report_disk(&self, bus: &str, free: u64, total: u64) {
        lock(&self.disks).insert(bus.to_string(), (free, total, self.clock.now_ms()));
    }

    pub fn report_host_disk(&self, bus: &str, free: u64, total: u64) {
        lock(&self.host_disks).insert(bus.to_string(), (free, total, self.clock.now_ms()));
    }

    pub fn report_load(&self, bus: &str, load: BusLoad) {
        let now = self.clock.now_ms();
        lock(&self.loads).insert(bus.to_string(), (load, now));
        if let Some(busy) = load.cpu_busy_pct {
            lock(&self.load_history).record(bus, now, busy);
        }
        let change =
            lock(&self.io_watch).observe(bus, now, load.io_pct, LOAD_TTL_MS, &self.config().fleet);
        if let Some(detail) = change {
            self.audit("coordinator", "io_plateau", bus, detail);
        }
    }

    pub fn report_io_top(&self, bus: &str, top: busfactory_depot_core::io_attribution::IoTop) {
        lock(&self.io_watch).record(bus, self.clock.now_ms(), top);
    }

    pub fn sampling_io(&self, bus: &str) -> bool {
        lock(&self.io_watch).sampling(bus)
    }

    pub fn report_hardware(&self, bus: &str, hardware: Hardware) {
        const MAX_BUSES: usize = 256;
        let mut known = lock(&self.hardware);
        if known.len() < MAX_BUSES || known.contains_key(bus) {
            known.insert(bus.to_string(), hardware.bounded());
        }
    }

    fn with_loads(&self, mut buses: Vec<BusInfo>) -> Vec<BusInfo> {
        let stuck: Vec<String> = lock(&self.unremoved).keys().cloned().collect();
        let listed = lock(&self.live_services)
            .as_ref()
            .map(|(names, _)| names.clone())
            .unwrap_or_default();
        for name in stuck.iter().filter(|name| listed.contains(*name)) {
            let Ok(Some((_, PassengerState::Cancelled, trip))) = self.trip_behind(name) else {
                continue;
            };
            let settled: Option<(String, Option<String>, Option<String>)> =
                self.readers.get().ok().and_then(|db| {
                    db.query_row(
                        "SELECT j.request, a.bus_id, a.intent FROM trips a
                         JOIN passengers j ON j.id = a.ticket_id WHERE a.id = ?1",
                        [&trip],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .ok()
                });
            let Some((request, bus, intent)) = settled else {
                continue;
            };
            let Ok(request) = serde_json::from_str::<PassengerRequest>(&request) else {
                continue;
            };
            if intent.as_deref() == Some(FORCED_SETTLE) {
                release(&mut buses, bus.as_deref(), request.seat_reservation());
            }
        }
        let now = self.clock.now_ms();
        let held = self.gpus_held().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not count the GPUs held");
            HashMap::new()
        });
        let reports = lock(&self.gpu_reports).clone();
        let placed = self.placed();
        let heavy_used = self.heavy_in_use(&placed, &buses);
        let unreported_max_passengers = self.config().fleet.unreported_max_passengers;
        let loads = lock(&self.loads);
        let mut hold_changes = Vec::new();
        let hardware = {
            let mut known = lock(&self.hardware);
            known.retain(|bus, _| buses.iter().any(|w| &w.id == bus || &w.hostname == bus));
            known.clone()
        };
        for bus in &mut buses {
            let fresh = loads
                .get(&bus.id)
                .filter(|(_, at)| now.saturating_sub(*at) <= LOAD_TTL_MS);
            bus.load = fresh.map(|(load, _)| *load);
            let passengers = placed
                .iter()
                .filter(|r| r.passenger.trip.bus_id.as_deref() == Some(bus.id.as_str()))
                .count() as u32;
            let unreported = unreported_wait_words(
                &bus.hostname,
                bus.load.is_none(),
                passengers,
                unreported_max_passengers,
            );
            let threads = hardware
                .get(&bus.id)
                .or_else(|| hardware.get(&bus.hostname))
                .and_then(Hardware::threads);
            let pressure_held = self.pressure_held(bus.load.as_ref(), threads);
            hold_changes.extend(self.hold_log.observe(
                &bus.id,
                pressure_held.as_deref(),
                bus.load.as_ref(),
                now,
            ));
            bus.held_back = pressure_held.or(unreported).or_else(|| {
                let (key, slots, group) = self.disk_seat(bus);
                let used = heavy_used.get(&key).copied().unwrap_or(0);
                slots
                    .filter(|slots| used >= *slots)
                    .map(|slots| disk_wait_words(&bus.hostname, used, slots, group.as_deref()))
                    .or_else(|| self.io_spacing(&bus.id, &bus.hostname, bus.load.as_ref(), now))
            });
            let config = self.config();
            let declared = config
                .buses
                .get(&bus.hostname)
                .or_else(|| config.buses.get(&bus.id));
            bus.labels = declared.map(|n| n.labels.clone()).unwrap_or_default();
            bus.exclusive = declared.map(|n| n.exclusive.clone()).unwrap_or_default();
            bus.hardware = hardware
                .get(&bus.id)
                .or_else(|| hardware.get(&bus.hostname))
                .cloned();
            let engines = &config.fleet.bus_engines;
            bus.declared = Some(DeclaredBus {
                disk: declared.and_then(|n| n.disk.clone()),
                disk_slots: match declared.and_then(|n| n.disk_group.as_ref()) {
                    Some(group) => config.disk_groups.get(group).map(|g| g.disk_slots),
                    None => declared
                        .and_then(|n| n.disk_slots)
                        .and_then(|slots| match slots {
                            DiskSlots::Count(n) => Some(n),
                            DiskSlots::Auto => None,
                        }),
                },
                disk_group: declared.and_then(|n| n.disk_group.clone()),
                work_volume: declared
                    .and_then(|n| n.work_volume.as_ref())
                    .map(|options| {
                        match (
                            options.get("type").map(String::as_str),
                            options.contains_key("device"),
                        ) {
                            (Some("none") | None, true) => "bind mount".to_owned(),
                            (Some(kind), _) => kind.to_owned(),
                            (None, false) => options
                                .get("driver")
                                .cloned()
                                .unwrap_or_else(|| "set".to_owned()),
                        }
                    }),
                engine_tunnel: engines.contains_key(&bus.hostname) || engines.contains_key(&bus.id),
                gpus: declared.map_or(0, |n| n.gpus),
            });
            let wanted = declared.map_or(0, |n| n.gpus);
            let advertised = bus.gpus.total;
            let total = if wanted == 0 {
                advertised
            } else {
                advertised.min(wanted)
            };
            bus.gpus = Gpus {
                total,
                reserved: held.get(&bus.id).copied().unwrap_or(0),
                problem: (advertised < wanted)
                    .then(|| format!("declared {wanted}, Swarm advertises {advertised}")),
                unhealthy: reports
                    .get(&bus.id)
                    .filter(|(_, at)| now.saturating_sub(*at) <= GPU_REPORT_TTL_MS)
                    .and_then(|(probe, _)| {
                        probe.error.clone().or_else(|| {
                            (probe.cards.len() < total as usize).then(|| {
                                format!("the probe saw {} of {total} cards", probe.cards.len())
                            })
                        })
                    }),
            };
        }
        drop(loads);
        hold_changes.extend(self.hold_log.ended(now));
        for (kind, bus, detail) in hold_changes {
            self.audit("coordinator", kind, &bus, detail);
        }
        buses
    }

    pub fn report_gpu(&self, bus: &str, probe: GpuProbe) {
        lock(&self.gpu_reports).insert(bus.to_string(), (probe, self.clock.now_ms()));
    }

    fn io_spacing(
        &self,
        bus_id: &str,
        host: &str,
        load: Option<&BusLoad>,
        now: u64,
    ) -> Option<String> {
        let limit = self.config().fleet.max_io_pressure;
        let io = load.map(|load| load.io_pct).filter(|io| *io > limit)?;
        let placed = *lock(&self.disk_placed).get(bus_id)?;
        (now < placed.saturating_add(60_000)).then(|| {
            format!(
                "waits for disk on {host} (io pressure {io}% over its limit of {limit}%, one heavy start per 60 s)"
            )
        })
    }

    fn pressure_held(&self, load: Option<&BusLoad>, threads: Option<u32>) -> Option<String> {
        let config = self.config();
        let limit = config.fleet.max_io_pressure;
        let rate_limited_up_to = limit + limit / 2;
        let load = load.map(|load| {
            if load.io_pct > limit && load.io_pct <= rate_limited_up_to {
                BusLoad { io_pct: 0, ..*load }
            } else {
                *load
            }
        });
        load.as_ref()
            .and_then(|load| config.fleet.holds_back(load, threads))
            .map(|why| {
                if why.starts_with("io ") {
                    format!("waits for disk ({why})")
                } else {
                    why
                }
            })
    }

    fn disk_seat(&self, bus: &BusInfo) -> (String, Option<u32>, Option<String>) {
        let config = self.config();
        let declared = config
            .buses
            .get(&bus.hostname)
            .or_else(|| config.buses.get(&bus.id));
        match declared.and_then(|n| n.disk_group.clone()) {
            Some(group) => {
                let slots = config.disk_groups.get(&group).map(|g| g.disk_slots);
                (format!("group {group}"), slots, Some(group))
            }
            None => {
                let slots = declared
                    .and_then(|n| n.disk_slots)
                    .map(|slots| match slots {
                        DiskSlots::Count(n) => n,
                        DiskSlots::Auto => bus.load.map_or(1, |load| {
                            let busy = load.cpu_busy_pct.unwrap_or(load.cpu_pct) + load.io_pct;
                            let idle = 100 - u64::from(busy.min(100));
                            ((bus.total.nano_cpus / 1_000_000_000 * idle / 400) as u32).max(1)
                        }),
                    });
                (bus.id.clone(), slots, None)
            }
        }
    }

    fn is_heavy(&self, request: &PassengerRequest) -> bool {
        request
            .profile
            .as_deref()
            .and_then(|name| self.config().profile(name).ok())
            .is_none_or(|profile| profile.disk_use == DiskUse::Heavy)
    }

    fn heavy_in_use(&self, placed: &[Record], buses: &[BusInfo]) -> HashMap<String, u32> {
        let mut used = HashMap::new();
        for Record { passenger, .. } in placed {
            let Some(bus) = passenger
                .trip
                .bus_id
                .as_deref()
                .and_then(|id| buses.iter().find(|w| w.id == id))
            else {
                continue;
            };
            if self.is_heavy(&passenger.request) {
                *used.entry(self.disk_seat(bus).0).or_insert(0) += 1;
            }
        }
        used
    }

    fn gpus_held(&self) -> Result<HashMap<String, u32>, DepotError> {
        let db = self.readers.get()?;
        let outstanding: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        let mut held = HashMap::new();
        for Record { passenger, .. } in store::in_states(&db, &outstanding)? {
            if let Some(id) = passenger.trip.bus_id {
                *held.entry(id).or_insert(0) += passenger.request.gpus;
            }
        }
        Ok(held)
    }

    /// What the backend says now, else the last list it gave, marked unhealthy.
    pub async fn buses(&self) -> BusesResponse {
        let seen = lock(&self.seen_buses).clone();
        let last_pass = seen.iter().map(|w| w.observed_at_ms).max();
        let (buses, backend_error, now) = match last_pass {
            Some(at) => (seen, lock(&self.backend_error).clone(), at),
            None => match self.fleet_buses().await {
                Ok(buses) => {
                    *lock(&self.seen_buses) = buses.clone();
                    if let Err(e) = self.observe_buses(&buses, self.clock.now_ms()) {
                        tracing::warn!(error = %e, "could not journal the buses");
                    }
                    (buses, None, self.clock.now_ms())
                }
                Err(e) => (seen, Some(e.message), self.clock.now_ms()),
            },
        };
        let queues = self.config().queues();
        let busy = if queues.values().any(|q| !q.lend_to.is_empty()) {
            self.queue_lists()
                .map(|(queued, running)| QueueBlock::busy(&queued, &running))
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        let mut names: Vec<&String> = queues.keys().collect();
        names.sort_by_key(|name| (*name != "default", name.as_str()));
        let buses: Vec<BusInfo> = buses
            .into_iter()
            .map(|mut bus| {
                for name in &names {
                    if let Some((standing, lent_by)) = bus.standing_in(&queues, name, &busy) {
                        if standing == Standing::Lent {
                            bus.lent_to.push(name.to_string());
                        }
                        bus.queues.push(BusQueue {
                            queue: name.to_string(),
                            standing,
                            lent_by,
                        });
                    }
                }
                bus
            })
            .collect();
        let seen = buses.clone();
        let (gone, fleet_now, fleet_peak_24h) = self.bus_summary(&buses, now).unwrap_or_default();
        let io_top = lock(&self.io_watch).tops(self.clock.now_ms(), &buses);
        let seats = self.seats(&buses);
        BusesResponse {
            io_top,
            drive_life: self.drive_life(&buses),
            seats,
            buses,
            observed_at_ms: now,
            backend_healthy: backend_error.is_none(),
            backend_error,
            gone,
            fleet_now,
            fleet_peak_24h,
            degraded: busfactory_depot_core::fleet_watch::degraded(&self.expected(), &seen),
            sweeps: lock(&self.last_sweeps).values().cloned().collect(),
            reapable: lock(&self.reaping).found(),
            limits: {
                let config = self.config();
                let fleet = &config.fleet;
                Some(FleetLimits {
                    max_cpu_pressure: fleet.max_cpu_pressure,
                    max_io_pressure: fleet.max_io_pressure,
                    max_memory_pressure: fleet.max_memory_pressure,
                    unreported_max_passengers: fleet.unreported_max_passengers,
                })
            },
        }
    }

    fn news(&self, key: &str, text: &str) -> bool {
        lock(&self.warned)
            .insert(key.to_string(), text.to_string())
            .as_deref()
            != Some(text)
    }

    fn settled(&self, key: &str) {
        lock(&self.warned).remove(key);
    }

    /// Checks an uploaded luggage against its digest, the limits and every file's hash, then
    /// journals it: `archive` is a finished file inside the state directory, which moves to its
    /// content address. A refusal records nothing, so no passenger can name it. This reads the whole
    /// archive; call it off the async buses.
    pub fn stage(
        &self,
        principal: &str,
        digest: &str,
        manifest: &LuggageManifest,
        archive: &Path,
        bytes: u64,
    ) -> Result<StageResponse, DepotError> {
        let limits = LuggageLimits {
            max_bytes: parse_bytes(&self.config().limits.max_luggage)?,
            ..LuggageLimits::default()
        };
        unpack(archive, manifest, digest, None, &limits)?;
        let dir = self.config().server.blob_dir().join("luggage");
        let io = |e: std::io::Error| {
            DepotError::new(ErrorCode::Internal, format!("storing the luggage: {e}"))
        };
        let db = lock(&self.db);
        let already_present = luggage_known(&db, digest)?;
        if already_present {
            // Staged again, so about to be submitted: its retention starts over.
            db.execute(
                "UPDATE luggage SET created_ms = ?2 WHERE digest = ?1",
                params![digest, int(self.clock.now_ms())],
            )
            .map_err(internal)?;
        } else {
            let json = serde_json::to_vec(manifest).map_err(internal)?;
            std::fs::write(dir.join(format!("{digest}.json")), json).map_err(io)?;
            std::fs::rename(archive, dir.join(format!("{digest}.tar.zst"))).map_err(io)?;
            db.execute(
                "INSERT INTO luggage (digest, bytes, created_ms) VALUES (?1, ?2, ?3)",
                params![digest, int(bytes), int(self.clock.now_ms())],
            )
            .map_err(internal)?;
        }
        grant_luggage(&db, principal, digest)?;
        Ok(StageResponse {
            digest: digest.to_string(),
            already_present,
        })
    }

    pub fn restage(
        &self,
        principal: &str,
        digest: &str,
    ) -> Result<Option<StageResponse>, DepotError> {
        let db = lock(&self.db);
        if !luggage_owned(&db, principal, digest)? {
            return Ok(None);
        }
        db.execute(
            "UPDATE luggage SET created_ms = ?2 WHERE digest = ?1",
            params![digest, int(self.clock.now_ms())],
        )
        .map_err(internal)?;
        Ok(Some(StageResponse {
            digest: digest.to_string(),
            already_present: true,
        }))
    }

    pub fn has_luggage(&self, principal: &str, digest: &str) -> Result<bool, DepotError> {
        luggage_owned(&*self.readers.get()?, principal, digest)
    }

    /// Where uploads are written before [`Self::stage`] takes them.
    pub fn staging_dir(&self) -> PathBuf {
        self.config().server.blob_dir().join("staging")
    }

    pub fn journal_commits(&self) -> u64 {
        self.commits.load(Ordering::Relaxed)
    }

    pub async fn refuse_another_coordinator(&self) -> Result<(), DepotError> {
        let mut names = Vec::new();
        for driver in self.drivers.values() {
            match driver.other_coordinator_services().await {
                Ok(found) => names.extend(found),
                Err(e) => {
                    tracing::warn!(error = %e, "could not look for another coordinator's services");
                }
            }
        }
        if names.is_empty() {
            return Ok(());
        }
        Err(DepotError::new(
            ErrorCode::InvalidState,
            format!(
                "the Swarm holds services of another coordinator ({}): it has to be drained first, then start this one again",
                names.join(", ")
            ),
        ))
    }

    pub async fn reconcile(&self) -> Result<(), DepotError> {
        self.end_lapsed_role_leases().await;
        let silent = lock(&self.io_watch).expire(self.clock.now_ms(), LOAD_TTL_MS);
        for (bus, detail) in silent {
            self.audit("coordinator", "io_plateau", &bus, detail);
        }
        let started = std::time::Instant::now();
        let calls_before: Vec<u64> = self.drivers.values().map(|d| d.readings().calls).collect();
        let journal_before = self.journal_micros.load(Ordering::Relaxed);
        let commits_before = self.journal_commits();
        let mut timings: Vec<(Phase, u64)> = Vec::new();
        let waits: Arc<Mutex<crate::pass_waits::PassWaits>> = Arc::default();
        let result = crate::pass_waits::PASS_WAITS
            .scope(waits.clone(), self.pass(started, &mut timings))
            .await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        *lock(&self.last_pass_ms) = Some(duration_ms);
        let waited_on_reads = u64::try_from(lock(&waits).total().as_millis()).unwrap_or(u64::MAX);
        self.note_pass(duration_ms, waited_on_reads);
        let readings: Vec<(&str, Health)> = self
            .drivers
            .iter()
            .map(|(name, driver)| (name.as_str(), driver.readings()))
            .collect();
        let backend_calls: u64 = readings
            .iter()
            .zip(&calls_before)
            .map(|((_, now), before)| now.calls.saturating_sub(*before))
            .sum();
        let slowest = readings
            .iter()
            .filter_map(|(name, now)| now.slowest_call.clone().map(|call| (*name, call)))
            .max_by_key(|(_, (_, ms))| *ms);
        let driver = slowest
            .as_ref()
            .map_or(self.fleet_driver.as_str(), |(name, _)| *name);
        let slowest_call = slowest.map(|(_, call)| call);
        let slow = (duration_ms >= self.config().limits.pass_budget_ms).then(|| {
            let timed = |wanted: Phase| {
                timings
                    .iter()
                    .filter(|(phase, _)| *phase == wanted)
                    .map(|(_, ms)| *ms)
                    .sum()
            };
            let slowest = budget::slowest(&timings);
            busfactory_depot_core::slow_pass::SlowPass {
                duration_ms,
                slowest_phase: slowest.map(|(phase, _)| format!("{phase:?}").to_lowercase()),
                slowest_phase_ms: slowest.map(|(_, ms)| ms),
                lock_ms: timed(Phase::Lock),
                health_ms: timed(Phase::Health),
                observation_ms: timed(Phase::Observation),
                slowest_call: slowest_call.as_ref().map(|(name, _)| name.clone()),
                slowest_call_ms: slowest_call.as_ref().map(|(_, ms)| *ms),
                io_pressure_hundredths: std::fs::read_to_string("/proc/pressure/io")
                    .ok()
                    .and_then(|text| {
                        busfactory_depot_core::journal_disk::parse_io_pressure_avg10(&text)
                    })
                    .map(|percent| (percent * 100.0).round() as u32),
                driver: Some(driver.to_string()),
                backend_calls,
            }
        });
        self.track_budget(slow.clone());
        let journal_commits = self.journal_commits().saturating_sub(commits_before);
        let journal_ms = self
            .journal_micros
            .load(Ordering::Relaxed)
            .saturating_sub(journal_before)
            / 1000;
        if let Some(slow) = slow {
            tracing::warn!(
                duration_ms,
                driver,
                backend_calls,
                journal_ms,
                journal_commits,
                slowest_phase = ?slow.slowest_phase,
                slowest_ms = slow.slowest_phase_ms,
                lock_ms = slow.lock_ms,
                health_ms = slow.health_ms,
                observation_ms = slow.observation_ms,
                slowest_call = ?slow.slowest_call,
                slowest_call_ms = slow.slowest_call_ms,
                io_pressure_hundredths = ?slow.io_pressure_hundredths,
                "reconcile pass was slow"
            );
        } else {
            tracing::debug!(
                duration_ms,
                driver,
                backend_calls,
                journal_ms,
                journal_commits,
                "reconcile pass"
            );
        }
        match self.degraded() {
            Some(why) if self.news("degraded", &why) => tracing::warn!("{why}"),
            Some(_) => {}
            None => self.settled("degraded"),
        }
        result
    }

    fn wait_for_answer(&self) -> Result<(), DepotError> {
        let queued = store::in_states(&*self.readers.get()?, &[PassengerState::Queued])?;
        let changing: Vec<TripId> = queued
            .iter()
            .filter(|r| {
                steady_reason(r.passenger.reason.as_deref().unwrap_or_default()) != WAITS_FOR_ANSWER
            })
            .map(|r| r.passenger.trip.id)
            .collect();
        if changing.is_empty() {
            return Ok(());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let _held = TouchHold::hold(self);
        for trip in changing {
            let change = Change {
                reason: Some(WAITS_FOR_ANSWER),
                ..Change::default()
            };
            self.advance(&tx, trip, PassengerState::Queued, change)?;
        }
        tx.commit().map_err(internal)
    }

    fn set_backend_error(&self, now: Option<String>) {
        let mut error = lock(&self.backend_error);
        if *error != now {
            *error = now;
            self.touch_all();
        }
    }

    async fn watch_membership(&self) {
        let now = self.clock.now_ms();
        {
            let mut last = lock(&self.last_membership_ms);
            if last.is_some_and(|t| now.saturating_sub(t) < MEMBERSHIP_EVERY_MS) {
                return;
            }
            *last = Some(now);
        }
        let buses = lock(&self.seen_buses).clone();
        if let Err(e) = self.observe_buses(&buses, now) {
            tracing::warn!(error = %e, "could not journal the buses");
        }
    }

    async fn pass(
        &self,
        started: std::time::Instant,
        timings: &mut Vec<(Phase, u64)>,
    ) -> Result<(), DepotError> {
        let waiting = std::time::Instant::now();
        let _one = self.tick.lock().await;
        timings.push((Phase::Lock, elapsed_ms(waiting)));
        for driver in self.drivers.values() {
            driver.take_slowest_call();
        }
        let seq = self.pass_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let budget = Duration::from_millis(self.config().limits.pass_budget_ms);
        let asked = std::time::Instant::now();
        let mut unreachable: Vec<(String, DriverError, bool)> = Vec::new();
        let mut healthy = Vec::new();
        for (name, driver) in &self.drivers {
            match driver.health().await {
                Ok(_) => healthy.push((name, driver)),
                Err(e) => unreachable.push((name.clone(), e, false)),
            }
        }
        timings.push((Phase::Health, elapsed_ms(asked)));
        if healthy.is_empty() {
            self.note_unreachable(&unreachable);
            for phase in [Phase::Expire, Phase::Gc] {
                self.run_phase(phase, seq, timings, &[], &HashMap::new())
                    .await?;
            }
            return Ok(());
        }
        let listing = std::time::Instant::now();
        let mut seen = Vec::new();
        for (name, driver) in healthy {
            match driver.fleet().await {
                Ok(observation) => seen.push((name, observation, driver.readings())),
                Err(e) => unreachable.push((name.clone(), e, true)),
            }
        }
        timings.push((Phase::Observation, elapsed_ms(listing)));
        self.note_unreachable(&unreachable);
        if seen.is_empty() {
            return match unreachable.into_iter().find(|(_, _, at_fleet)| *at_fleet) {
                Some((_, e, _)) => Err(backend_error(e)),
                None => Ok(()),
            };
        }
        let seen_count = seen.len();
        let mut fleet_observation = FleetObservation {
            buses: Vec::new(),
            services: Vec::new(),
        };
        let mut stale = Vec::new();
        let mut unlisted = HashSet::new();
        let mut waiting = Vec::new();
        for (name, observation, readings) in seen {
            fleet_observation
                .buses
                .extend(self.own_buses(name, observation.buses));
            {
                let mut routes = lock(&self.routes);
                routes.service.retain(|_, held| held != name);
                routes.service.extend(
                    observation
                        .services
                        .iter()
                        .map(|s| (s.name.clone(), name.clone())),
                );
            }
            fleet_observation.services.extend(observation.services);
            stale.extend(readings.stale_reads);
            unlisted.extend(readings.not_yet_listed);
            if let Some(why) = readings.placement_wait {
                waiting.push((name.clone(), why));
            }
        }
        for (name, e, _) in &unreachable {
            fleet_observation
                .buses
                .extend(self.parked_buses(name, &e.message));
        }
        let placement_wait = if waiting.len() == seen_count {
            let many = self.drivers.len() > 1;
            Some(
                waiting
                    .iter()
                    .map(|(name, why)| {
                        if many {
                            format!("driver {name}: {why}")
                        } else {
                            why.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        } else {
            for bus in &mut fleet_observation.buses {
                if let Some((name, why)) = waiting
                    .iter()
                    .find(|(name, _)| bus.driver.as_deref() == Some(name.as_str()))
                {
                    bus.availability = Availability::Unknown;
                    bus.availability_reason = Some(format!("driver {name} holds placement: {why}"));
                }
            }
            None
        };
        *lock(&self.stale_reads) = stale.clone();
        let followed = std::time::Instant::now();
        let outstanding: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding())
            .collect();
        let records = store::in_states(&*self.readers.get()?, &outstanding)?;
        let buses = self.with_driver(
            self.with_maintenance(self.with_disk(self.with_loads(fleet_observation.buses))),
        );
        *lock(&self.seen_buses) = buses.clone();
        let services: HashMap<String, Observation> = fleet_observation
            .services
            .into_iter()
            .map(|s| (s.name.clone(), s))
            .collect();
        *lock(&self.live_services) = Some((
            services
                .keys()
                .cloned()
                .chain(unlisted.iter().cloned())
                .collect(),
            std::time::Instant::now(),
        ));
        let down = self.unreachable_drivers();
        let mut stops = Vec::new();
        for record in records {
            let key = record.passenger.id.to_string();
            let name = service_name(
                &self.config().fleet.name,
                record.passenger.id,
                record.passenger.trip.number,
            );
            if unlisted.contains(&name) && !services.contains_key(&name) {
                continue;
            }
            if !down.is_empty()
                && !services.contains_key(&name)
                && self
                    .held_by(&name, record.passenger.trip.bus_id.as_deref())
                    .is_some_and(|driver| down.contains_key(&driver))
            {
                continue;
            }
            let decided = stops.len();
            match self
                .follow(&record, &buses, services.get(&name).cloned(), &mut stops)
                .await
            {
                Ok(()) if stops.len() > decided => {}
                Ok(()) => self.settled(&key),
                Err(e) => {
                    let pending = self.removal_pending(&name);
                    if self.news(&key, &format!("{pending} {}", e.message)) {
                        if pending {
                            tracing::debug!(passenger = %record.passenger.id, error = %e, "the passenger's service is still being removed");
                        } else {
                            tracing::warn!(passenger = %record.passenger.id, error = %e, "could not follow the passenger");
                        }
                    }
                }
            }
        }
        if let Err(e) = self.carry_out(stops).await {
            tracing::warn!(error = %e, "could not journal what this pass decided to stop");
        }
        self.record_observed()?;
        timings.push((Phase::Follow, elapsed_ms(followed)));
        let dispatched = std::time::Instant::now();
        let placed = if let Some(why) = placement_wait {
            let now = self.clock.now_ms();
            let since = {
                let mut held = lock(&self.placement_held);
                let since = held.as_ref().map_or(now, |(since, _)| *since);
                *held = Some((since, why.clone()));
                since
            };
            if self.news("placement-stale", &why) {
                tracing::warn!("nothing is placed: {why}");
            }
            match now.saturating_sub(since) >= WAITS_FOR_ANSWER_AFTER_MS {
                true => self.wait_for_answer(),
                false => Ok(()),
            }
        } else {
            *lock(&self.placement_held) = None;
            self.settled("placement-stale");
            self.dispatch(&buses).await
        };
        timings.push((Phase::Dispatch, elapsed_ms(dispatched)));
        let ran_before: Vec<(Phase, u64)> = lock(&self.phase_ran)
            .iter()
            .map(|(phase, at)| (*phase, *at))
            .collect();
        for (ran, phase) in budget::oldest_deferred_first(&ran_before)
            .into_iter()
            .enumerate()
        {
            if ran > 0 && started.elapsed() >= budget {
                break;
            }
            self.run_phase(phase, seq, timings, &buses, &services)
                .await?;
        }
        placed
    }

    async fn run_phase(
        &self,
        phase: Phase,
        seq: u64,
        timings: &mut Vec<(Phase, u64)>,
        buses: &[BusInfo],
        services: &HashMap<String, Observation>,
    ) -> Result<(), DepotError> {
        lock(&self.phase_ran).insert(phase, seq);
        let began = std::time::Instant::now();
        let result = match phase {
            Phase::Expire => self.expire_queued(),
            Phase::Gc => {
                let expired = self.gc().unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "retention pass failed");
                    Vec::new()
                });
                self.remove_expired(expired, services).await
            }
            Phase::Prepull => {
                self.prepull(buses).await;
                Ok(())
            }
            Phase::Membership => {
                self.watch_membership().await;
                Ok(())
            }
            Phase::Sweep => {
                let swept = self.sweep(services.values().cloned().collect()).await;
                for driver in self.drivers.values() {
                    if let Err(e) = driver.settle_work_volumes().await {
                        tracing::warn!(error = %e, "work volumes of finished passengers are still waiting to be removed");
                    }
                }
                swept
            }
            Phase::Watch => {
                self.watch_fleet(buses).await;
                self.finish_drains(buses).await;
                self.watch_output().await;
                Ok(())
            }
            Phase::Follow | Phase::Dispatch | Phase::Lock | Phase::Health | Phase::Observation => {
                Ok(())
            }
        };
        timings.push((phase, elapsed_ms(began)));
        result
    }

    async fn remove_expired(
        &self,
        expired: Vec<String>,
        services: &HashMap<String, Observation>,
    ) -> Result<(), DepotError> {
        for name in expired {
            if let Some(seen) = services.get(&name) {
                if !self.journalled(seen)? {
                    continue;
                }
            }
            match self.remove(&name).await {
                Ok(()) => self.settled(&name),
                Err(e) => {
                    if self.news(&name, &e.message) {
                        tracing::warn!(service = %name, error = %e, "could not tidy an expired trip");
                    }
                }
            }
        }
        Ok(())
    }

    async fn prepull(&self, buses: &[BusInfo]) {
        let mut busy: HashSet<String> = lock(&self.pulls)
            .iter()
            .filter(|(_, done)| !**done)
            .map(|((_, bus), _)| bus.clone())
            .collect();
        for bus in buses.iter().filter(|w| {
            self.config().limits.prepull_images
                && w.eligible
                && w.availability == Availability::Ready
        }) {
            for image in self
                .config()
                .images
                .values()
                .filter(|i| i.platform == bus.platform)
            {
                let key = (image.reference.clone(), bus.id.clone());
                let known = lock(&self.pulls).get(&key).copied();
                if known == Some(true) || (known.is_none() && busy.contains(&bus.id)) {
                    continue;
                }
                match self
                    .bus_driver(&bus.id)
                    .prepare(&image.reference, &bus.id)
                    .await
                {
                    Ok(Pull::Pulled) => {
                        lock(&self.pulls).insert(key, true);
                        busy.remove(&bus.id);
                    }
                    Ok(Pull::Pulling) => {
                        lock(&self.pulls).insert(key, false);
                        busy.insert(bus.id.clone());
                    }
                    Ok(Pull::Failed(why)) => {
                        tracing::warn!(image = %image.reference, bus = %bus.hostname, error = %why, "could not pull an approved image ahead; the first passenger there will pull it");
                        lock(&self.pulls).insert(key, true);
                        busy.remove(&bus.id);
                    }
                    Err(e)
                        if self
                            .news(&format!("pull {} {}", image.reference, bus.id), &e.message) =>
                    {
                        tracing::warn!(image = %image.reference, bus = %bus.hostname, error = %e, "could not pull an approved image ahead");
                    }
                    Err(_) => {}
                }
            }
        }
    }

    fn queue_expired(&self, passenger: &PassengerStatus) -> bool {
        let limit = passenger
            .request
            .queue_timeout_seconds
            .unwrap_or(self.config().limits.queue_timeout_seconds);
        self.clock
            .now_ms()
            .saturating_sub(passenger.trip.created_at_ms)
            >= limit.saturating_mul(1000)
    }

    fn expire_queued(&self) -> Result<(), DepotError> {
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let _held = TouchHold::hold(self);
        for Record { passenger, .. } in store::in_states(&tx, &[PassengerState::Queued])? {
            if self.queue_expired(&passenger) {
                let message = "waited longer than its queue timeout";
                let outcome = ended(
                    OutcomeKind::TimedOut,
                    Some(ErrorCode::QueueTimeout),
                    message,
                );
                let change = Change {
                    reason: Some(message),
                    outcome: Some(outcome),
                    ..Change::default()
                };
                self.advance(&tx, passenger.trip.id, PassengerState::TimedOut, change)?;
            }
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(())
    }

    fn confirm(&self, trip: TripId) -> Result<(), DepotError> {
        lock(&self.db)
            .execute(
                "UPDATE trips SET confirmed = 1 WHERE id = ?1",
                [trip.to_string()],
            )
            .map_err(internal)?;
        Ok(())
    }

    fn finish(
        &self,
        trip: TripId,
        state: PassengerState,
        reason: &str,
        outcome: PassengerOutcome,
    ) -> Result<(), DepotError> {
        let change = Change {
            reason: Some(reason),
            outcome: Some(outcome),
            ..Change::default()
        };
        self.advance(&lock(&self.db), trip, state, change).map(drop)
    }

    async fn stop(
        &self,
        name: &str,
        trip: TripId,
        state: PassengerState,
        reason: &str,
        outcome: PassengerOutcome,
    ) -> Result<(), DepotError> {
        let id = trip.to_string();
        store::keep_intent(&lock(&self.db), &id, &format!("stop:{}", state.as_str()))?;
        if let Err(e) = self.keep_output(trip, name).await {
            tracing::warn!(service = %name, error = %e, "stopping without its output");
        }
        match self.removed(name, trip, outcome).await {
            Ok(outcome) => self.finish(trip, state, reason, outcome),
            Err((e, doubtful)) => {
                if !doubtful.is_empty() {
                    store::note_doubtful(&lock(&self.db), &id, &doubtful)?;
                }
                Err(e)
            }
        }
    }

    async fn removed(
        &self,
        name: &str,
        trip: TripId,
        mut outcome: PassengerOutcome,
    ) -> Result<PassengerOutcome, (DepotError, Vec<String>)> {
        let bus = self.bus_of(trip);
        if let Err(e) = self.remove(name).await {
            let doubtful = match e.kind.class() {
                ErrorClass::UnknownOutcome => {
                    let buses = self.service_driver(name).doubtful(name);
                    if buses.is_empty() {
                        bus.into_iter().collect()
                    } else {
                        buses
                    }
                }
                _ => Vec::new(),
            };
            return Err((backend_error(e), doubtful));
        }
        self.clean_after(name, trip, bus.as_deref()).await;
        let report = self
            .readers
            .get()
            .and_then(|db| store::report(&db, &trip.to_string()))
            .map_err(|e| (e, Vec::new()))?;
        if let Some(report) = report {
            outcome.command_exit_code = report.command_exit_code;
            if report.oom_killed {
                outcome.oom = OomEvidence::Proven;
            }
        }
        Ok(outcome)
    }

    async fn carry_out(&self, stops: Vec<Stop>) -> Result<(), DepotError> {
        if stops.is_empty() {
            return Ok(());
        }
        let mut outputs = Vec::with_capacity(stops.len());
        for stop in &stops {
            outputs.push(match self.fetch_output(stop.passenger.trip.id, &stop.name).await {
                Ok(kept) => kept,
                Err(e) => {
                    tracing::warn!(service = %stop.name, error = %e, "stopping without its output");
                    None
                }
            });
        }
        {
            let mut db = lock(&self.db);
            let mut tx = db.transaction().map_err(internal)?;
            for (stop, kept) in stops.iter().zip(&outputs) {
                let id = stop.passenger.trip.id.to_string();
                store::keep_intent(&tx, &id, &stop.intent)?;
                if let Some((bus, until)) = &stop.cool {
                    store::set_cooling(&tx, bus, *until)?;
                }
                if let Some(kept) = kept {
                    let output = tx.savepoint().map_err(internal)?;
                    match self.store_output(&output, &id, kept) {
                        Ok(()) => output.commit().map_err(internal)?,
                        Err(e) => {
                            tracing::warn!(service = %stop.name, error = %e, "stopping without its output")
                        }
                    }
                }
            }
            let committing = std::time::Instant::now();
            tx.commit().map_err(internal)?;
            self.note_write(committing, true);
        }
        for (bus, until) in stops.iter().filter_map(|s| s.cool.as_ref()) {
            lock(&self.cooling).insert(bus.clone(), *until);
        }
        for stop in stops {
            let key = stop.passenger.id.to_string();
            let trip = stop.passenger.trip.id;
            let e = match self.removed(&stop.name, trip, stop.outcome.clone()).await {
                Ok(outcome) => {
                    lock(&self.observed).stopped.push((stop, outcome));
                    self.settled(&key);
                    continue;
                }
                Err((e, doubtful)) => {
                    if !doubtful.is_empty() {
                        lock(&self.observed).doubtful.push((trip, doubtful));
                    }
                    e
                }
            };
            if stop.state == PassengerState::Cancelled {
                let asked = store::entered_ms(
                    &*self.readers.get()?,
                    &trip.to_string(),
                    PassengerState::CancelRequested,
                )?;
                let limit = self
                    .config()
                    .limits
                    .cancel_confirm_seconds
                    .saturating_mul(1000);
                if asked.is_some_and(|at| self.clock.now_ms().saturating_sub(at) >= limit) {
                    tracing::warn!(passenger = %stop.passenger.id, error = %e, "settling a cancel whose stop never confirmed");
                    lock(&self.observed)
                        .unconfirmed
                        .push((stop.passenger, stop.name));
                    self.settled(&key);
                    continue;
                }
                if e.message.contains("not confirmed") {
                    lock(&self.observed).reasons.push((trip, e.message.clone()));
                }
            }
            let pending = self.removal_pending(&stop.name);
            if self.news(&key, &format!("{pending} {}", e.message)) {
                if pending {
                    tracing::debug!(passenger = %stop.passenger.id, error = %e, "the passenger's service is still being removed");
                } else {
                    tracing::warn!(passenger = %stop.passenger.id, error = %e, "could not follow the passenger");
                }
            }
        }
        Ok(())
    }

    async fn signed_report(
        &self,
        name: &str,
        trip: TripId,
    ) -> Result<Option<FinalReport>, DriverError> {
        let token = self.passenger_token(trip);
        let stdout: String = self
            .service_driver(name)
            .tail(name, 64)
            .await?
            .iter()
            .filter(|c| c.stream == LogStream::Stdout)
            .map(|c| c.data.as_str())
            .collect();
        Ok(stdout
            .lines()
            .rev()
            .find_map(|line| verify_report_line(&token, line)))
    }

    async fn keep_output(&self, trip: TripId, name: &str) -> Result<(), DepotError> {
        let Some(kept) = self.fetch_output(trip, name).await? else {
            return Ok(());
        };
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        self.store_output(&tx, &trip.to_string(), &kept)?;
        tx.commit().map_err(internal)
    }

    async fn fetch_output(
        &self,
        trip: TripId,
        name: &str,
    ) -> Result<Option<KeptOutput>, DepotError> {
        let id = trip.to_string();
        let (last, wanted) = {
            let db = self.readers.get()?;
            (
                store::last_log(&db, &id)?,
                store::report(&db, &id)?.map_or(0, |r| r.last_log_seq),
            )
        };
        if last > 0 && last >= wanted {
            return Ok(None);
        }
        let (mut chunks, truncated) = self.output(name).await.map_err(backend_error)?;
        chunks.retain(|c| {
            let signed = c.data.strip_prefix(REPORT_LINE_PREFIX).map(str::as_bytes);
            !signed.is_some_and(|b| {
                b.len() > 64 && b[..64].iter().all(u8::is_ascii_hexdigit) && b[64] == b' '
            })
        });
        let engine: String = chunks
            .iter()
            .map(|c| c.data.as_str())
            .filter(|data| !data.starts_with("depot-runner:"))
            .collect();
        let (seen_last, stored_chunks) = {
            let db = self.readers.get()?;
            let seen_last = store::last_log(&db, &id)?;
            let stored = if seen_last == 0 {
                Vec::new()
            } else {
                store::logs(&db, self.config().server.blob_dir(), &id, 0, usize::MAX)?.0
            };
            (seen_last, stored)
        };
        let stored: String = stored_chunks.iter().map(|c| c.data.as_str()).collect();
        Ok(Some(KeptOutput {
            chunks,
            truncated,
            engine,
            seen_last,
            stored,
        }))
    }

    fn store_output(&self, tx: &Connection, id: &str, kept: &KeptOutput) -> Result<(), DepotError> {
        let KeptOutput {
            chunks,
            truncated,
            engine,
            seen_last,
            stored,
        } = kept;
        let (truncated, seen_last) = (*truncated, *seen_last);
        let limit = parse_bytes(&self.config().limits.max_log_per_passenger).unwrap_or(0);
        let last = store::last_log(tx, id)?;
        if last == 0 {
            for chunk in chunks {
                store::add_log(tx, self.config().server.blob_dir(), id, chunk)?;
            }
            let settled = store::report(tx, id)?.map(|report| {
                report.logs_truncated || truncated || (report.last_log_seq > 0 && chunks.is_empty())
            });
            tx.execute(
                "UPDATE trips SET logs_truncated = CASE WHEN ?3 THEN ?2 ELSE logs_truncated OR ?2 END WHERE id = ?1",
                params![id, settled.unwrap_or(truncated), settled.is_some()],
            )
            .map_err(internal)?;
        } else if last == seen_last {
            if let Some(rest) = engine
                .strip_prefix(stored.as_str())
                .filter(|r| !r.is_empty())
            {
                let (mut seq, mut used, mut cut) = (last, stored.len() as u64, false);
                for line in rest.split_inclusive('\n') {
                    if used + line.len() as u64 > limit {
                        cut = true;
                        break;
                    }
                    seq += 1;
                    used += line.len() as u64;
                    let chunk = LogChunk {
                        seq,
                        stream: LogStream::Stdout,
                        data: line.to_string(),
                        at_ms: self.clock.now_ms(),
                    };
                    store::add_log(tx, self.config().server.blob_dir(), id, &chunk)?;
                }
                let reported_cut = store::report(tx, id)?.is_some_and(|r| r.logs_truncated);
                tx.execute(
                    "UPDATE trips SET log_bytes = ?2, logs_truncated = ?3 WHERE id = ?1",
                    params![id, int(used), reported_cut || cut || truncated],
                )
                .map_err(internal)?;
            }
        }
        Ok(())
    }

    async fn remove(&self, name: &str) -> Result<(), DriverError> {
        let now = self.clock.now_ms();
        let held = lock(&self.holding)
            .get(name)
            .filter(|h| now < h.next_ms)
            .map(|h| h.error.clone());
        if let Some(error) = held {
            if self.removal_stuck(name) {
                self.audit_stop(name, "unproven");
            }
            return Err(error);
        }
        match self.service_driver(name).stop(name).await {
            Ok(()) => {
                lock(&self.holding).remove(name);
                lock(&self.unremoved).remove(name);
                self.audit_stop(name, "ok");
                Ok(())
            }
            Err(e) if e.kind.class() == ErrorClass::UnknownOutcome => {
                lock(&self.unremoved).entry(name.to_string()).or_insert(now);
                if self.removal_stuck(name) {
                    self.audit_stop(name, "unproven");
                }
                let mut holding = lock(&self.holding);
                let step_ms = holding
                    .get(name)
                    .map_or(1_000, |h| h.step_ms.saturating_mul(2).min(60_000));
                holding.insert(
                    name.to_string(),
                    Hold {
                        next_ms: now.saturating_add(step_ms),
                        step_ms,
                        error: e.clone(),
                    },
                );
                Err(e)
            }
            Err(e) => {
                if e.kind == DriverErrorKind::NotOwned {
                    lock(&self.unremoved).remove(name);
                } else {
                    lock(&self.unremoved).entry(name.to_string()).or_insert(now);
                }
                Err(e)
            }
        }
    }

    fn audit_stop(&self, name: &str, answer: &str) {
        if !lock(&self.stops_audited).insert(format!("{name} {answer}")) {
            return;
        }
        let (subject, trip) = match self.trip_behind(name) {
            Ok(Some((passenger, _, trip))) => (passenger.to_string(), Some(trip)),
            _ => (name.to_string(), None),
        };
        self.audit(
            "coordinator",
            "job_stop",
            &subject,
            serde_json::json!({
                "driver": self.service_driver(name).capabilities().name,
                "passenger": subject,
                "trip": trip,
                "name": name,
                "answer": answer,
            }),
        );
    }

    fn removal_stuck(&self, name: &str) -> bool {
        let now = self.clock.now_ms();
        let since = lock(&self.unremoved).get(name).copied();
        since.is_some_and(|since| {
            removal::is_stuck(
                since,
                now,
                self.service_driver(name).capabilities().stop_grace_ms,
            )
        })
    }

    fn removal_pending(&self, name: &str) -> bool {
        let failing = lock(&self.unremoved).contains_key(name);
        failing && !self.removal_stuck(name)
    }

    fn stamp_leftover(
        &self,
        passenger: TicketId,
        trip: &str,
        name: &str,
        bus: &str,
    ) -> Result<(), DepotError> {
        let bus = lock(&self.seen_buses)
            .iter()
            .find(|w| w.id == bus)
            .map_or_else(|| bus.to_string(), |w| w.hostname.clone());
        let reason = format!(
            "{} {bus} for a leftover container of {name}",
            removal::STAMP
        );
        if store::note_leftover(&lock(&self.db), trip, &reason)? {
            self.touch(passenger);
        }
        Ok(())
    }

    fn settle_forced(&self, passenger: &PassengerStatus, name: &str) -> Result<(), DepotError> {
        let check = passenger
            .trip
            .bus_id
            .as_deref()
            .map(|bus| format!("; check bus {bus} for a leftover container of {name}"))
            .unwrap_or_default();
        let message = format!("settled by force: the stop was not confirmed{check}");
        let change = Change {
            reason: Some(&message),
            outcome: Some(ended(OutcomeKind::Cancelled, None, &message)),
            ..Change::default()
        };
        let db = lock(&self.db);
        self.advance(&db, passenger.trip.id, PassengerState::Cancelled, change)?;
        db.execute(
            "UPDATE trips SET gone = 1, intent = ?2 WHERE id = ?1",
            params![passenger.trip.id.to_string(), FORCED_SETTLE],
        )
        .map_err(internal)?;
        drop(db);
        release(
            &mut lock(&self.seen_buses),
            passenger.trip.bus_id.as_deref(),
            passenger.request.seat_reservation(),
        );
        lock(&self.unremoved)
            .entry(name.to_string())
            .or_insert(self.clock.now_ms());
        self.audit_stop(name, "unproven");
        Ok(())
    }

    fn settle_cancel(
        &self,
        db: &Connection,
        passenger: &PassengerStatus,
        name: &str,
    ) -> Result<(), DepotError> {
        let trip = passenger.trip.id;
        let ran = passenger.trip.started_at_ms.is_some();
        let check = passenger
            .trip
            .bus_id
            .as_deref()
            .map(|bus| format!("; check bus {bus} for a leftover container of {name}"))
            .unwrap_or_default();
        let (state, outcome, reason) = if ran {
            let message = format!("the stop was not confirmed and the command had started{check}");
            (
                PassengerState::OutcomeUnknown,
                ended(
                    OutcomeKind::Unknown,
                    Some(ErrorCode::OutcomeUnknown),
                    &message,
                ),
                message,
            )
        } else {
            let message = format!(
                "cancelled; the stop was not confirmed and the command never started{check}"
            );
            (
                PassengerState::Cancelled,
                ended(OutcomeKind::Cancelled, None, &message),
                message,
            )
        };
        let change = Change {
            reason: Some(&reason),
            outcome: Some(outcome),
            ..Change::default()
        };
        self.advance(db, trip, state, change)?;
        db.execute(
            "UPDATE trips SET gone = 1 WHERE id = ?1",
            [trip.to_string()],
        )
        .map_err(internal)?;
        Ok(())
    }

    async fn follow(
        &self,
        record: &Record,
        buses: &[BusInfo],
        seen: Option<Observation>,
        stops: &mut Vec<Stop>,
    ) -> Result<(), DepotError> {
        let passenger = &record.passenger;
        let trip = passenger.trip.id;
        let name = service_name(
            &self.config().fleet.name,
            passenger.id,
            passenger.trip.number,
        );
        let stop = |intent: &str, state: PassengerState, reason: &str, code: Option<ErrorCode>| {
            let kind = match state {
                PassengerState::Cancelled => OutcomeKind::Cancelled,
                PassengerState::TimedOut => OutcomeKind::TimedOut,
                PassengerState::Unschedulable => OutcomeKind::Unschedulable,
                _ => OutcomeKind::InfrastructureFailed,
            };
            Stop {
                passenger: passenger.clone(),
                name: name.clone(),
                intent: intent.to_string(),
                state,
                reason: reason.to_string(),
                outcome: ended(kind, code, reason),
                cool: None,
            }
        };
        let requeue = |cooling: bool| {
            let bus = passenger.trip.bus_id.clone().filter(|_| cooling);
            let until = self.clock.now_ms().saturating_add(
                self.config()
                    .limits
                    .start_timeout_seconds
                    .saturating_mul(1000),
            );
            Stop {
                cool: bus.map(|w| (w, until)),
                ..stop(
                    "requeue",
                    PassengerState::TimedOut,
                    "did not start within its start timeout",
                    Some(ErrorCode::QueueTimeout),
                )
            }
        };
        let reclaim = || {
            let host = passenger
                .trip
                .bus_id
                .as_deref()
                .and_then(|id| buses.iter().find(|w| w.id == id))
                .map_or("its bus", BusInfo::display_name);
            stop(
                "reclaim",
                PassengerState::TimedOut,
                &format!("moved off {host} for a benchmark"),
                None,
            )
        };
        let expire = || {
            stop(
                "expire",
                PassengerState::TimedOut,
                "did not start within its queue timeout",
                Some(ErrorCode::QueueTimeout),
            )
        };
        let deadline = || {
            stop(
                "stop:timed_out",
                PassengerState::TimedOut,
                "ran longer than its execution timeout",
                Some(ErrorCode::ExecutionTimeout),
            )
        };
        let unschedulable = |message: &str| {
            stop(
                "stop:unschedulable",
                PassengerState::Unschedulable,
                message,
                Some(ErrorCode::Unschedulable),
            )
        };
        let refused = |message: &str| {
            stop(
                "stop:infrastructure_failed",
                PassengerState::InfrastructureFailed,
                message,
                Some(ErrorCode::BackendError),
            )
        };
        if let Some(seen) = &seen {
            if seen.labels.get(LABEL_TRIP) != Some(&trip.to_string()) {
                let message = format!("service {name} is not this trip's; it was left alone");
                let outcome = ended(
                    OutcomeKind::InfrastructureFailed,
                    Some(ErrorCode::BackendError),
                    &message,
                );
                return self.finish(
                    trip,
                    PassengerState::InfrastructureFailed,
                    &message,
                    outcome,
                );
            }
            if !record.confirmed {
                lock(&self.observed).confirmed.push(trip);
            }
        }
        let state = store::passenger(&*self.readers.get()?, passenger.id)?
            .map_or(passenger.state, |r| r.passenger.state);
        let report = store::report(&*self.readers.get()?, &trip.to_string())?;
        let finished = seen
            .as_ref()
            .is_some_and(|s| matches!(s.task, TaskState::Complete | TaskState::Failed));
        let command_ended = report
            .as_ref()
            .is_some_and(|r| matches!(r.termination, Termination::Exited | Termination::Signalled));
        let lost = seen.as_ref().is_none_or(|s| {
            matches!(
                s.task,
                TaskState::Shutdown | TaskState::Orphaned | TaskState::Unknown
            )
        });
        if lost && report.is_some() && state != PassengerState::Queued {
            return self.collect(passenger, &name, None).await;
        }

        if state == PassengerState::CancelRequested && !finished && !command_ended {
            stops.push(stop(
                "stop:cancelled",
                PassengerState::Cancelled,
                "cancelled on request",
                None,
            ));
            return Ok(());
        }

        let intent = store::intent(&*self.readers.get()?, &trip.to_string())?;
        let (intent, doubtful) = match intent.as_deref().map(|i| i.split_once('|')) {
            Some(Some((base, buses))) => (Some(base), buses.strip_prefix("doubtful:")),
            Some(None) => (intent.as_deref(), None),
            None => (None, None),
        };
        let unanswered = doubtful
            .into_iter()
            .flat_map(|buses| buses.split(','))
            .any(|bus| {
                buses.iter().find(|w| w.id == bus).is_none_or(|w| {
                    matches!(w.availability, Availability::Down | Availability::Unknown)
                })
            });
        if !finished && unanswered {
            return Ok(());
        }
        let queues = self.config().queues();
        let borrowed_bus = passenger
            .trip
            .bus_id
            .as_deref()
            .and_then(|id| buses.iter().find(|w| w.id == id))
            .filter(|bus| lender_of(&queues, bus, passenger.queue_name()).is_some());
        let wanted_back = match borrowed_bus {
            Some(bus)
                if !finished
                    && !command_ended
                    && intent.is_none()
                    && matches!(state, PassengerState::Starting | PassengerState::Running) =>
            {
                if bus.availability == Availability::Draining {
                    true
                } else {
                    let now = self.clock.now_ms();
                    let db = self.readers.get()?;
                    let mut stmt = db
                        .prepare(
                            "SELECT j.queue, MIN(a.created_ms) FROM trips a JOIN passengers j ON j.id = a.ticket_id
                             WHERE a.state = 'queued' GROUP BY j.queue",
                        )
                        .map_err(internal)?;
                    let waiting = stmt
                        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                        .map_err(internal)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(internal)?;
                    waiting.iter().any(|(queue, since)| {
                        queues.get(queue).is_some_and(|lender| {
                            lender.lend_to.iter().any(|b| b == passenger.queue_name())
                                && bus.serves(&queues, queue)
                                && now.saturating_sub(u64::try_from(*since).unwrap_or(0))
                                    >= lender.reclaim_grace_seconds.saturating_mul(1000)
                        })
                    })
                }
            }
            _ => false,
        };
        if wanted_back {
            stops.push(reclaim());
            return Ok(());
        }
        if !finished {
            let resumed = match intent {
                Some("requeue") => Some(requeue(false)),
                Some("reclaim") => Some(reclaim()),
                Some("expire") => Some(expire()),
                Some("stop:timed_out") if state != PassengerState::CancelRequested => {
                    Some(deadline())
                }
                Some("stop:unschedulable") => Some(unschedulable(
                    &never_fits(
                        buses,
                        &self.holding_later(),
                        &passenger.request,
                        &self.config().queues(),
                        passenger.queue_name(),
                        &|w, r| self.bus_lacks(&w.id, r),
                    )
                    .unwrap_or_else(|| "no bus can ever fit this passenger".to_string()),
                )),
                Some("stop:infrastructure_failed") => Some(refused(
                    &seen
                        .as_ref()
                        .and_then(|s| s.message.clone())
                        .unwrap_or_else(|| "the bus refused the task".to_string()),
                )),
                _ => None,
            };
            if let Some(resumed) = resumed {
                stops.push(resumed);
                return Ok(());
            }
        }

        let Some(seen) = seen else {
            return match state {
                PassengerState::Submitted if !record.confirmed && self.queue_expired(passenger) => {
                    let message = "could not be submitted within its queue timeout";
                    let outcome = ended(
                        OutcomeKind::TimedOut,
                        Some(ErrorCode::QueueTimeout),
                        message,
                    );
                    self.finish(trip, PassengerState::TimedOut, message, outcome)
                }
                PassengerState::Submitted if !record.confirmed => {
                    self.create(passenger, passenger.trip.bus_id.as_deref())
                        .await
                }
                PassengerState::OutcomeUnknown if intent == Some(LAUNCH_QUARANTINE) => Ok(()),
                PassengerState::OutcomeUnknown => {
                    lock(&self.observed).gone.push(trip);
                    Ok(())
                }
                _ => {
                    lock(&self.observed).moves.push(Move {
                        trip,
                        next: PassengerState::OutcomeUnknown,
                        reason: Some("the service disappeared".to_string()),
                        bus: None,
                    });
                    Ok(())
                }
            };
        };

        if state == PassengerState::CancelRequested && command_ended {
            return self.collect(passenger, &name, Some(&seen)).await;
        }

        if command_ended
            && !finished
            && matches!(
                state,
                PassengerState::Starting | PassengerState::Running | PassengerState::Collecting
            )
        {
            if state != PassengerState::Collecting {
                let change = Change {
                    reason: Some("the command ended; waiting for its container to stop"),
                    ..Change::default()
                };
                if self.advance(&lock(&self.db), trip, PassengerState::Collecting, change)? {
                    self.touch(passenger.id);
                    return Ok(());
                }
            } else {
                let noticed = store::entered_ms(
                    &*self.readers.get()?,
                    &trip.to_string(),
                    PassengerState::Collecting,
                )?;
                let settle = self
                    .config()
                    .limits
                    .report_settle_seconds
                    .saturating_mul(1000);
                if noticed.is_some_and(|at| self.clock.now_ms().saturating_sub(at) < settle) {
                    return Ok(());
                }
                return self.collect(passenger, &name, Some(&seen)).await;
            }
        }

        if !finished {
            let started = passenger.trip.started_at_ms;
            let grace = self.runner_grace_seconds();
            let ran_out = started.is_some_and(|at| {
                self.clock.now_ms().saturating_sub(at)
                    >= passenger
                        .request
                        .execution_timeout_seconds
                        .saturating_add(grace)
                        .saturating_mul(1000)
            });
            if ran_out {
                let reported = store::report(&*self.readers.get()?, &trip.to_string())?.is_some();
                let line = if reported || self.config().server.bus_url.is_none() {
                    None
                } else {
                    self.signed_report(&name, trip).await.ok().flatten()
                };
                if reported || line.is_some_and(|r| self.runner_report(passenger, &r).is_ok()) {
                    return self.collect(passenger, &name, Some(&seen)).await;
                }
                stops.push(deadline());
                return Ok(());
            }
            if started.is_none()
                && !matches!(seen.task, TaskState::Running)
                && self.queue_expired(passenger)
            {
                stops.push(expire());
                return Ok(());
            }
            if state == PassengerState::Starting
                && report.is_none()
                && seen.task.passenger_state() == PassengerState::Starting
            {
                let since = store::entered_ms(
                    &*self.readers.get()?,
                    &trip.to_string(),
                    PassengerState::Starting,
                )?;
                let limit = self
                    .config()
                    .limits
                    .start_timeout_seconds
                    .saturating_mul(1000);
                if since.is_some_and(|at| self.clock.now_ms().saturating_sub(at) >= limit) {
                    stops.push(requeue(true));
                    return Ok(());
                }
            }
            if matches!(seen.task, TaskState::Pending(_)) {
                if let Some(message) = never_fits(
                    buses,
                    &self.holding_later(),
                    &passenger.request,
                    &self.config().queues(),
                    passenger.queue_name(),
                    &|w, r| self.bus_lacks(&w.id, r),
                ) {
                    stops.push(unschedulable(&message));
                    return Ok(());
                }
            }
        }

        fn why(seen: &Observation) -> Option<String> {
            seen.message.clone().or_else(|| {
                let words = match seen.task {
                    TaskState::Pending(PendingReason::InsufficientResources) => {
                        "waiting for another passenger to free capacity"
                    }
                    TaskState::Pending(PendingReason::NoSuitableBus) => "no eligible bus right now",
                    TaskState::Pending(PendingReason::ImagePull) => "preparing: pulling the image",
                    TaskState::Pending(PendingReason::Other) => {
                        "starting: waiting for the bus to accept the task"
                    }
                    TaskState::Starting => "starting: the bus is preparing the container",
                    TaskState::Rejected => "the bus refused the task",
                    TaskState::Shutdown => "the task was shut down from outside depot",
                    TaskState::Orphaned => "the bus holding the task stopped answering",
                    TaskState::Unknown => "the service has no visible task",
                    _ => return None,
                };
                Some(words.to_string())
            })
        }
        let reason = why(&seen).or_else(|| {
            (!seen.gpus.is_empty()).then(|| format!("running with GPU {}", seen.gpus.join(", ")))
        });
        let change = Change {
            reason: reason.as_deref(),
            bus: seen.bus_id.as_deref(),
            outcome: None,
        };
        match seen.task.passenger_state() {
            PassengerState::Collecting => self.collect(passenger, &name, Some(&seen)).await,
            PassengerState::InfrastructureFailed => {
                stops.push(refused(reason.as_deref().unwrap_or_default()));
                Ok(())
            }
            next => {
                lock(&self.observed).moves.push(Move {
                    trip,
                    next,
                    reason: change.reason.map(str::to_string),
                    bus: change.bus.map(str::to_string),
                });
                Ok(())
            }
        }
    }

    /// Keeps the output, journals the result and only then removes the service. `seen` is `None`
    /// when the engine can no longer say how the task ended and only the runner's report can.
    async fn collect(
        &self,
        passenger: &PassengerStatus,
        name: &str,
        seen: Option<&Observation>,
    ) -> Result<(), DepotError> {
        let trip = passenger.trip.id;
        let id = trip.to_string();
        let cancel_asked = {
            let db = lock(&self.db);
            let asked = store::passenger(&db, passenger.id)?
                .is_some_and(|r| r.passenger.state == PassengerState::CancelRequested);
            let change = Change {
                bus: seen.and_then(|s| s.bus_id.as_deref()),
                ..Change::default()
            };
            self.advance(&db, trip, PassengerState::Collecting, change)?;
            asked
        };
        if self.config().server.bus_url.is_some()
            && store::report(&*self.readers.get()?, &id)?.is_none()
        {
            match self.signed_report(name, trip).await {
                Ok(Some(report)) => {
                    if let Err(e) = self.runner_report(passenger, &report) {
                        tracing::warn!(service = %name, error = %e, "ignoring a report line the journal refused");
                    }
                }
                Ok(None) => {}
                Err(e) if seen.is_some() => return Err(backend_error(e)),
                Err(_) => {}
            }
        }
        let kept = self.keep_output(trip, name).await;
        if seen.is_some() {
            kept?;
        }
        let unknown;
        {
            let mut db = lock(&self.db);
            let tx = db.transaction().map_err(internal)?;
            let (mut state, outcome) = match &self.config().server.bus_url {
                Some(_) => self.reported(&tx, passenger, seen)?,
                None => engine_result(passenger, seen),
            };
            // Only somebody who asked for a stop gets `cancelled`.
            if state == PassengerState::Cancelled {
                if cancel_asked {
                    self.advance(
                        &tx,
                        trip,
                        PassengerState::CancelRequested,
                        Change::default(),
                    )?;
                } else {
                    state = PassengerState::InfrastructureFailed;
                }
            }
            let change = Change {
                outcome: Some(outcome),
                ..Change::default()
            };
            unknown = state == PassengerState::OutcomeUnknown;
            self.advance(&tx, trip, state, change)?;
            tx.commit().map_err(internal)?;
        }
        if !unknown {
            self.drop_unlisted_blobs(&id)?;
        }
        self.touch(passenger.id);
        let bus = seen
            .and_then(|s| s.bus_id.clone())
            .or_else(|| passenger.trip.bus_id.clone());
        if let Err(e) = self.remove(name).await {
            if let Some(bus) = &bus {
                if self.removal_stuck(name) {
                    self.stamp_leftover(passenger.id, &id, name, bus)?;
                }
            }
            return Err(backend_error(e));
        }
        self.clean_after(name, trip, bus.as_deref()).await;
        Ok(())
    }

    fn journalled(&self, seen: &Observation) -> Result<bool, DepotError> {
        self.readers
            .get()?
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM trips WHERE id = ?1 AND ticket_id = ?2)",
                params![
                    seen.labels.get(LABEL_TRIP),
                    seen.labels.get(LABEL_PASSENGER)
                ],
                |r| r.get(0),
            )
            .map_err(internal)
    }

    /// Removes this fleet's services that nothing waits for any more: their trip ended, or was
    /// replaced by a retry somebody asked for. Services the journal does not know are left alone.
    async fn sweep(&self, owned: Vec<Observation>) -> Result<(), DepotError> {
        let mut unlisted: Vec<String> = lock(&self.unremoved)
            .keys()
            .filter(|name| !owned.iter().any(|seen| seen.name == **name))
            .cloned()
            .collect();
        let down = self.unreachable_drivers();
        unlisted.retain(|name| !down.contains_key(&self.service_driver_name(name)));
        for name in unlisted {
            let behind = self.trip_behind(&name)?;
            if behind
                .as_ref()
                .is_none_or(|(_, state, _)| state.is_terminal())
            {
                self.tidy(&name, behind.map(|(passenger, _, trip)| (passenger, trip)))
                    .await?;
            }
        }
        for seen in owned {
            let (Some(passenger), Some(trip)) = (
                seen.labels.get(LABEL_PASSENGER),
                seen.labels.get(LABEL_TRIP),
            ) else {
                continue;
            };
            let Ok(passenger) = passenger.parse::<TicketId>() else {
                continue;
            };
            let record = store::passenger(&*self.readers.get()?, passenger)?;
            let Some(record) = record.filter(|_| self.journalled(&seen).unwrap_or(false)) else {
                tracing::warn!(service = %seen.name, "a service this journal does not know; left alone");
                continue;
            };
            let current = record.passenger.trip.id.to_string() == *trip;
            if !current || record.passenger.state.is_terminal() {
                // One that will not go is tried again next pass; it must not hold up the queue.
                self.tidy(&seen.name, Some((passenger, trip.clone())))
                    .await?;
            }
        }
        Ok(())
    }

    fn trip_behind(
        &self,
        service: &str,
    ) -> Result<Option<(TicketId, PassengerState, String)>, DepotError> {
        let prefix = format!("depot-{}-", self.config().fleet.name);
        let Some((passenger, number)) = service
            .strip_prefix(&prefix)
            .and_then(|rest| rest.rsplit_once("-a"))
            .and_then(|(passenger, number)| {
                Some((
                    passenger.parse::<TicketId>().ok()?,
                    number.parse::<u32>().ok()?,
                ))
            })
        else {
            return Ok(None);
        };
        let found: Option<(String, String)> = self
            .readers
            .get()?
            .query_row(
                "SELECT state, id FROM trips WHERE ticket_id = ?1 AND number = ?2",
                params![passenger.to_string(), number],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((state, trip)) = found else {
            return Ok(None);
        };
        Ok(Some((passenger, state.parse()?, trip)))
    }

    async fn tidy(&self, name: &str, trip: Option<(TicketId, String)>) -> Result<(), DepotError> {
        match self.remove(name).await {
            Ok(()) => {
                self.settled(name);
                if let Some((passenger, trip)) = trip {
                    let stamped: bool = self
                        .readers
                        .get()?
                        .query_row(
                            "SELECT instr(COALESCE(reason, ''), ?2) > 0 FROM trips WHERE id = ?1",
                            params![trip, removal::STAMP],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(internal)?
                        .unwrap_or(false);
                    if stamped && store::clear_leftover(&lock(&self.db), &trip)? {
                        self.touch(passenger);
                    }
                }
            }
            Err(e) => {
                let pending = self.removal_pending(name);
                if let Some((passenger, trip)) = trip.filter(|_| self.removal_stuck(name)) {
                    if let Some(bus) = trip.parse().ok().and_then(|id| self.bus_of(id)) {
                        self.stamp_leftover(passenger, &trip, name, &bus)?;
                    }
                }
                if self.news(name, &format!("{pending} {}", e.message)) {
                    if pending {
                        tracing::debug!(service = %name, error = %e, "a finished service is still being removed");
                    } else {
                        tracing::warn!(service = %name, error = %e, "could not remove a finished service");
                    }
                }
            }
        }
        Ok(())
    }

    async fn dispatch(&self, buses: &[BusInfo]) -> Result<(), DepotError> {
        struct Bus {
            id: String,
            name: String,
            info: BusInfo,
            exclusive: Vec<String>,
            gpus: u32,
            gpus_free: u32,
            gpu_fault: Option<String>,
            platform: Platform,
            total: ResourceRequest,
            free: ResourceRequest,
            held: Vec<(ResourceRequest, u64)>,
            disk_free: Option<u64>,
            load: Option<BusLoad>,
            barrier: Option<(u64, ResourceRequest)>,
            disk_key: String,
            disk_slots: Option<u32>,
            disk_group: Option<String>,
            awaiting_reading: bool,
            passengers: u32,
            mem_available: Option<u64>,
            gaps: u64,
        }
        const DISK_SETTLE_MS: u64 = 10_000;
        const HEADROOM_HOLD_MS: u64 = 600_000;
        let plus = |a: ResourceRequest, b: ResourceRequest| ResourceRequest {
            nano_cpus: a.nano_cpus.saturating_add(b.nano_cpus),
            memory_bytes: a.memory_bytes.saturating_add(b.memory_bytes),
        };
        let minus = |a: ResourceRequest, b: ResourceRequest| ResourceRequest {
            nano_cpus: a.nano_cpus.saturating_sub(b.nano_cpus),
            memory_bytes: a.memory_bytes.saturating_sub(b.memory_bytes),
        };
        let (mut queued, placed) = {
            let db = self.readers.get()?;
            let outstanding: Vec<PassengerState> = PassengerState::ALL
                .into_iter()
                .filter(|s| s.is_outstanding())
                .collect();
            (
                store::in_states(&db, &[PassengerState::Queued])?,
                store::in_states(&db, &outstanding)?,
            )
        };
        if queued.is_empty() {
            return Ok(());
        }
        if let Some(why) = self.degraded() {
            tracing::debug!("{why}");
            return Ok(());
        }
        queued.retain(|r| !self.queue_expired(&r.passenger));
        let destroying = store::destroying_keys(&*self.readers.get()?)?;
        queued.retain(|r| {
            r.passenger.request.cache_key.as_ref().is_none_or(|key| {
                !destroying.iter().any(|(principal, platform, k, _)| {
                    *principal == r.passenger.principal
                        && r.passenger
                            .request
                            .arches()
                            .iter()
                            .any(|a| platform == a.as_str())
                        && k == key
                })
            })
        });
        self.release_backed_off(&mut queued)?;
        if queued.is_empty() {
            return Ok(());
        }
        let queues = self.config().queues();
        queued.sort_by_key(|r| {
            (
                Reverse(
                    queues
                        .get(r.passenger.queue_name())
                        .map_or(Queue::default().priority, |q| q.priority),
                ),
                Reverse(r.passenger.request.priority),
            )
        });
        let mut running: HashMap<String, u32> = HashMap::new();
        let mut running_on: HashMap<(String, String), u32> = HashMap::new();
        for Record { passenger, .. } in &placed {
            *running
                .entry(passenger.queue_name().to_string())
                .or_insert(0) += 1;
            if let Some(bus) = &passenger.trip.bus_id {
                *running_on
                    .entry((passenger.queue_name().to_string(), bus.clone()))
                    .or_insert(0) += 1;
            }
        }
        let now = self.clock.now_ms();
        let queued_queues: HashSet<String> = queued
            .iter()
            .map(|r| r.passenger.queue_name().to_string())
            .collect();
        let mut borrowers: HashMap<String, u32> = HashMap::new();
        for Record { passenger, .. } in &placed {
            let on = passenger
                .trip
                .bus_id
                .as_deref()
                .and_then(|id| buses.iter().find(|w| w.id == id));
            if let Some(bus) = on.filter(|w| !w.serves(&queues, passenger.queue_name())) {
                *borrowers.entry(bus.id.clone()).or_insert(0) += 1;
            }
        }
        let mut clear_at: HashMap<String, u64> = HashMap::new();
        if queues.values().any(|q| !q.lend_to.is_empty()) {
            let widest = queues.values().map(|q| q.settle_seconds).max().unwrap_or(0);
            let left = {
                let db = self.readers.get()?;
                let mut stmt = db
                    .prepare(
                        "SELECT a.bus_id, j.queue, MAX(a.finished_ms) FROM trips a JOIN passengers j ON j.id = a.ticket_id
                         WHERE a.finished_ms >= ?1 AND a.bus_id IS NOT NULL GROUP BY a.bus_id, j.queue",
                    )
                    .map_err(internal)?;
                let found = stmt
                    .query_map(
                        [int(now.saturating_sub(widest.saturating_mul(1000)))],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                            ))
                        },
                    )
                    .map_err(internal)?
                    .collect::<Result<Vec<_>, _>>();
                found.map_err(internal)?
            };
            for (bus_id, queue, finished) in left {
                let lender = buses
                    .iter()
                    .find(|w| w.id == bus_id)
                    .and_then(|bus| lender_of(&queues, bus, &queue));
                if let Some((_, lender)) = lender {
                    let until = u64::try_from(finished)
                        .unwrap_or(0)
                        .saturating_add(lender.settle_seconds.saturating_mul(1000));
                    let at = clear_at.entry(bus_id).or_insert(0);
                    *at = (*at).max(until);
                }
            }
        }
        let mut lent: Vec<(TicketId, String, String)> = Vec::new();
        let grace = self.runner_grace_seconds();
        let ends = |passenger: &PassengerStatus| {
            let limit = passenger
                .request
                .execution_timeout_seconds
                .saturating_add(grace);
            passenger
                .trip
                .started_at_ms
                .unwrap_or(now)
                .saturating_add(limit.saturating_mul(1000))
        };
        let held_back: Vec<String> = buses
            .iter()
            .filter(|w| w.eligible)
            .filter_map(|w| {
                self.pressure_held(
                    w.load.as_ref(),
                    w.hardware.as_ref().and_then(Hardware::threads),
                )
                .map(|why| match why.strip_prefix("waits for disk") {
                    Some(rest) => format!("waits for disk on {}{rest}", w.hostname),
                    None => format!("{} {why}", w.hostname),
                })
            })
            .collect();
        let down = self.unreachable_drivers();
        let held_back: Vec<String> = held_back
            .into_iter()
            .chain(
                down.iter()
                    .map(|(driver, why)| format!("driver {driver} is unreachable: {why}")),
            )
            .collect();
        let mut heavy_used = self.heavy_in_use(&placed, buses);
        let mut slots: Vec<Bus> = buses
            .iter()
            .filter(|w| {
                w.eligible
                    && w.availability == Availability::Ready
                    && self
                        .pressure_held(
                            w.load.as_ref(),
                            w.hardware.as_ref().and_then(Hardware::threads),
                        )
                        .is_none()
            })
            .filter(|w| {
                lock(&self.cooling)
                    .get(&w.id)
                    .is_none_or(|until| *until <= now)
            })
            .map(|w| {
                let here: Vec<&PassengerStatus> = placed
                    .iter()
                    .map(|r| &r.passenger)
                    .filter(|passenger| passenger.trip.bus_id.as_deref() == Some(w.id.as_str()))
                    .collect();
                let held: Vec<(ResourceRequest, u64)> = here
                    .iter()
                    .map(|passenger| (passenger.request.seat_reservation(), ends(passenger)))
                    .collect();
                let journalled = held
                    .iter()
                    .fold(ResourceRequest::default(), |sum, (r, _)| plus(sum, *r));
                let seen_by_swarm = here
                    .iter()
                    .filter(|passenger| {
                        matches!(
                            passenger.state,
                            PassengerState::Starting | PassengerState::Running
                        )
                    })
                    .fold(ResourceRequest::default(), |sum, passenger| {
                        plus(sum, passenger.request.seat_reservation())
                    });
                let outside = minus(w.reserved.unwrap_or_default(), seen_by_swarm);
                let (disk_key, disk_slots, disk_group) = self.disk_seat(w);
                let awaiting_reading = w.load.is_some()
                    && lock(&self.disk_placed).get(&w.id).is_some_and(|placed_at| {
                        lock(&self.loads)
                            .get(&w.id)
                            .is_some_and(|(_, at)| *at <= placed_at.saturating_add(DISK_SETTLE_MS))
                    });
                Bus {
                    passengers: here.len() as u32,
                    mem_available: self.memory_available(&w.id),
                    gaps: here
                        .iter()
                        .map(|passenger| busfactory_depot_core::headroom::gap(&passenger.request))
                        .sum(),
                    disk_key,
                    disk_slots,
                    disk_group,
                    awaiting_reading,
                    id: w.id.clone(),
                    name: w.hostname.clone(),
                    info: w.clone(),
                    exclusive: w.exclusive.clone(),
                    gpus: w.gpus.total,
                    gpus_free: if w.gpus.unhealthy.is_some() {
                        0
                    } else {
                        w.gpus.total.saturating_sub(
                            here.iter()
                                .map(|passenger| passenger.request.gpus)
                                .sum::<u32>(),
                        )
                    },
                    gpu_fault: w.gpus.unhealthy.clone(),
                    platform: w.platform,
                    total: w.total,
                    free: minus(minus(w.total, journalled), outside),
                    held,
                    disk_free: w
                        .disk
                        .and_then(|d| d.budget.map(|b| b.saturating_sub(d.reserved))),
                    load: w.load,
                    barrier: None,
                }
            })
            .collect();
        let ceiling = self.config().fleet.max_outstanding_services as usize;
        let unreported_max_passengers = self.config().fleet.unreported_max_passengers;
        let unreported_wait = |n: &Bus| {
            unreported_wait_words(
                &n.name,
                n.load.is_none(),
                n.passengers,
                unreported_max_passengers,
            )
        };
        let mut outstanding = placed.len();
        let mut waiting = 0;
        let mut barrier_open = true;
        let keys_of = |passenger: &PassengerStatus| -> Vec<(String, &'static str, String)> {
            passenger
                .request
                .cache_key
                .iter()
                .flat_map(|key| {
                    passenger
                        .request
                        .arches()
                        .into_iter()
                        .map(|arch| (passenger.principal.clone(), arch.as_str(), key.clone()))
                })
                .collect()
        };
        let mut key_holder: HashMap<_, TicketId> = placed
            .iter()
            .flat_map(|r| {
                keys_of(&r.passenger)
                    .into_iter()
                    .map(|key| (key, r.passenger.id))
            })
            .collect();
        let mut waits: Vec<(TripId, String)> = Vec::new();
        let mut places: Vec<(PassengerStatus, String)> = Vec::new();
        let mut tally = if queued
            .iter()
            .any(|r| !r.passenger.request.alternatives.is_empty())
        {
            arch_share::Tally::read(
                &*self.readers.get()?,
                &self.config().fleet.arch_share,
                now.saturating_sub(arch_share::WINDOW_MS),
            )?
        } else {
            arch_share::Tally::default()
        };
        let mut made_whole: Vec<TicketId> = Vec::new();
        for Record { mut passenger, .. } in queued {
            let (not_before, avoid): (Option<i64>, Option<String>) = self
                .readers
                .get()?
                .query_row(
                    "SELECT not_before_ms, avoid_bus FROM trips WHERE id = ?1",
                    [passenger.trip.id.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(internal)?;
            if not_before.is_some_and(|until| until > int(now)) {
                for key in keys_of(&passenger) {
                    key_holder.entry(key).or_insert(passenger.id);
                }
                continue;
            }
            if let Some((driver, why)) = passenger.request.requires.iter().find_map(|label| {
                let driver = label.strip_prefix(DRIVER_LABEL)?;
                Some((driver, down.get(driver)?))
            }) {
                let reason = format!("waits for driver {driver}, which is unreachable ({why})");
                if steady_reason(passenger.reason.as_deref().unwrap_or_default())
                    != steady_reason(&reason)
                {
                    waits.push((passenger.trip.id, reason));
                }
                continue;
            }
            let queue_name = passenger.queue_name().to_string();
            let queue = queues.get(&queue_name).cloned().unwrap_or_default();
            if let Some(message) = never_fits(
                buses,
                &self.holding_later(),
                &passenger.request,
                &queues,
                &queue_name,
                &|w, r| self.bus_lacks(&w.id, r),
            ) {
                let outcome = ended(
                    OutcomeKind::Unschedulable,
                    Some(ErrorCode::Unschedulable),
                    &message,
                );
                self.finish(
                    passenger.trip.id,
                    PassengerState::Unschedulable,
                    &message,
                    outcome,
                )?;
                continue;
            }
            if queue.max_running > 0
                && running.get(&queue_name).copied().unwrap_or(0) >= queue.max_running
            {
                for key in keys_of(&passenger) {
                    key_holder.entry(key).or_insert(passenger.id);
                }
                let reason = format!(
                    "queue {queue_name} is at its limit of {} running",
                    queue.max_running
                );
                if steady_reason(passenger.reason.as_deref().unwrap_or_default())
                    != steady_reason(&reason)
                {
                    waits.push((passenger.trip.id, reason));
                }
                continue;
            }
            if let Some((holder, key)) = keys_of(&passenger)
                .into_iter()
                .find_map(|key| key_holder.get(&key).map(|holder| (*holder, key.2)))
            {
                let reason = format!(
                    "waits for passenger {holder} on cache key {key}; submit without the key to run now"
                );
                if steady_reason(passenger.reason.as_deref().unwrap_or_default())
                    != steady_reason(&reason)
                {
                    waits.push((passenger.trip.id, reason));
                }
                continue;
            }
            let want = passenger.request.seat_reservation();
            let arches = passenger.request.arches();
            let asked = asked_labels(&queues, &queue_name, &passenger.request.requires);
            let requires = &asked;
            let serving: Vec<&str> = buses
                .iter()
                .filter(|w| w.serves(&queues, &queue_name))
                .map(|w| w.id.as_str())
                .collect();
            let gpus = passenger.request.gpus;
            let carries = |n: &Bus| {
                serving.contains(&n.id.as_str())
                    && requires.iter().all(|r| n.info.carries(r))
                    && n.exclusive.iter().all(|e| requires.contains(e))
                    && self.bus_lacks(&n.id, &passenger.request).is_none()
            };
            let lenders: Vec<(&str, &str)> = buses
                .iter()
                .filter_map(|w| {
                    lender_of(&queues, w, &queue_name).map(|(lender, _)| (w.id.as_str(), lender))
                })
                .filter(|(_, lender)| {
                    !queued_queues.contains(*lender)
                        && running.get(*lender).copied().unwrap_or(0) == 0
                })
                .collect();
            let lendable = |n: &Bus| {
                lenders.iter().any(|(id, _)| *id == n.id)
                    && requires.iter().all(|r| n.info.carries(r))
                    && self.bus_lacks(&n.id, &passenger.request).is_none()
            };
            let clearing = |n: &Bus| -> Option<String> {
                if !serving.contains(&n.id.as_str()) {
                    return None;
                }
                let held = borrowers.get(&n.id).copied().unwrap_or(0);
                let settling = clear_at.get(&n.id).copied().filter(|until| *until > now);
                if held == 0 && settling.is_none() {
                    return None;
                }
                let left_ms = if held > 0 {
                    (passenger
                        .trip
                        .created_at_ms
                        .saturating_add(queue.reclaim_grace_seconds.saturating_mul(1000)))
                    .saturating_sub(now)
                    .saturating_add(queue.settle_seconds.saturating_mul(1000))
                } else {
                    settling.map_or(0, |until| until.saturating_sub(now))
                };
                let seconds = left_ms.div_ceil(1000);
                Some(if held > 0 {
                    format!(
                        "waits for {} to clear ({held} borrowed passenger{}, at most {seconds} s)",
                        n.name,
                        if held == 1 { "" } else { "s" }
                    )
                } else {
                    format!(
                        "waits for {} to clear (settling after a borrowed passenger, at most {seconds} s)",
                        n.name
                    )
                })
            };
            let on_bus = |n: &Bus| {
                running_on
                    .get(&(queue_name.clone(), n.id.clone()))
                    .copied()
                    .unwrap_or(0)
            };
            let bus_full =
                |n: &Bus| queue.max_running_per_bus > 0 && on_bus(n) >= queue.max_running_per_bus;
            let ends_at = ends(&passenger);
            let disk = passenger.request.disk_bytes;
            let disk_short = |n: &Bus| disk.zip(n.disk_free).filter(|(d, free)| d > free);
            let heavy = self.is_heavy(&passenger.request);
            let disk_wait = |n: &Bus| -> Option<String> {
                if !heavy {
                    return None;
                }
                let used = heavy_used.get(&n.disk_key).copied().unwrap_or(0);
                match n.disk_slots {
                    Some(slots) if used >= slots => Some(disk_wait_words(
                        &n.name,
                        used,
                        slots,
                        n.disk_group.as_deref(),
                    )),
                    _ if n.awaiting_reading => Some(format!(
                        "waits for disk on {} (no load reading since its last heavy passenger started)",
                        n.name
                    )),
                    _ => self.io_spacing(&n.id, &n.name, n.load.as_ref(), now),
                }
            };
            let gap = busfactory_depot_core::headroom::gap(&passenger.request);
            let whole = passenger.request.resources;
            let held_too_long =
                gap > 0 && now.saturating_sub(passenger.created_at_ms) >= HEADROOM_HOLD_MS;
            let overcommit_wait = |n: &Bus, gap: u64| -> Option<String> {
                if gap == 0 {
                    return None;
                }
                busfactory_depot_core::headroom::wait(
                    &n.name,
                    self.bus_backoff_until(&n.id),
                    n.mem_available,
                    n.gaps,
                    gap,
                )
            };
            let mut holders = Vec::new();
            for (principal, arch, key) in keys_of(&passenger) {
                holders.extend(store::cache_holder(
                    &*self.readers.get()?,
                    &principal,
                    arch,
                    &key,
                )?);
            }
            holders.retain(|holder| avoid.as_deref() != Some(holder.as_str()));
            holders.retain(|holder| {
                slots.iter().find(|n| n.id == *holder).is_none_or(|n| {
                    arches.contains(&n.platform.arch)
                        && carries(n)
                        && gpus <= n.gpus
                        && want.fits(&n.total)
                })
            });
            let preferred = tally
                .preferred(&self.config().fleet.arch_share)
                .filter(|_| !passenger.request.alternatives.is_empty());
            let pick = |want: ResourceRequest, gap: u64, capped: bool, borrowing: bool| {
                slots
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| outstanding < ceiling && arches.contains(&n.platform.arch))
                    .filter(|(_, n)| {
                        if borrowing {
                            lendable(n)
                        } else {
                            carries(n) && clearing(n).is_none()
                        }
                    })
                    .filter(|(_, n)| gpus <= n.gpus_free)
                    .filter(|(_, n)| !(capped && bus_full(n)))
                    .filter(|(_, n)| want.fits(&n.free))
                    .filter(|(_, n)| disk_short(n).is_none())
                    .filter(|(_, n)| disk_wait(n).is_none())
                    .filter(|(_, n)| unreported_wait(n).is_none())
                    .filter(|(_, n)| overcommit_wait(n, gap).is_none())
                    .filter(|(_, n)| {
                        n.barrier
                            .is_none_or(|(shadow, spare)| ends_at <= shadow || want.fits(&spare))
                    })
                    .min_by_key(|(_, n)| {
                        (
                            avoid.as_deref() == Some(n.id.as_str()),
                            !holders.contains(&n.id),
                            preferred.is_some_and(|arch| n.platform.arch != arch),
                            Reverse(
                                placement_score(
                                    &self.config().fleet,
                                    n.total,
                                    minus(n.free, want),
                                    n.load,
                                )
                                .total_permille,
                            ),
                        )
                    })
                    .map(|(i, _)| i)
            };
            let overcommitted =
                pick(want, gap, true, false).or_else(|| pick(want, gap, true, true));
            let at_full_limit = overcommitted.is_none() && held_too_long;
            let chosen = if at_full_limit {
                pick(whole, 0, true, false).or_else(|| pick(whole, 0, true, true))
            } else {
                overcommitted
            };
            let holder_waited_for = holders
                .iter()
                .find(|h| slots.iter().any(|n| n.id == **h))
                .filter(|_| {
                    let young = now.saturating_sub(passenger.created_at_ms)
                        < self.config().cache.affinity_wait_seconds * 1000;
                    young && chosen.is_some_and(|i| !holders.contains(&slots[i].id))
                });
            let chosen = chosen.filter(|_| holder_waited_for.is_none());
            let Some(i) = chosen else {
                for key in keys_of(&passenger) {
                    key_holder.entry(key).or_insert(passenger.id);
                }
                let held_by_cap = queue.max_running_per_bus > 0
                    && (pick(want, gap, false, false).is_some()
                        || held_too_long && pick(whole, 0, false, false).is_some());
                if barrier_open && !held_by_cap {
                    barrier_open = false;
                    let shadows: Vec<Option<(u64, ResourceRequest)>> = slots
                        .iter()
                        .map(|n| {
                            if !arches.contains(&n.platform.arch)
                                || !carries(n)
                                || gpus > n.gpus
                                || !want.fits(&n.total)
                            {
                                return None;
                            }
                            let want = if held_too_long && whole.fits(&n.total) {
                                whole
                            } else {
                                want
                            };
                            let mut held = n.held.clone();
                            held.sort_by_key(|(_, end)| *end);
                            let mut free = n.free;
                            held.into_iter().find_map(|(r, end)| {
                                free = plus(free, r);
                                want.fits(&free).then(|| (end, minus(free, want)))
                            })
                        })
                        .collect();
                    let soonest = shadows
                        .iter()
                        .enumerate()
                        .filter_map(|(i, s)| s.map(|s| (i, s)))
                        .min_by_key(|(_, (end, _))| *end);
                    if let Some((i, barrier)) = soonest {
                        slots[i].barrier = Some(barrier);
                    }
                }
                waiting += 1;
                let mut reason =
                    format!("number {waiting} in the queue, waiting for room on a bus");
                for n in slots.iter().filter(|n| arches.contains(&n.platform.arch)) {
                    let missing: Vec<&str> = requires
                        .iter()
                        .filter(|r| !n.info.carries(r))
                        .map(String::as_str)
                        .collect();
                    let kept_for: Vec<&str> = n
                        .exclusive
                        .iter()
                        .filter(|e| !requires.contains(e))
                        .map(String::as_str)
                        .collect();
                    let incapable = self.bus_lacks(&n.id, &passenger.request);
                    let outside = kept_for.is_empty() && !serving.contains(&n.id.as_str());
                    if outside {
                        reason.push_str(&format!("; {} is not in queue {queue_name}", n.name));
                    }
                    if let Some(capability) = incapable {
                        reason.push_str(&format!("; {} lacks the {capability} capability", n.name));
                    }
                    if !missing.is_empty() {
                        reason.push_str(&format!("; {} lacks {}", n.name, missing.join(", ")));
                    }
                    if !kept_for.is_empty() {
                        reason.push_str(&format!(
                            "; {} takes only passengers that require {}",
                            n.name,
                            kept_for.join(", ")
                        ));
                    }
                    if incapable.is_some() || !missing.is_empty() || !kept_for.is_empty() || outside
                    {
                        continue;
                    }
                    if let Some(wait) = clearing(n) {
                        reason.push_str(&format!("; {wait}"));
                        continue;
                    }
                    if bus_full(n) {
                        let cap = queue.max_running_per_bus;
                        let at_a_time = if cap == 1 {
                            format!("one {queue_name} passenger")
                        } else {
                            format!("{cap} {queue_name} passengers")
                        };
                        reason.push_str(&format!(
                            "; {at_a_time} at a time on {} ({}/{cap})",
                            n.name,
                            on_bus(n)
                        ));
                        continue;
                    }
                    let mut short = Vec::new();
                    if want.nano_cpus > n.free.nano_cpus {
                        short.push(format!(
                            "cpu (wants {}, free {})",
                            format_cpu(want.nano_cpus),
                            format_cpu(n.free.nano_cpus)
                        ));
                    }
                    if want.memory_bytes > n.free.memory_bytes {
                        short.push(format!(
                            "memory (wants {}, free {})",
                            format_memory(want.memory_bytes),
                            format_memory(n.free.memory_bytes)
                        ));
                    }
                    if let Some((wanted, free)) = disk_short(n) {
                        short.push(format!(
                            "disk (wants {}, budget left {})",
                            format_size(wanted),
                            format_size(free)
                        ));
                    }
                    if !short.is_empty() {
                        reason.push_str(&format!("; {}: {}", n.name, short.join(", ")));
                    }
                    if !passenger.request.alternatives.is_empty() && !want.fits(&n.total) {
                        reason.push_str(&format!(
                            "; {} can never hold it (it has {} cpu and {} in total)",
                            n.name,
                            format_cpu(n.total.nano_cpus),
                            format_memory(n.total.memory_bytes)
                        ));
                    }
                    if let Some(wait) = disk_wait(n) {
                        reason.push_str(&format!("; {wait}"));
                    }
                    if let Some(wait) = unreported_wait(n) {
                        reason.push_str(&format!("; {wait}"));
                    }
                    if let Some(wait) = overcommit_wait(n, gap) {
                        reason.push_str(&format!("; {wait}"));
                    }
                    if let (true, Some(fault)) = (gpus > 0, &n.gpu_fault) {
                        reason.push_str(&format!("; {} gpu probe failed: {fault}", n.name));
                    } else if gpus > n.gpus_free && n.gpus > 0 {
                        reason.push_str(&format!(
                            "; {} has {} of {} GPUs free",
                            n.name, n.gpus_free, n.gpus
                        ));
                    }
                }
                for n in buses.iter().filter(|n| {
                    n.eligible
                        && n.availability == Availability::Draining
                        && arches.contains(&n.platform.arch)
                        && n.serves(&queues, &queue_name)
                        && requires.iter().all(|r| n.carries(r))
                }) {
                    if let Some(why) = self.floor_hold(n) {
                        reason.push_str(&format!("; waits for disk on {} ({why})", n.hostname));
                    }
                }
                if let Some(holder) = holder_waited_for {
                    reason.push_str(&format!(
                        "; waits up to {}s for {holder}, which holds the cache volume of key {}",
                        self.config().cache.affinity_wait_seconds,
                        passenger.request.cache_key.as_deref().unwrap_or_default()
                    ));
                }
                if !held_back.is_empty() {
                    reason.push_str(&format!(" (held back: {})", held_back.join(", ")));
                }
                for (name, why) in out_buses_holding(
                    buses,
                    &self.holding_later(),
                    &passenger.request,
                    &queues,
                    &queue_name,
                ) {
                    reason.push_str(&format!("; waits for {name} ({why})"));
                }
                if steady_reason(passenger.reason.as_deref().unwrap_or_default())
                    != steady_reason(&reason)
                {
                    waits.push((passenger.trip.id, reason));
                }
                continue;
            };
            let (want, gap) = if at_full_limit {
                (whole, 0)
            } else {
                (want, gap)
            };
            if at_full_limit {
                tracing::info!(passenger = %passenger.id, "held for memory headroom too long, placed at its full limit");
                passenger.request.reserve_memory_bytes = None;
                made_whole.push(passenger.id);
            }
            if let Some((_, lender)) = lenders.iter().find(|(id, _)| *id == slots[i].id) {
                lent.push((passenger.id, slots[i].id.clone(), (*lender).to_string()));
            }
            let bus = &mut slots[i];
            bus.free = minus(bus.free, want);
            bus.disk_free = bus.disk_free.map(|f| f.saturating_sub(disk.unwrap_or(0)));
            bus.gpus_free = bus.gpus_free.saturating_sub(gpus);
            bus.passengers += 1;
            *running.entry(queue_name.clone()).or_insert(0) += 1;
            *running_on
                .entry((queue_name.clone(), bus.id.clone()))
                .or_insert(0) += 1;
            bus.gaps = bus.gaps.saturating_add(gap);
            if heavy {
                *heavy_used.entry(bus.disk_key.clone()).or_insert(0) += 1;
                bus.awaiting_reading = bus.load.is_some();
                lock(&self.disk_placed).insert(bus.id.clone(), now);
            }
            if let Some((shadow, spare)) = &mut bus.barrier {
                if ends_at > *shadow {
                    *spare = minus(*spare, want);
                }
            }
            bus.held.push((want, ends_at));
            outstanding += 1;
            for key in keys_of(&passenger) {
                key_holder.insert(key, passenger.id);
            }
            let chosen_alternative = passenger
                .request
                .alternatives
                .iter()
                .find(|a| a.platform == bus.platform)
                .cloned();
            if let Some(alternative) = chosen_alternative {
                passenger.request.image = alternative.image;
                passenger.request.platform = alternative.platform;
                tally.note(bus.platform.arch);
            }
            places.push((passenger, bus.id.clone()));
        }
        let moved = self.journal_dispatch(&waits, &places, &made_whole)?;
        for ((passenger, _), moved) in places.iter().zip(&moved) {
            let ride = lent.iter().find(|(id, _, _)| *id == passenger.id);
            if let (true, Some((_, bus, lender))) = (*moved, ride) {
                self.audit(
                    "coordinator",
                    "queue_lend",
                    bus,
                    serde_json::json!({
                        "passenger": passenger.id.to_string(),
                        "bus": bus,
                        "queue": passenger.queue_name(),
                        "lender": lender,
                    }),
                );
            }
        }
        let mut failed = None;
        let mut prepared = Vec::new();
        for ((passenger, bus), moved) in places.iter().zip(moved) {
            if !moved {
                continue;
            }
            match self.prepare(passenger, Some(bus)).await {
                Ok(Some((spec, note))) => prepared.push((passenger, spec, note)),
                Ok(None) => {}
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        let notes: Vec<CacheNote> = prepared
            .iter()
            .filter_map(|(_, _, note)| note.clone())
            .collect();
        self.journal_cache_notes(&notes)?;
        let mut created = Vec::new();
        for (passenger, spec, _) in &prepared {
            match self.launch(passenger, spec).await {
                Ok(true) => created.push(passenger.trip.id),
                Ok(false) => {}
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        if let Err(e) = self.confirm_all(&created) {
            failed.get_or_insert(e);
        }
        failed.map_or(Ok(()), Err)
    }

    fn journal_dispatch(
        &self,
        waits: &[(TripId, String)],
        places: &[(PassengerStatus, String)],
        made_whole: &[TicketId],
    ) -> Result<Vec<bool>, DepotError> {
        if waits.is_empty() && places.is_empty() {
            return Ok(Vec::new());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        let _held = TouchHold::hold(self);
        for (trip, reason) in waits {
            let change = Change {
                reason: Some(reason),
                ..Change::default()
            };
            self.advance(&tx, *trip, PassengerState::Queued, change)?;
        }
        let mut moved = Vec::with_capacity(places.len());
        for (passenger, bus) in places {
            if made_whole.contains(&passenger.id) {
                store::set_request(&tx, passenger.id, &passenger.request)?;
            }
            let change = Change {
                bus: Some(bus),
                ..Change::default()
            };
            let advanced =
                self.advance(&tx, passenger.trip.id, PassengerState::Submitted, change)?;
            if advanced && !passenger.request.alternatives.is_empty() {
                store::set_request(&tx, passenger.id, &passenger.request)?;
            }
            moved.push(advanced);
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(moved)
    }

    fn runner_grace_seconds(&self) -> u64 {
        match self.config().server.bus_url {
            Some(_) => self.config().limits.report_retry_seconds,
            None => 0,
        }
    }

    pub(crate) fn cache_plan(
        &self,
        passenger: &PassengerStatus,
    ) -> (Vec<CacheMount>, BTreeMap<String, String>) {
        let caches = passenger
            .request
            .profile
            .as_deref()
            .and_then(|name| self.config().profile(name).ok())
            .map(|profile| profile.caches)
            .unwrap_or_default();
        busfactory_depot_core::cache::plan(&self.config().fleet.name, &passenger.principal, &caches)
    }

    async fn work_volume_options(&self, bus: &str) -> Option<Option<BTreeMap<String, String>>> {
        let buses = self.live_buses(Some(bus)).await.ok()?;
        let hostname = buses
            .iter()
            .find(|w| w.id == bus)
            .map_or(bus, |w| w.hostname.as_str());
        let config = self.config();
        let cleanable = config.fleet.bus_engines.contains_key(hostname)
            || lock(&self.janitor)
                .as_ref()
                .is_some_and(|janitor| janitor.buses.contains_key(hostname));
        if !cleanable {
            return None;
        }
        let declared = [hostname, bus]
            .into_iter()
            .find_map(|name| config.buses.get(name));
        Some(declared.and_then(|declared| declared.work_volume.clone()))
    }

    async fn create(
        &self,
        passenger: &PassengerStatus,
        bus: Option<&str>,
    ) -> Result<(), DepotError> {
        let Some((spec, note)) = self.prepare(passenger, bus).await? else {
            return Ok(());
        };
        self.journal_cache_notes(note.as_slice())?;
        if self.launch(passenger, &spec).await? {
            self.confirm(passenger.trip.id)?;
        }
        Ok(())
    }

    fn refuse(&self, trip: TripId, message: String, code: ErrorCode) -> Result<(), DepotError> {
        let outcome = ended(OutcomeKind::InfrastructureFailed, Some(code), &message);
        self.finish(
            trip,
            PassengerState::InfrastructureFailed,
            &message,
            outcome,
        )
    }

    async fn prepare(
        &self,
        passenger: &PassengerStatus,
        bus: Option<&str>,
    ) -> Result<Option<(Launch, Option<CacheNote>)>, DepotError> {
        let trip = passenger.trip.id;
        let request = &passenger.request;
        let placed = PassengerRequest {
            alternatives: Vec::new(),
            queue: None,
            ..request.clone()
        };
        let image = match self.config().admit(&placed) {
            Ok(image) => image.reference.clone(),
            Err(e) => {
                self.refuse(trip, e.message, e.code)?;
                return Ok(None);
            }
        };
        let mut note = None;
        let (caches, cache_env) = self.cache_plan(passenger);
        let mut spec = Launch {
            fleet: self.config().fleet.name.clone(),
            ticket_id: passenger.id,
            trip_id: trip,
            trip_number: passenger.trip.number,
            image,
            command: request.argv.clone(),
            env: request.env.clone().into_iter().chain(cache_env).collect(),
            resources: request.resources,
            reserve_memory_bytes: request.reserve_memory_bytes,
            pids_limit: request.pids_limit,
            platform: request.platform,
            bus: bus.map(str::to_string),
            secrets: Vec::new(),
            gpus: request.gpus,
            caches,
            binds: Vec::new(),
            manifest: None,
            blobs: None,
            deadline_ms: None,
            sidecars: false,
            nested_engine: false,
            quiet_host: false,
        };
        if let Some(url) = &self.config().server.bus_url {
            self.for_runner(&mut spec, url);
            if let Some(options) = match bus {
                Some(id) => self.work_volume_options(id).await,
                None => None,
            } {
                let arch = request.platform.arch.as_str();
                let per_key = options.as_ref().is_none_or(|o| !o.contains_key("device"));
                if request.cache_key.is_some() && !per_key {
                    tracing::warn!(passenger = %passenger.id, "the bus's work_volume is a device, so the passenger gets no saved cache volume");
                }
                let kept = request.cache_key.as_ref().filter(|_| per_key).map(|key| {
                    (
                        key,
                        busfactory_depot_core::cache::keep_volume(
                            &self.config().fleet.name,
                            &passenger.principal,
                            arch,
                            key,
                        ),
                    )
                });
                let volume = match (&kept, bus) {
                    (Some((key, volume)), Some(id)) => {
                        let started = store::cache_key_start(
                            &*self.readers.get()?,
                            &passenger.principal,
                            arch,
                            key,
                        )?;
                        spec.env.insert("DEPOT_KEEP_KEY".into(), volume.clone());
                        spec.env
                            .insert("DEPOT_KEEP_IMAGE".into(), spec.image.clone());
                        if let Some((state, strikes, generation)) = started {
                            spec.env
                                .insert("DEPOT_KEEP_GENERATION".into(), generation.to_string());
                            if state == "dirty" {
                                spec.env.insert("DEPOT_KEEP_DIRTY".into(), "1".into());
                                spec.env
                                    .insert("DEPOT_KEEP_STRIKES".into(), strikes.to_string());
                            }
                        }
                        if request.cache_reset {
                            spec.env.insert("DEPOT_KEEP_RESET".into(), "1".into());
                        }
                        note = Some(CacheNote {
                            principal: passenger.principal.clone(),
                            platform: arch.to_string(),
                            key: key.to_string(),
                            bus: id.to_string(),
                            volume: volume.clone(),
                        });
                        spec.env.insert("DEPOT_KEEP_WORK".into(), "1".into());
                        volume.clone()
                    }
                    _ => {
                        spec.env.insert("DEPOT_WORK_OWNED".into(), "1".into());
                        format!("depot-work-{trip}")
                    }
                };
                spec.caches.push(CacheMount {
                    volume,
                    target: "/work".into(),
                    options,
                });
                spec.env.insert("DEPOT_WORK_DIR".into(), "/work".into());
            }
        }
        Ok(Some((spec, note)))
    }

    async fn launch(&self, passenger: &PassengerStatus, spec: &Launch) -> Result<bool, DepotError> {
        let driver_name = spec.bus.as_deref().map_or_else(
            || self.fleet_driver.clone(),
            |bus| self.bus_driver_name(bus),
        );
        let driver = self.driver_named(&driver_name);
        let answer = driver.launch(spec).await;
        lock(&self.routes)
            .service
            .insert(spec.name(), driver_name.clone());
        let said = match &answer {
            Ok(()) => Some("ok"),
            Err(e) => match e.kind.class() {
                ErrorClass::Fatal => Some("refused"),
                ErrorClass::UnknownOutcome => Some("unknown"),
                ErrorClass::Adopt | ErrorClass::Retryable => None,
            },
        };
        if let Some(said) = said {
            self.audit(
                "coordinator",
                "job_launch",
                &passenger.id.to_string(),
                serde_json::json!({
                    "driver": driver.capabilities().name,
                    "passenger": passenger.id.to_string(),
                    "trip_id": passenger.trip.id.to_string(),
                    "bus": spec.bus,
                    "name": spec.name(),
                    "trip": spec.trip_number,
                    "answer": said,
                }),
            );
        }
        match answer {
            Ok(()) => Ok(true),
            Err(e) => match e.kind.class() {
                ErrorClass::Fatal => self
                    .refuse(passenger.trip.id, e.message, ErrorCode::BackendError)
                    .map(|()| false),
                ErrorClass::UnknownOutcome => {
                    let name = spec.name();
                    match driver.inspect(&name).await {
                        Ok(Some(_)) => Ok(true),
                        Ok(None) | Err(_) => {
                            let message = format!(
                                "the launch answer was lost and {name} was not found by name; not launching again. Ways out: busfactory depot cancel --force {id}, or busfactory depot retry --acknowledge-unknown {id}; a job that shows up under that name later is adopted",
                                id = passenger.id
                            );
                            let change = Change {
                                reason: Some(&message),
                                outcome: Some(ended(
                                    OutcomeKind::Unknown,
                                    Some(ErrorCode::OutcomeUnknown),
                                    &message,
                                )),
                                ..Change::default()
                            };
                            self.advance(
                                &lock(&self.db),
                                passenger.trip.id,
                                PassengerState::OutcomeUnknown,
                                change,
                            )?;
                            lock(&self.db)
                                .execute(
                                    "UPDATE trips SET intent = ?2 WHERE id = ?1",
                                    params![passenger.trip.id.to_string(), LAUNCH_QUARANTINE],
                                )
                                .map_err(internal)?;
                            Ok(false)
                        }
                    }
                }
                ErrorClass::Adopt | ErrorClass::Retryable => {
                    tracing::warn!(passenger = %passenger.id, error = %e, "create unconfirmed");
                    Ok(false)
                }
            },
        }
    }

    fn journal_cache_notes(&self, notes: &[CacheNote]) -> Result<(), DepotError> {
        if notes.is_empty() {
            return Ok(());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        for note in notes {
            store::note_cache_bus(
                &tx,
                &note.principal,
                &note.platform,
                &note.key,
                &note.bus,
                &note.volume,
                self.clock.now_ms(),
            )?;
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(())
    }

    fn confirm_all(&self, trips: &[TripId]) -> Result<(), DepotError> {
        if trips.is_empty() {
            return Ok(());
        }
        let mut db = lock(&self.db);
        let tx = db.transaction().map_err(internal)?;
        for trip in trips {
            tx.execute(
                "UPDATE trips SET confirmed = 1 WHERE id = ?1",
                [trip.to_string()],
            )
            .map_err(internal)?;
        }
        let committing = std::time::Instant::now();
        tx.commit().map_err(internal)?;
        self.note_write(committing, true);
        Ok(())
    }
}

/// The result in a fleet without runners: the engine's exit code is the command's, and there is
/// nobody to bring parcels back.
fn engine_result(
    passenger: &PassengerStatus,
    seen: Option<&Observation>,
) -> (PassengerState, PassengerOutcome) {
    let Some(seen) = seen else {
        let outcome = ended(
            OutcomeKind::Unknown,
            Some(ErrorCode::OutcomeUnknown),
            "lost",
        );
        return (PassengerState::OutcomeUnknown, outcome);
    };
    let ran_clean = seen.task == TaskState::Complete && seen.exit_code.is_none_or(|c| c == 0);
    let missing = passenger.request.parcels.iter().any(|a| a.required);
    let oom = match (seen.oom_killed, seen.exit_code) {
        (Some(true), _) => OomEvidence::Proven,
        (None, Some(137)) => OomEvidence::Suspected,
        _ => OomEvidence::None,
    };
    let (error_code, message) = if oom != OomEvidence::None {
        (Some(ErrorCode::OutOfMemory), seen.message.clone())
    } else if ran_clean && missing {
        let why = "this fleet has no runner, so required parcels cannot be collected";
        (Some(ErrorCode::ParcelMissing), Some(why.to_string()))
    } else {
        (None, seen.message.clone())
    };
    let succeeded = ran_clean && !missing;
    let outcome = PassengerOutcome {
        outcome: if succeeded {
            OutcomeKind::Succeeded
        } else {
            OutcomeKind::CommandFailed
        },
        command_exit_code: seen.exit_code,
        error_code,
        message,
        oom,
    };
    let state = if succeeded {
        PassengerState::Succeeded
    } else {
        PassengerState::Failed
    };
    (state, outcome)
}

fn release(buses: &mut [BusInfo], bus: Option<&str>, held: ResourceRequest) {
    let silent =
        |w: &&mut BusInfo| matches!(w.availability, Availability::Down | Availability::Unknown);
    for seen in buses
        .iter_mut()
        .filter(|w| bus == Some(w.id.as_str()))
        .filter(silent)
    {
        seen.reserved = seen.reserved.map(|reserved| ResourceRequest {
            nano_cpus: reserved.nano_cpus.saturating_sub(held.nano_cpus),
            memory_bytes: reserved.memory_bytes.saturating_sub(held.memory_bytes),
        });
    }
}

fn unreported_wait_words(
    host: &str,
    silent: bool,
    passengers: u32,
    cap: Option<u32>,
) -> Option<String> {
    cap.filter(|cap| silent && passengers >= *cap).map(|cap| {
        format!("{host} runs {passengers} of {cap} passengers, the cap while it sends no load report (fleet.unreported_max_passengers)")
    })
}

fn disk_wait_words(bus: &str, used: u32, slots: u32, group: Option<&str>) -> String {
    let mut words = format!("waits for disk on {bus} ({used}/{slots} heavy");
    if let Some(group) = group {
        words.push_str(&format!(", disk group {group}"));
    }
    words.push(')');
    words
}

#[derive(Clone)]
struct CacheNote {
    principal: String,
    platform: String,
    key: String,
    bus: String,
    volume: String,
}

fn steady_reason(reason: &str) -> String {
    let rest = reason
        .strip_prefix("number ")
        .and_then(|r| r.split_once(" in the queue, "))
        .map_or(reason, |(_, rest)| rest);
    let rest = without_between(rest, "free-space floor: ", " (floor ");
    let rest = without_between(&rest, ", ", " of it held by saved build caches");
    [
        "io pressure ",
        "memory pressure ",
        "memory headroom: ",
        "cpu ",
        "cpu pressure ",
        "% busy, pressure ",
        "%, load ",
    ]
    .into_iter()
    .fold(rest, |text, marker| {
        let mut steady = String::new();
        let mut tail = text.as_str();
        while let Some(at) = tail.find(marker) {
            let (head, after) = tail.split_at(at + marker.len());
            steady.push_str(head);
            tail = after.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        }
        steady.push_str(tail);
        steady
    })
}

fn without_between(text: &str, from: &str, to: &str) -> String {
    let Some(end) = text.find(to) else {
        return text.to_owned();
    };
    match text[..end].rfind(from) {
        Some(start) => format!("{}{}", &text[..start + from.len()], &text[end..]),
        None => text.to_owned(),
    }
}

fn with_position(reason: &str, position: u32) -> String {
    match reason
        .strip_prefix("number ")
        .and_then(|r| r.split_once(" in the queue, "))
    {
        Some((_, rest)) => format!("number {position} in the queue, {rest}"),
        None => reason.to_string(),
    }
}

fn backend_error(e: DriverError) -> DepotError {
    DepotError::new(ErrorCode::BackendError, e.message)
}

fn placement_score(
    fleet: &Fleet,
    total: ResourceRequest,
    free_after: ResourceRequest,
    load: Option<BusLoad>,
) -> BusScore {
    let share = |free: u64, of: u64| {
        if of == 0 {
            0.0
        } else {
            free as f64 / of as f64
        }
    };
    let room = share(free_after.nano_cpus, total.nano_cpus)
        .min(share(free_after.memory_bytes, total.memory_bytes));
    let io_pct = load.map(|l| l.io_pct);
    let cpu_pct = load.map(|l| l.cpu_pct);
    let cpu_busy_pct = load.and_then(|l| l.cpu_busy_pct);
    let pressure = fleet.placement_io_weight * f64::from(io_pct.unwrap_or(0)) / 100.0
        + fleet.placement_cpu_weight * f64::from(cpu_busy_pct.unwrap_or(0)) / 100.0;
    BusScore {
        room_permille: (room * 1000.0).round() as i32,
        io_pct,
        cpu_pct,
        cpu_busy_pct,
        total_permille: ((room - pressure) * 1000.0).round() as i32,
    }
}

fn bus_fit(
    config: &DepotConfig,
    bus: &BusInfo,
    request: &PassengerRequest,
    queues: &BTreeMap<String, Queue>,
    queue: &str,
    lacks: Option<&'static str>,
    held: Option<String>,
) -> BusFit {
    let asked = asked_labels(queues, queue, &request.requires);
    let mut blockers = Vec::new();
    if let Some(missing) = lacks {
        blockers.push(Blocker::Capability {
            missing: missing.to_string(),
        });
    }
    if !bus.eligible {
        blockers.push(Blocker::NotEligible);
    }
    if bus.availability != Availability::Ready {
        blockers.push(Blocker::NotReady {
            availability: bus.availability,
        });
    }
    if bus.platform != request.platform {
        blockers.push(Blocker::Platform {
            wanted: request.platform,
            bus: bus.platform,
        });
    }
    let reserved = bus.reserved.unwrap_or_default();
    let free_cpus = bus.total.nano_cpus.saturating_sub(reserved.nano_cpus);
    let free_bytes = bus.total.memory_bytes.saturating_sub(reserved.memory_bytes);
    if request.resources.nano_cpus > free_cpus {
        blockers.push(Blocker::Cpu {
            wanted_nano_cpus: request.resources.nano_cpus,
            free_nano_cpus: free_cpus,
        });
    }
    if request.resources.memory_bytes > free_bytes {
        blockers.push(Blocker::Memory {
            wanted_bytes: request.resources.memory_bytes,
            free_bytes,
        });
    }
    if let (Some(wanted_bytes), Some(budget)) = (
        request.disk_bytes,
        bus.disk
            .and_then(|d| d.budget.map(|b| b.saturating_sub(d.reserved))),
    ) {
        if wanted_bytes > budget {
            blockers.push(Blocker::Disk {
                wanted_bytes,
                free_bytes: budget,
            });
        }
    }
    let mut remarks = Vec::new();
    let missing: Vec<&str> = bus.missing(&asked).map(String::as_str).collect();
    if !missing.is_empty() {
        remarks.push(format!("{} lacks {}", bus.hostname, missing.join(", ")));
    }
    let kept_for: Vec<&str> = bus
        .exclusive
        .iter()
        .filter(|e| !asked.contains(e))
        .map(String::as_str)
        .collect();
    if !kept_for.is_empty() {
        remarks.push(format!(
            "{} takes only passengers that require {}",
            bus.hostname,
            kept_for.join(", ")
        ));
    } else if !bus.serves(queues, queue) {
        remarks.push(format!("{} is not in queue {queue}", bus.hostname));
    }
    if config.is_control(bus) {
        remarks.push(format!(
            "{} is a control bus and takes no passengers",
            bus.hostname
        ));
    }
    if blockers.is_empty() && remarks.is_empty() {
        remarks.extend(held);
    }
    let score = (blockers.is_empty() && remarks.is_empty()).then(|| {
        let left = ResourceRequest {
            nano_cpus: free_cpus.saturating_sub(request.resources.nano_cpus),
            memory_bytes: free_bytes.saturating_sub(request.resources.memory_bytes),
        };
        placement_score(&config.fleet, bus.total, left, bus.load)
    });
    BusFit {
        bus: bus.id.clone(),
        blockers,
        remarks,
        score,
    }
}

fn on_roster<'a>(
    buses: &'a [BusInfo],
    holding_later: &'a [(String, roster::Standing)],
) -> impl Iterator<Item = &'a BusInfo> {
    buses.iter().filter(move |w| {
        w.eligible
            || holding_later
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(&w.hostname))
    })
}

fn out_buses_holding(
    buses: &[BusInfo],
    holding_later: &[(String, roster::Standing)],
    request: &PassengerRequest,
    queues: &BTreeMap<String, Queue>,
    queue: &str,
) -> Vec<(String, String)> {
    if !request.alternatives.is_empty() {
        return request
            .arms()
            .iter()
            .flat_map(|arm| out_buses_holding(buses, holding_later, arm, queues, queue))
            .collect();
    }
    let asked = asked_labels(queues, queue, &request.requires);
    if buses.iter().filter(|w| w.serves(queues, queue)).any(|w| {
        w.could_fit(
            &request.seat_reservation(),
            request.platform,
            &asked,
            request.gpus,
        )
    }) {
        return Vec::new();
    }
    on_roster(buses, holding_later)
        .filter(|w| !w.eligible)
        .filter(|w| w.serves(queues, queue))
        .filter(|w| {
            w.could_hold(
                &request.seat_reservation(),
                request.platform,
                &asked,
                request.gpus,
            )
        })
        .map(|w| {
            let in_maintenance = holding_later.iter().any(|(name, standing)| {
                *standing == roster::Standing::Maintenance && name.eq_ignore_ascii_case(&w.hostname)
            });
            let why = if in_maintenance {
                "in maintenance".to_string()
            } else {
                format!("out: {}", w.ineligible_reasons.join(", "))
            };
            (w.hostname.clone(), why)
        })
        .collect()
}

fn budget_of(config: &DepotConfig, bus: &BusInfo) -> Option<u64> {
    [bus.hostname.as_str(), bus.id.as_str(), bus.display_name()]
        .into_iter()
        .find_map(|name| parse_bytes(config.buses.get(name)?.disk.as_deref()?).ok())
}

fn never_fits(
    buses: &[BusInfo],
    holding_later: &[(String, roster::Standing)],
    request: &PassengerRequest,
    queues: &BTreeMap<String, Queue>,
    queue: &str,
    lacks: &dyn Fn(&BusInfo, &PassengerRequest) -> Option<&'static str>,
) -> Option<String> {
    if !request.alternatives.is_empty() {
        let reasons: Vec<Option<String>> = request
            .arms()
            .iter()
            .map(|arm| never_fits(buses, holding_later, arm, queues, queue, lacks))
            .collect();
        return reasons
            .iter()
            .all(Option::is_some)
            .then(|| reasons.into_iter().flatten().collect::<Vec<_>>().join("; "));
    }
    let asked = asked_labels(queues, queue, &request.requires);
    let mut eligible = on_roster(buses, holding_later).peekable();
    eligible.peek()?;
    let (eligible, incapable): (Vec<&BusInfo>, Vec<&BusInfo>) =
        eligible.partition(|w| lacks(w, request).is_none());
    if eligible.is_empty() {
        let words: Vec<String> = incapable
            .iter()
            .filter_map(|w| {
                Some(format!(
                    "{} lacks the {} capability",
                    w.hostname,
                    lacks(w, request)?
                ))
            })
            .collect();
        return Some(format!("no eligible bus can run it: {}", words.join("; ")));
    }
    let verdict = |eligible: &[&BusInfo]| -> Option<String> {
        let holds = |w: &&BusInfo, requires: &[String], gpus: u32| {
            w.could_hold(
                &request.seat_reservation(),
                request.platform,
                requires,
                gpus,
            )
        };
        let holds_disk = |w: &BusInfo| {
            request
                .disk_bytes
                .is_none_or(|d| w.disk.and_then(|x| x.budget).is_none_or(|b| d <= b))
        };
        if eligible
            .iter()
            .any(|w| holds(w, &asked, request.gpus) && holds_disk(w))
        {
            return None;
        }
        if eligible.iter().any(|w| holds(w, &asked, request.gpus)) {
            return Some(format!(
                "no eligible bus has a disk budget of {}",
                format_bytes(request.disk_bytes.unwrap_or(0))
            ));
        }
        if eligible.iter().any(|w| holds(w, &asked, 0)) {
            let most = eligible.iter().map(|w| w.gpus.total).max().unwrap_or(0);
            let problems: String = eligible
                .iter()
                .filter_map(|w| Some(format!("; {}: {}", w.hostname, w.gpus.problem.as_ref()?)))
                .collect();
            return Some(format!(
                "no eligible bus has {} GPUs (the most one has is {most}){problems}",
                request.gpus
            ));
        }
        if eligible.iter().any(|w| holds(w, &[], request.gpus)) {
            return Some(format!(
                "no eligible bus carries every label the passenger requires: {}",
                asked.join(", ")
            ));
        }
        let kept_for: Vec<String> = eligible
            .iter()
            .filter(|w| !w.exclusive.is_empty())
            .filter(|w| {
                let wanted: Vec<String> = asked.iter().chain(&w.exclusive).cloned().collect();
                holds(w, &wanted, request.gpus)
            })
            .map(|w| {
                format!(
                    "{} takes only passengers that require {}",
                    w.hostname,
                    w.exclusive.join(", ")
                )
            })
            .collect();
        if !kept_for.is_empty() {
            return Some(format!("no eligible bus takes it: {}", kept_for.join("; ")));
        }
        Some(format!(
            "no eligible bus can ever hold {} CPUs and {} on {:?}",
            format_cpu(request.resources.nano_cpus),
            format_memory(request.resources.memory_bytes),
            request.platform.arch
        ))
    };
    let members: Vec<&BusInfo> = eligible
        .iter()
        .copied()
        .filter(|w| w.serves(queues, queue))
        .collect();
    if let Some(why) = verdict(&eligible) {
        return Some(why);
    }
    if members.is_empty() {
        return Some(format!("no bus in queue {queue} can ever hold it"));
    }
    verdict(&members).map(|why| format!("{why} (queue {queue})"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use busfactory_depot_core::clock::FakeClock;
    use busfactory_depot_core::config::Image;
    use busfactory_depot_core::fake::FakeDriver;

    use super::*;

    #[test]
    fn a_floor_reason_does_not_change_while_only_the_free_bytes_move_793() {
        let held = |free_mib: u64, cache_mib: u64| {
            let disk = busfactory_depot_core::bus::DiskInfo {
                free: Some(free_mib << 20),
                total: Some(20_000 << 20),
                ..Default::default()
            };
            let why = disk.below_floor(10, 5_000 << 20).unwrap();
            format!(
                "number 2 in the queue, waits for disk on n1 ({why}, {} of it held by saved build caches)",
                format_bytes(cache_mib << 20)
            )
        };
        assert_eq!(
            steady_reason(&held(4_813, 1_001)),
            steady_reason(&held(4_790, 1_007))
        );
        assert_ne!(
            steady_reason(&held(4_813, 1_001)),
            steady_reason("waits for disk on n2 (disk not reported)")
        );
    }

    #[test]
    fn reads_do_not_wait_behind_a_write_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::at(1_000_000));
        let backend = Arc::new(FakeDriver::new(clock.clone()));
        let mut config = DepotConfig::default();
        config.server.state_dir = dir.path().join("state");
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
        let who = Principal {
            name: "alice".into(),
            operator: false,
        };
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        let passenger = coordinator.submit(&who, &request).unwrap().ticket_id;
        let writing = lock(&coordinator.db);
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let status = coordinator.status(&who, passenger).is_ok();
                let listed = coordinator.list(&who, &ListQuery::default()).is_ok();
                let waited = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(coordinator.wait_change(&who, passenger, 0))
                    .is_ok();
                let released = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(coordinator.release_cancel(&who, passenger))
                    .is_ok();
                sent.send((status, listed, waited, released)).unwrap();
            });
            let answered = received.recv_timeout(Duration::from_secs(2));
            drop(writing);
            assert_eq!(answered.ok(), Some((true, true, true, true)));
        });
    }

    fn open_fleet() -> (
        tempfile::TempDir,
        Arc<FakeClock>,
        Arc<FakeDriver>,
        Arc<Coordinator>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::at(1_000_000));
        let backend = Arc::new(FakeDriver::new(clock.clone()));
        backend.add_bus(
            "bus",
            ResourceRequest {
                nano_cpus: 8_000_000_000,
                memory_bytes: 16 << 30,
            },
        );
        let mut config = DepotConfig::default();
        config.server.state_dir = dir.path().join("state");
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
        (dir, clock, backend, coordinator)
    }

    fn alice() -> Principal {
        Principal {
            name: "alice".into(),
            operator: false,
        }
    }

    fn submit(coordinator: &Coordinator, key: &str) -> TicketId {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600,
            "idempotency_key": key,
        }))
        .unwrap();
        coordinator.submit(&alice(), &request).unwrap().ticket_id
    }

    fn heartbeat_stored(coordinator: &Coordinator) -> String {
        lock(&coordinator.db)
            .query_row(
                "SELECT value FROM meta WHERE key = 'heartbeat_ms'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[test]
    fn the_heartbeat_is_written_at_most_once_a_minute_666() {
        let (_dir, clock, _backend, coordinator) = open_fleet();
        coordinator.heartbeat();
        let first = heartbeat_stored(&coordinator);
        clock.advance(1_000);
        coordinator.heartbeat();
        clock.advance(1_000);
        coordinator.heartbeat();
        assert_eq!(heartbeat_stored(&coordinator), first);
        clock.advance(60_000);
        coordinator.heartbeat();
        assert_ne!(heartbeat_stored(&coordinator), first);
    }

    #[tokio::test]
    async fn a_journalled_state_change_is_timed_666() {
        let (_dir, clock, _backend, coordinator) = open_fleet();
        submit(&coordinator, "k");
        coordinator.reconcile().await.unwrap();
        let now = clock.now_ms();
        assert!(lock(&coordinator.writes).p99(now).is_some());
    }

    #[test]
    fn three_slow_passes_in_a_row_degrade_the_control_plane_670() {
        let (_dir, _clock, _backend, coordinator) = open_fleet();
        coordinator.note_pass(5_100, 0);
        coordinator.note_pass(7_000, 0);
        assert_eq!(coordinator.degraded(), None);
        coordinator.note_pass(18_622, 0);
        let why = coordinator.degraded().unwrap();
        assert!(why.contains("3 passes"), "{why}");
        coordinator.note_pass(300, 0);
        assert_eq!(coordinator.degraded(), None);
    }

    #[test]
    fn two_slow_passes_and_a_fast_one_do_not_degrade_670() {
        let (_dir, _clock, _backend, coordinator) = open_fleet();
        coordinator.note_pass(6_000, 0);
        coordinator.note_pass(300, 0);
        coordinator.note_pass(6_000, 0);
        coordinator.note_pass(6_000, 0);
        assert_eq!(coordinator.degraded(), None);
    }

    #[tokio::test]
    async fn dispatch_places_nothing_while_degraded_and_says_so_670() {
        let (_dir, _clock, backend, coordinator) = open_fleet();
        let passenger = submit(&coordinator, "k");
        for ms in [5_100, 7_000, 18_622] {
            coordinator.note_pass(ms, 0);
        }
        let held = "held: control plane degraded (3 passes in a row over 5 s)";
        let status = coordinator.status(&alice(), passenger).unwrap();
        assert!(status.reason.unwrap_or_default().contains(held));
        assert_eq!(
            coordinator.queue().await.unwrap().held.as_deref(),
            Some(held)
        );
        coordinator.reconcile().await.unwrap();
        assert!(backend.spec(&service_name("local", passenger, 1)).is_none());
        assert_eq!(
            coordinator.status(&alice(), passenger).unwrap().state,
            PassengerState::Queued
        );
        assert!(coordinator.queue().await.unwrap().held.is_none());
        coordinator.reconcile().await.unwrap();
        assert!(backend.spec(&service_name("local", passenger, 1)).is_some());
    }

    #[tokio::test]
    async fn passes_over_budget_for_five_minutes_are_reported_with_the_slowest_phase_670() {
        let (_dir, clock, _backend, coordinator) = open_fleet();
        let prepull = || {
            Some(busfactory_depot_core::slow_pass::SlowPass {
                duration_ms: 3_000,
                slowest_phase: Some("prepull".into()),
                slowest_phase_ms: Some(1_900),
                ..Default::default()
            })
        };
        coordinator.track_budget(prepull());
        assert_eq!(coordinator.queue().await.unwrap().slow_passes, None);
        clock.advance(299_000);
        coordinator.track_budget(prepull());
        assert_eq!(coordinator.queue().await.unwrap().slow_passes, None);
        clock.advance(2_000);
        coordinator.track_budget(prepull());
        let queue = coordinator.queue().await.unwrap();
        let slow = queue.slow_passes.clone().unwrap();
        assert!(slow.contains("prepull"), "{slow}");
        assert!(slow.contains("5 minutes"), "{slow}");
        assert_eq!(queue.warning(), Some(slow));
        coordinator.track_budget(None);
        assert_eq!(coordinator.queue().await.unwrap().slow_passes, None);
    }

    #[tokio::test]
    async fn a_steadily_slow_but_working_journal_still_places_passengers_670() {
        let (_dir, clock, backend, coordinator) = open_fleet();
        let passenger = submit(&coordinator, "k");
        for _ in 0..20 {
            lock(&coordinator.writes).record(clock.now_ms(), 840.0);
        }
        assert_eq!(coordinator.degraded(), None);
        coordinator.reconcile().await.unwrap();
        coordinator.reconcile().await.unwrap();
        assert!(backend.spec(&service_name("local", passenger, 1)).is_some());
        assert!(coordinator.queue().await.unwrap().held.is_none());
    }
}
