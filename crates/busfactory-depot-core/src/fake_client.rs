//! A fleet as a client sees it, in memory, for the CLI, MCP and screen tests. It applies the same
//! admission, idempotency, transition and retry rules as the contracts say the coordinator does.
//! Tests move passengers by hand; `wait` returns at once.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;

use crate::api::{
    BusesResponse, CancelResponse, FleetStatus, ImagesResponse, ListPage, ListQuery, LogPage,
    ParcelInfo, ParcelList, QueueBlock, QueueResponse, RetryResponse, StageResponse,
    SubmitResponse, WaitManyResponse, WaitResponse, DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT,
    MAX_WAIT_PASSENGERS,
};
use crate::bus::BusInfo;
use crate::client::DepotClient;
use crate::clock::{Clock, FakeClock};
use crate::config::{DepotConfig, Image};
use crate::error::{DepotError, ErrorCode};
use crate::id::{TicketId, TripId};
use crate::luggage::LuggageManifest;
use crate::outcome::PassengerOutcome;
use crate::passenger::{PassengerStatus, TripStatus};
use crate::report::{LogChunk, LogStream};
use crate::request::PassengerRequest;
use crate::state::PassengerState;

pub struct FakeClient {
    pub clock: FakeClock,
    config: DepotConfig,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    passengers: BTreeMap<TicketId, Passenger>,
    keys: BTreeMap<String, TicketId>,
    luggage: Vec<String>,
    buses: Vec<BusInfo>,
    cache: Option<crate::api::CacheStatus>,
    dropped: Vec<crate::api::CacheDrop>,
    down: bool,
    refused: BTreeMap<&'static str, ErrorCode>,
    older: bool,
    load: Option<crate::stats::Load>,
    calls: BTreeMap<&'static str, u32>,
    coordinator_version: Option<String>,
}

struct Passenger {
    status: PassengerStatus,
    logs: Vec<LogChunk>,
    parcels: Vec<(ParcelInfo, Vec<u8>)>,
}

/// A fleet with one approved image, `rust`.
impl Default for FakeClient {
    fn default() -> Self {
        let mut config = DepotConfig::default();
        config.images.insert(
            "rust".into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "0".repeat(64)),
                platform: Default::default(),
                toolchains: Vec::new(),
            },
        );
        Self::new(config)
    }
}

fn not_found(passenger: TicketId) -> DepotError {
    DepotError::new(ErrorCode::NotFound, format!("no passenger {passenger}"))
}

impl FakeClient {
    pub fn new(config: DepotConfig) -> Self {
        Self {
            clock: FakeClock::at(1_000_000),
            config,
            state: Mutex::new(State::default()),
        }
    }

    fn with_target(&self, buses: &[BusInfo], status: &PassengerStatus) -> PassengerStatus {
        let mut shown = status.clone();
        if !status.state.is_terminal() {
            shown.target = Some(crate::target::target_of(
                &status.request,
                &self.config.queues(),
                status.queue_name(),
                buses,
            ));
        }
        shown
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn up(&self) -> Result<MutexGuard<'_, State>, DepotError> {
        let state = self.lock();
        if state.down {
            return Err(DepotError::new(
                ErrorCode::CoordinatorUnavailable,
                "cannot reach the coordinator",
            ));
        }
        Ok(state)
    }

    fn change<T>(
        &self,
        passenger: TicketId,
        f: impl FnOnce(&mut Passenger, u64) -> T,
    ) -> Result<T, DepotError> {
        let now = self.clock.now_ms();
        let mut state = self.lock();
        let j = state
            .passengers
            .get_mut(&passenger)
            .ok_or_else(|| not_found(passenger))?;
        Ok(f(j, now))
    }

    pub fn calls(&self, call: &str) -> u32 {
        self.lock().calls.get(call).copied().unwrap_or(0)
    }

    fn counted(&self, call: &'static str) -> Result<MutexGuard<'_, State>, DepotError> {
        *self.lock().calls.entry(call).or_default() += 1;
        self.up()
    }

    fn answer(&self, call: &'static str) -> Result<MutexGuard<'_, State>, DepotError> {
        *self.lock().calls.entry(call).or_default() += 1;
        let state = self.up()?;
        match state.refused.get(call) {
            Some(code) => Err(DepotError::new(*code, format!("{call} did not answer"))),
            None => Ok(state),
        }
    }

    pub fn older_coordinator(&self) {
        self.lock().older = true;
    }

    pub fn refuse(&self, call: &'static str, code: ErrorCode) {
        self.lock().refused.insert(call, code);
    }

    pub fn set_coordinator_version(&self, version: &str) {
        self.lock().coordinator_version = Some(version.to_string());
    }

    pub fn set_load(&self, load: crate::stats::Load) {
        self.lock().load = Some(load);
    }

    pub fn set_cache(&self, status: crate::api::CacheStatus) {
        self.lock().cache = Some(status);
    }

    pub fn dropped(&self) -> Vec<crate::api::CacheDrop> {
        self.lock().dropped.clone()
    }

    /// Makes every call fail as an unreachable coordinator would.
    pub fn set_unavailable(&self, down: bool) {
        self.lock().down = down;
    }

    pub fn set_buses(&self, buses: Vec<BusInfo>) {
        self.lock().buses = buses;
    }

    pub fn set_estimate(
        &self,
        passenger: TicketId,
        estimate: crate::estimates::Estimate,
    ) -> Result<(), DepotError> {
        self.change(passenger, |j, _| j.status.estimate = Some(estimate))
    }

    /// Moves a passenger along the transition table; a move the table forbids is an error.
    pub fn set_state(
        &self,
        passenger: TicketId,
        next: PassengerState,
        reason: Option<&str>,
    ) -> Result<(), DepotError> {
        self.change(passenger, |j, now| {
            let s = &mut j.status;
            if !s.state.can_become(next) {
                return Err(DepotError::new(
                    ErrorCode::InvalidState,
                    format!("{} cannot become {}", s.state.as_str(), next.as_str()),
                ));
            }
            s.state = next;
            s.trip.state = next;
            s.reason = reason.map(str::to_owned);
            s.updated_at_ms = now;
            if next == PassengerState::Running {
                s.trip.started_at_ms = Some(now);
            }
            if next.is_terminal() {
                s.trip.finished_at_ms = Some(now);
            }
            Ok(())
        })?
    }

    pub fn set_bus(&self, passenger: TicketId, bus: &str) -> Result<(), DepotError> {
        self.change(passenger, |j, _| j.status.trip.bus_id = Some(bus.into()))
    }

    pub fn set_outcome(
        &self,
        passenger: TicketId,
        outcome: PassengerOutcome,
    ) -> Result<(), DepotError> {
        self.change(passenger, |j, _| j.status.trip.outcome = Some(outcome))
    }

    pub fn push_log(
        &self,
        passenger: TicketId,
        stream: LogStream,
        data: &str,
    ) -> Result<(), DepotError> {
        self.change(passenger, |j, now| {
            let seq = j.logs.len() as u64 + 1;
            j.logs.push(LogChunk {
                seq,
                stream,
                data: data.into(),
                at_ms: now,
            });
        })
    }

    pub fn add_parcel(
        &self,
        passenger: TicketId,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), DepotError> {
        use sha2::{Digest, Sha256};
        self.change(passenger, |j, _| {
            let info = ParcelInfo {
                id: (j.parcels.len() + 1).to_string(),
                name: name.into(),
                size: bytes.len() as u64,
                sha256: Sha256::digest(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            };
            j.parcels.push((info, bytes.to_vec()));
        })
    }

    fn trip(number: u32, now: u64) -> TripStatus {
        TripStatus {
            id: TripId::new(),
            number,
            state: PassengerState::Queued,
            bus_id: None,
            created_at_ms: now,
            started_at_ms: None,
            finished_at_ms: None,
            outcome: None,
            freed_bytes: None,
            leftover_note: None,
            cache_start: None,
            reserved_memory_bytes: None,
            last_borrower_at_ms: None,
            cpu_usec: None,
            peak_memory_bytes: None,
            peak_anon_bytes: None,
        }
    }
}

#[async_trait]
impl DepotClient for FakeClient {
    async fn stage(
        &self,
        manifest: &LuggageManifest,
        _archive: &Path,
    ) -> Result<StageResponse, DepotError> {
        let digest = manifest.digest();
        let mut state = self.up()?;
        let already_present = state.luggage.contains(&digest);
        if !already_present {
            state.luggage.push(digest.clone());
        }
        Ok(StageResponse {
            digest,
            already_present,
        })
    }

    async fn submit(&self, request: &PassengerRequest) -> Result<SubmitResponse, DepotError> {
        self.submit_for_repo(request, None).await
    }

    async fn submit_for_repo(
        &self,
        request: &PassengerRequest,
        git_repo: Option<&str>,
    ) -> Result<SubmitResponse, DepotError> {
        self.config.admit(request)?;
        let now = self.clock.now_ms();
        let mut state = self.up()?;
        if state.older && !request.alternatives.is_empty() {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                crate::fallback::OLDER_COORDINATOR,
            ));
        }
        if let Some(id) = state.keys.get(&request.idempotency_key).copied() {
            let s = &state.passengers[&id].status;
            if s.request != *request {
                return Err(DepotError::new(
                    ErrorCode::IdempotencyConflict,
                    format!(
                        "idempotency key {:?} was used for a different request (passenger {id})",
                        request.idempotency_key
                    ),
                ));
            }
            return Ok(SubmitResponse {
                ticket_id: id,
                trip_id: s.trip.id,
                state: s.state,
                luggage: request.luggage.clone(),
                deduplicated: true,
                hint: None,
            });
        }
        if request
            .luggage
            .as_ref()
            .is_some_and(|d| !state.luggage.contains(d))
        {
            return Err(DepotError::new(
                ErrorCode::LuggageInvalid,
                "that luggage was never staged",
            ));
        }
        if state.passengers.len() >= self.config.fleet.max_accepted_passengers as usize {
            return Err(DepotError::new(
                ErrorCode::QuotaExceeded,
                "the fleet's passenger limit is reached",
            ));
        }
        let id = TicketId::new();
        let trip = Self::trip(1, now);
        let trip_id = trip.id;
        state.keys.insert(request.idempotency_key.clone(), id);
        state.passengers.insert(
            id,
            Passenger {
                status: PassengerStatus {
                    id,
                    state: PassengerState::Queued,
                    reason: None,
                    trip,
                    request: request.clone(),
                    principal: "local".into(),
                    created_at_ms: now,
                    updated_at_ms: now,
                    hint: None,
                    placement: None,
                    estimate: None,
                    estimate_seconds: None,
                    estimate_source: None,
                    submitter: None,
                    group: None,
                    queue: request.queue.clone(),
                    target: None,
                    git_repo: git_repo.map(str::to_owned),
                },
                logs: Vec::new(),
                parcels: Vec::new(),
            },
        );
        Ok(SubmitResponse {
            ticket_id: id,
            trip_id,
            state: PassengerState::Queued,
            luggage: request.luggage.clone(),
            deduplicated: false,
            hint: None,
        })
    }

    async fn status(&self, passenger: TicketId) -> Result<PassengerStatus, DepotError> {
        let state = self.counted("status")?;
        state
            .passengers
            .get(&passenger)
            .map(|j| self.with_target(&state.buses, &j.status))
            .ok_or_else(|| not_found(passenger))
    }

    async fn list(&self, query: &ListQuery) -> Result<ListPage, DepotError> {
        let mut state = self.answer("list")?;
        let limit = query
            .limit
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .clamp(1, MAX_LIST_LIMIT) as usize;
        let mut matches = state
            .passengers
            .values()
            .rev()
            .map(|j| &j.status)
            .filter(|s| query.cursor.is_none_or(|c| s.id < c))
            .filter(|s| query.state.is_none_or(|v| s.state == v))
            .filter(|s| query.project.is_none() || s.request.project == query.project)
            .filter(|s| query.driver.is_none() || s.request.driver == query.driver);
        let passengers: Vec<PassengerStatus> = matches
            .by_ref()
            .take(limit)
            .map(|s| self.with_target(&state.buses, s))
            .collect();
        let next_cursor = matches.next().and(passengers.last().map(|j| j.id));
        drop(matches);
        *state.calls.entry("rows").or_default() += passengers.len() as u32;
        Ok(ListPage {
            passengers,
            next_cursor,
            observed_at_ms: self.clock.now_ms(),
            buses: Vec::new(),
        })
    }

    async fn wait(
        &self,
        passenger: TicketId,
        _timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        let passenger = self.status(passenger).await?;
        Ok(WaitResponse {
            terminal: passenger.state.is_settled(),
            passenger,
        })
    }

    async fn wait_change(
        &self,
        passenger: TicketId,
        timeout_ms: u64,
    ) -> Result<WaitResponse, DepotError> {
        self.wait(passenger, timeout_ms).await
    }

    async fn wait_many(
        &self,
        passengers: &[TicketId],
        all: bool,
        _timeout_ms: u64,
    ) -> Result<WaitManyResponse, DepotError> {
        if passengers.is_empty() || passengers.len() > MAX_WAIT_PASSENGERS {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("wait for between 1 and {MAX_WAIT_PASSENGERS} passengers at a time"),
            ));
        }
        let mut waits = Vec::new();
        for passenger in passengers {
            let passenger = self.status(*passenger).await?;
            waits.push(WaitResponse {
                terminal: passenger.state.is_settled(),
                passenger,
            });
        }
        let done = if all {
            waits.iter().all(|w| w.terminal)
        } else {
            waits.iter().any(|w| w.terminal)
        };
        Ok(WaitManyResponse {
            passengers: waits,
            done,
        })
    }

    async fn logs(
        &self,
        passenger: TicketId,
        cursor: u64,
        max_bytes: u32,
    ) -> Result<LogPage, DepotError> {
        let state = self.counted("logs")?;
        let j = state
            .passengers
            .get(&passenger)
            .ok_or_else(|| not_found(passenger))?;
        let mut left = max_bytes as usize;
        let mut chunks = Vec::new();
        let mut next_cursor = cursor;
        for chunk in j.logs.iter().filter(|c| c.seq > cursor) {
            // One chunk always goes out, so a small page cannot stall the reader.
            if chunk.data.len() > left && !chunks.is_empty() {
                break;
            }
            left = left.saturating_sub(chunk.data.len());
            next_cursor = chunk.seq;
            chunks.push(chunk.clone());
        }
        Ok(LogPage {
            eof: j.status.state.is_settled() && next_cursor >= j.logs.len() as u64,
            chunks,
            next_cursor,
            truncated: false,
            purged_by: None,
        })
    }

    async fn cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        let state = self.status(passenger).await?.state;
        // Asking again, or asking about a finished passenger, changes nothing.
        if state.can_become(PassengerState::CancelRequested) {
            self.set_state(passenger, PassengerState::CancelRequested, None)?;
        }
        Ok(CancelResponse {
            ticket_id: passenger,
            state: self.status(passenger).await?.state,
        })
    }

    async fn force_cancel(&self, passenger: TicketId) -> Result<CancelResponse, DepotError> {
        self.cancel(passenger).await
    }

    async fn retry(
        &self,
        passenger: TicketId,
        acknowledge_unknown: bool,
    ) -> Result<RetryResponse, DepotError> {
        let status = self.status(passenger).await?;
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
        self.change(passenger, |j, now| {
            let trip = Self::trip(status.trip.number + 1, now);
            let response = RetryResponse {
                ticket_id: passenger,
                trip_id: trip.id,
                trip_number: trip.number,
                previous_trip_id: status.trip.id,
                previous_outcome_unknown: unknown,
            };
            j.status.trip = trip;
            j.status.state = PassengerState::Queued;
            j.status.reason = None;
            j.status.updated_at_ms = now;
            j.logs.clear();
            j.parcels.clear();
            response
        })
    }

    async fn buses(&self) -> Result<BusesResponse, DepotError> {
        Ok(BusesResponse {
            buses: self.answer("buses")?.buses.clone(),
            observed_at_ms: self.clock.now_ms(),
            backend_healthy: true,
            backend_error: None,
            ..BusesResponse::default()
        })
    }

    async fn fleet_status(&self) -> Result<FleetStatus, DepotError> {
        let state = self.answer("status")?;
        let load = state.load.clone().filter(|_| !state.older);
        let coordinator_version = state.coordinator_version.clone().filter(|_| !state.older);
        drop(state);
        Ok(FleetStatus {
            load,
            coordinator_version,
            observed_at_ms: self.clock.now_ms(),
            report_fields: crate::api::REPORT_FIELDS
                .iter()
                .map(|f| (*f).to_string())
                .collect(),
            ..FleetStatus::default()
        })
    }

    async fn series(
        &self,
        window: &str,
        queue: Option<&str>,
    ) -> Result<crate::api::SeriesResponse, DepotError> {
        drop(self.answer("series")?);
        let (count, step_ms) = match window {
            "1h" => (60u64, 60_000u64),
            "6h" => (72, 300_000),
            "24h" => (96, 900_000),
            other => {
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!("window {other} is not 1h, 6h or 24h"),
                ))
            }
        };
        let now = self.clock.now_ms();
        let points = (0..count)
            .map(|n| crate::stats::Bucket {
                at_ms: now.saturating_sub((count - n) * step_ms),
                accepted: (n % 5) as u32,
                finished: (n % 3) as u32,
                ..crate::stats::Bucket::default()
            })
            .collect();
        Ok(crate::api::SeriesResponse {
            window: window.to_string(),
            step_ms,
            observed_at_ms: now,
            queue: queue.map(str::to_string),
            points,
            ..crate::api::SeriesResponse::default()
        })
    }

    async fn cache_status(&self) -> Result<crate::api::CacheStatus, DepotError> {
        Ok(self
            .answer("cache")?
            .cache
            .clone()
            .unwrap_or(crate::api::CacheStatus {
                keys: Vec::new(),
                leftovers: Vec::new(),
                over_budget: Vec::new(),
                idle_days: 7,
                max_bytes_per_bus: 0,
                engine_buses: None,
            }))
    }

    async fn cache_drop_plan(
        &self,
        drop: &crate::api::CacheDrop,
    ) -> Result<crate::api::CacheDropped, DepotError> {
        let state = self.up()?;
        let known = state.cache.as_ref().is_some_and(|c| {
            c.keys.iter().any(|k| {
                drop.key.as_ref().is_none_or(|key| &k.key == key)
                    && drop.pr.is_none_or(|pr| k.pr == Some(pr))
            })
        });
        if !known && drop.older_than_seconds.is_none() {
            return Err(DepotError::new(ErrorCode::NotFound, "no such cache key"));
        }
        Ok(crate::api::CacheDropped {
            keys: drop.key.iter().cloned().collect(),
            volumes: 0,
            bytes: 0,
            passengers_cancelled: 0,
            destroying: Vec::new(),
            skipped: Vec::new(),
        })
    }

    async fn cache_drop(
        &self,
        drop: &crate::api::CacheDrop,
    ) -> Result<crate::api::CacheDropped, DepotError> {
        let done = self.cache_drop_plan(drop).await?;
        self.up()?.dropped.push(drop.clone());
        Ok(done)
    }

    async fn queue(&self) -> Result<QueueResponse, DepotError> {
        let state = self.answer("queue")?;
        let queued: Vec<PassengerStatus> = state
            .passengers
            .values()
            .map(|j| j.status.clone())
            .filter(|s| s.state == PassengerState::Queued)
            .collect();
        let outstanding = state
            .passengers
            .values()
            .filter(|j| j.status.state.is_outstanding())
            .count();
        let running: Vec<PassengerStatus> = state
            .passengers
            .values()
            .map(|j| j.status.clone())
            .filter(|s| s.state.is_outstanding())
            .collect();
        let now = self.clock.now_ms();
        let load = state.load.clone().filter(|_| !state.older);
        let mut response =
            QueueResponse::build(&self.config, &state.buses, &queued, None, outstanding, now);
        response.queues = QueueBlock::all(
            &self.config,
            &state.buses,
            &queued,
            &running,
            load.as_ref(),
            now,
        );
        response.load = load;
        response.coordinator_version = state.coordinator_version.clone().filter(|_| !state.older);
        Ok(response)
    }

    async fn images(&self) -> Result<ImagesResponse, DepotError> {
        drop(self.up()?);
        Ok(ImagesResponse {
            images: self.config.images.clone(),
        })
    }

    async fn parcels(&self, passenger: TicketId) -> Result<ParcelList, DepotError> {
        let state = self.counted("parcels")?;
        let j = state
            .passengers
            .get(&passenger)
            .ok_or_else(|| not_found(passenger))?;
        Ok(ParcelList {
            parcels: j.parcels.iter().map(|a| a.0.clone()).collect(),
            counts: Vec::new(),
        })
    }

    async fn fetch_parcel(
        &self,
        passenger: TicketId,
        parcel: &str,
        out: &mut (dyn Write + Send),
    ) -> Result<(), DepotError> {
        let bytes = {
            let state = self.up()?;
            let j = state
                .passengers
                .get(&passenger)
                .ok_or_else(|| not_found(passenger))?;
            j.parcels
                .iter()
                .find(|a| a.0.id == parcel)
                .map(|a| a.1.clone())
                .ok_or_else(|| {
                    DepotError::new(
                        ErrorCode::NotFound,
                        format!("passenger {passenger} has no parcel {parcel:?}"),
                    )
                })?
        };
        out.write_all(&bytes)
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("writing the parcel: {e}")))
    }
}
