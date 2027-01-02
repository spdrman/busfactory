//! The `/v1` HTTP API bodies. A failed call's body is [`crate::DepotError`].
//!
//! | Method and path | Request | Response |
//! |---|---|---|
//! | `GET /v1/health` | | [`HealthResponse`] |
//! | `PUT /v1/luggage/{digest}` | manifest and tar.zst | [`StageResponse`] |
//! | `HEAD /v1/luggage/{digest}` | | 200 or 404 |
//! | `POST /v1/passengers` | [`crate::PassengerRequest`] | [`SubmitResponse`] |
//! | `GET /v1/passengers` | [`ListQuery`] as query | [`ListPage`] |
//! | `GET /v1/passengers/{id}` | | [`crate::PassengerStatus`] |
//! | `GET /v1/passengers/{id}/wait?timeout_ms=` | | [`WaitResponse`] |
//! | `GET /v1/passengers/{id}/logs?cursor=&max_bytes=` | | [`LogPage`] |
//! | `POST /v1/passengers/{id}/cancel` | | [`CancelResponse`] |
//! | `POST /v1/passengers/{id}/retry` | [`RetryRequest`] | [`RetryResponse`] |
//! | `GET /v1/passengers/{id}/parcels` | | [`ParcelList`] |
//! | `GET /v1/passengers/{id}/parcels/{parcel}` | | the bytes |
//! | `GET /v1/buses` | | [`BusesResponse`] |
//! | `GET /v1/seat_reservations?days=` | | [`crate::seat_reservations::SeatReservationReport`] |
//! | `GET /v1/estimates?days=` | | [`crate::estimates::EstimatesReport`] |

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::bus::{Arch, Availability, BusInfo, Platform};
use crate::config::{DepotConfig, Image};
use crate::id::{TicketId, TripId};
use crate::passenger::{PassengerStatus, Placement};
use crate::report::LogChunk;
use crate::request::PassengerRequest;
use crate::resources::ResourceRequest;
use crate::state::PassengerState;

pub const API_VERSION: &str = "v1";
pub const REPORT_FIELDS: [&str; 4] = ["slow_pass", "io_top", "reapable", "peak_anon_bytes"];
/// The longest one wait request blocks. Longer waits are repeated requests.
pub const MAX_WAIT_MS: u64 = 30_000;
pub const MAX_WAIT_PASSENGERS: usize = 64;
pub const DEFAULT_LIST_LIMIT: u32 = 50;
pub const MAX_LIST_LIMIT: u32 = 500;
pub const MAX_LOG_PAGE_BYTES: u32 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HealthResponse {
    pub fleet: String,
    pub api_version: String,
    pub backend_healthy: bool,
    pub backend_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StageResponse {
    pub digest: String,
    pub already_present: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LuggageNeeds {
    pub missing: Vec<String>,
    pub staged: Option<StageResponse>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubmitResponse {
    pub ticket_id: TicketId,
    pub trip_id: TripId,
    pub state: PassengerState,
    pub luggage: Option<String>,
    /// The idempotency key had been used for this same request; nothing new was created.
    pub deduplicated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    #[serde(default)]
    pub state: Option<PassengerState>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
    /// `next_cursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<TicketId>,
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListPage {
    pub passengers: Vec<PassengerStatus>,
    pub next_cursor: Option<TicketId>,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buses: Vec<BusInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WaitResponse {
    pub passenger: PassengerStatus,
    /// [`PassengerState::is_settled`]. `false` means the wait expired; the passenger goes on.
    pub terminal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WaitManyResponse {
    pub passengers: Vec<WaitResponse>,
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PassengerEvent {
    State {
        passenger: Box<PassengerStatus>,
    },
    Log {
        passenger: TicketId,
        chunk: LogChunk,
    },
    End {
        passenger: TicketId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LogPage {
    pub chunks: Vec<LogChunk>,
    /// Pass this back to get what follows. Starts at 0.
    pub next_cursor: u64,
    /// The trip is over and nothing follows.
    pub eof: bool,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purged_by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CancelResponse {
    pub ticket_id: TicketId,
    /// `cancel_requested` until the stop is confirmed.
    pub state: PassengerState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RetryRequest {
    /// Needed when the previous outcome is unknown: the command may already have had effects.
    #[serde(default)]
    pub acknowledge_unknown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RetryResponse {
    pub ticket_id: TicketId,
    pub trip_id: TripId,
    pub trip_number: u32,
    pub previous_trip_id: TripId,
    pub previous_outcome_unknown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParcelInfo {
    /// What to ask for; not a path on any machine.
    pub id: String,
    /// Relative path under the passenger's working directory.
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParcelCount {
    pub glob: String,
    pub matched: u64,
    pub kept: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParcelList {
    pub parcels: Vec<ParcelInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub counts: Vec<ParcelCount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImagesResponse {
    pub images: BTreeMap<String, Image>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveryResponse {
    pub fleet: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProfileQueue {
    pub profile: String,
    pub queued: u32,
    pub oldest_wait_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueueLimits {
    pub max_running: u32,
    pub max_running_per_bus: u32,
    pub max_unfinished: u32,
    pub max_unfinished_per_project: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Member,
    Lent,
    Kept,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueueBus {
    pub bus: String,
    pub hostname: String,
    pub arch: String,
    pub availability: Availability,
    pub standing: Standing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lent_by: Option<String>,
    pub total: ResourceRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free: Option<ResourceRequest>,
    #[serde(default)]
    pub running: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_back: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueueBlock {
    pub name: String,
    pub priority: u32,
    #[serde(default)]
    pub derived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_wait_ms: Option<u64>,
    #[serde(default)]
    pub limits: QueueLimits,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lend_to: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<ProfileQueue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buses: Vec<QueueBus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<QueueHead>,
    #[serde(default)]
    pub startable_within_timeout: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueueHead {
    pub ticket_id: TicketId,
    pub profile: String,
    pub waited_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QueueResponse {
    pub queued: u32,
    pub outstanding: u32,
    pub accepted_limit: u32,
    pub per_project_limit: u32,
    pub queue_timeout_seconds: u64,
    pub startable_within_timeout: u32,
    pub profiles: Vec<ProfileQueue>,
    pub head: Option<Placement>,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_passes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_pass: Option<crate::slow_pass::SlowPass>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cache_chains: Vec<CacheChain>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_waits: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<crate::stats::Load>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queues: Vec<QueueBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_version: Option<String>,
}

pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn version_line(coordinator: &str, client: &str) -> String {
    let differs = if coordinator == client {
        ""
    } else {
        " (differs)"
    };
    format!("version coordinator {coordinator}, this client {client}{differs}")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CacheChain {
    pub principal: String,
    pub cache_key: String,
    pub arches: BTreeSet<Arch>,
    pub waiting: u32,
    pub oldest_wait_ms: u64,
}

impl CacheChain {
    pub fn is_long(&self) -> bool {
        self.waiting >= 3 || self.oldest_wait_ms > 10 * 60_000
    }

    pub fn describe(&self) -> String {
        format!(
            "cache key {} ({}) has {} waiting passenger(s), the oldest for {}",
            self.cache_key,
            self.arches
                .iter()
                .map(|a| a.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            self.waiting,
            span(self.oldest_wait_ms)
        )
    }
}

fn profile_queues(queued: &[&PassengerStatus], now: u64) -> Vec<ProfileQueue> {
    let mut profiles: Vec<ProfileQueue> = Vec::new();
    for passenger in queued {
        let name = passenger.request.profile.as_deref().unwrap_or("custom");
        let waited = now.saturating_sub(passenger.trip.created_at_ms);
        match profiles.iter_mut().find(|p| p.profile == name) {
            Some(p) => {
                p.queued += 1;
                p.oldest_wait_ms = p.oldest_wait_ms.max(waited);
            }
            None => profiles.push(ProfileQueue {
                profile: name.to_string(),
                queued: 1,
                oldest_wait_ms: waited,
            }),
        }
    }
    profiles.sort_by(|a, b| a.profile.cmp(&b.profile));
    profiles
}

fn startable_within<'a>(
    queued: &[&PassengerStatus],
    buses: impl Iterator<Item = &'a BusInfo>,
    timeout: u64,
) -> u32 {
    if queued.is_empty() {
        return 0;
    }
    let count = queued.len() as u64;
    let mean = |pick: fn(&PassengerRequest) -> u64| {
        (queued.iter().map(|j| pick(&j.request)).sum::<u64>() / count).max(1)
    };
    let cpu = mean(|r| r.resources.nano_cpus);
    let memory = mean(|r| r.resources.memory_bytes);
    let waves = 1 + timeout / mean(|r| r.execution_timeout_seconds);
    let slots: u64 = buses
        .filter(|w| w.eligible && w.availability == Availability::Ready)
        .map(|w| (w.total.nano_cpus / cpu).min(w.total.memory_bytes / memory))
        .sum();
    u32::try_from(slots.saturating_mul(waves)).unwrap_or(u32::MAX)
}

impl Standing {
    pub fn label(self, lent_by: Option<&str>) -> String {
        let by = lent_by.unwrap_or_default();
        match self {
            Standing::Member => "member".to_string(),
            Standing::Lent => format!("lent by {by}").trim_end().to_string(),
            Standing::Kept => format!("kept for {by}").trim_end().to_string(),
            Standing::Unknown => "standing unknown".to_string(),
        }
    }
}

impl QueueBlock {
    pub fn bus_text(&self, blocks: &[QueueBlock], row: &QueueBus) -> String {
        use crate::resources::{format_bytes, format_cpu};
        let lent_to = blocks
            .iter()
            .filter(|other| other.name != self.name)
            .find(|other| {
                row.standing != Standing::Lent
                    && other
                        .buses
                        .iter()
                        .any(|r| r.bus == row.bus && r.standing == Standing::Lent)
            })
            .map(|other| other.name.as_str());
        let room = match (row.standing, lent_to, &row.free) {
            (Standing::Kept, _, _) => String::new(),
            (_, Some(queue), _) => format!("  free shown under {queue}"),
            (_, None, Some(free)) => format!(
                "  free {} of {} cpu, {} of {}",
                format_cpu(free.nano_cpus),
                format_cpu(row.total.nano_cpus),
                format_bytes(free.memory_bytes),
                format_bytes(row.total.memory_bytes)
            ),
            (_, None, None) => format!(
                "  free unknown of {} cpu, {}",
                format_cpu(row.total.nano_cpus),
                format_bytes(row.total.memory_bytes)
            ),
        };
        let state = if row.availability == Availability::Ready {
            String::new()
        } else {
            format!("  {:?}", row.availability).to_lowercase()
        };
        let held = row
            .held_back
            .as_deref()
            .map_or_else(String::new, |why| format!("  held back: {why}"));
        format!(
            "{}  {}  {}{room}{state}{held}  running {}",
            row.hostname,
            row.arch,
            row.standing.label(row.lent_by.as_deref()),
            row.running
        )
    }

    pub fn busy<'a>(
        queued: impl IntoIterator<Item = &'a PassengerStatus>,
        outstanding: impl IntoIterator<Item = &'a PassengerStatus>,
    ) -> BTreeSet<String> {
        queued
            .into_iter()
            .chain(outstanding)
            .map(|p| p.queue_name().to_string())
            .collect()
    }

    pub fn all(
        config: &DepotConfig,
        buses: &[BusInfo],
        queued: &[PassengerStatus],
        outstanding: &[PassengerStatus],
        load: Option<&crate::stats::Load>,
        now: u64,
    ) -> Vec<Self> {
        let queues = config.queues();
        let busy = Self::busy(queued, outstanding);
        let mut blocks: Vec<Self> = queues
            .iter()
            .map(|(name, queue)| {
                let mut waiting: Vec<&PassengerStatus> =
                    queued.iter().filter(|p| p.queue_name() == name).collect();
                waiting.sort_by_key(|p| std::cmp::Reverse(p.request.priority));
                let tick = load.and_then(|l| l.queues.get(name));
                let rows = buses
                    .iter()
                    .filter_map(|bus| {
                        let (standing, lent_by) = bus.standing_in(&queues, name, &busy)?;
                        Some(QueueBus {
                            bus: bus.id.clone(),
                            hostname: bus.hostname.clone(),
                            arch: bus.platform.arch.as_str().to_string(),
                            availability: bus.availability,
                            standing,
                            lent_by,
                            total: bus.total,
                            free: bus.reserved.map(|held| ResourceRequest {
                                nano_cpus: bus.total.nano_cpus.saturating_sub(held.nano_cpus),
                                memory_bytes: bus
                                    .total
                                    .memory_bytes
                                    .saturating_sub(held.memory_bytes),
                            }),
                            running: outstanding
                                .iter()
                                .filter(|p| {
                                    matches!(
                                        p.state,
                                        PassengerState::Starting
                                            | PassengerState::Running
                                            | PassengerState::Collecting
                                    ) && p.queue_name() == name
                                        && p.trip.bus_id.as_deref() == Some(bus.id.as_str())
                                })
                                .count() as u32,
                            held_back: bus.held_back.clone(),
                        })
                    })
                    .collect();
                Self {
                    name: name.clone(),
                    priority: queue.priority,
                    derived: !config.queues.contains_key(name),
                    queued: tick.map(|l| l.queued),
                    running: tick.map(|l| l.running),
                    oldest_wait_ms: tick.and_then(|l| l.oldest_pending_age_ms),
                    limits: QueueLimits {
                        max_running: queue.max_running,
                        max_running_per_bus: queue.max_running_per_bus,
                        max_unfinished: queue.max_unfinished,
                        max_unfinished_per_project: queue.max_unfinished_per_project,
                    },
                    lend_to: queue.lend_to.clone(),
                    profiles: profile_queues(&waiting, now),
                    buses: rows,
                    startable_within_timeout: startable_within(
                        &waiting,
                        buses.iter().filter(|bus| {
                            matches!(
                                bus.standing_in(&queues, name, &busy),
                                Some((Standing::Member | Standing::Lent, _))
                            )
                        }),
                        config.limits.queue_timeout_seconds,
                    ),
                    head: waiting.first().map(|p| QueueHead {
                        ticket_id: p.id,
                        profile: p
                            .request
                            .profile
                            .clone()
                            .unwrap_or_else(|| "custom".to_string()),
                        waited_ms: now.saturating_sub(p.trip.created_at_ms),
                        reason: p.reason.clone(),
                        target: Some(crate::target::target_of(&p.request, &queues, name, buses)),
                    }),
                }
            })
            .collect();
        blocks.sort_by_key(|b| (b.name != "default", b.name.clone()));
        blocks
    }
}

impl QueueResponse {
    pub fn build(
        config: &DepotConfig,
        buses: &[BusInfo],
        queued: &[PassengerStatus],
        head: Option<Placement>,
        outstanding: usize,
        now: u64,
    ) -> Self {
        let mut queued: Vec<&PassengerStatus> = queued.iter().collect();
        queued.sort_by_key(|j| std::cmp::Reverse(j.request.priority));
        let profiles = profile_queues(&queued, now);
        let mut cache_chains: Vec<CacheChain> = Vec::new();
        let key_waits: Vec<String> = queued
            .iter()
            .filter(|passenger| passenger.waits_on_cache_key())
            .filter_map(|passenger| {
                Some(format!("{}: {}", passenger.id, passenger.reason.as_ref()?))
            })
            .collect();
        for passenger in &queued {
            let Some(key) = &passenger.request.cache_key else {
                continue;
            };
            if !passenger.waits_on_cache_key() {
                continue;
            }
            let mut chain = CacheChain {
                principal: passenger.principal.clone(),
                cache_key: key.clone(),
                arches: passenger.request.arches().into_iter().collect(),
                waiting: 1,
                oldest_wait_ms: now.saturating_sub(passenger.trip.created_at_ms),
            };
            cache_chains.retain(|c| {
                let joined = c.principal == chain.principal
                    && c.cache_key == chain.cache_key
                    && !c.arches.is_disjoint(&chain.arches);
                if joined {
                    chain.arches.extend(&c.arches);
                    chain.waiting += c.waiting;
                    chain.oldest_wait_ms = chain.oldest_wait_ms.max(c.oldest_wait_ms);
                }
                !joined
            });
            cache_chains.push(chain);
        }
        cache_chains.sort_by(|a, b| {
            (&a.cache_key, &a.principal, &a.arches).cmp(&(&b.cache_key, &b.principal, &b.arches))
        });
        let timeout = config.limits.queue_timeout_seconds;
        let startable = startable_within(&queued, buses.iter(), timeout);
        Self {
            queued: queued.len() as u32,
            outstanding: outstanding as u32,
            accepted_limit: config.fleet.max_accepted_passengers,
            per_project_limit: config.fleet.max_passengers_per_project,
            queue_timeout_seconds: timeout,
            startable_within_timeout: startable,
            profiles,
            head,
            observed_at_ms: now,
            held: None,
            slow_passes: None,
            slow_pass: None,
            cache_chains,
            key_waits,
            load: None,
            queues: Vec::new(),
            coordinator_version: None,
        }
    }

    pub fn warning(&self) -> Option<String> {
        if let Some(held) = &self.held {
            return Some(held.clone());
        }
        if let Some(slow) = &self.slow_passes {
            return Some(slow.clone());
        }
        let chains: Vec<String> = self
            .cache_chains
            .iter()
            .filter(|c| c.is_long())
            .map(CacheChain::describe)
            .collect();
        let chains = (!chains.is_empty()).then(|| {
            format!(
                "passengers are piling up behind a cache key: {}; submit without the key to run now",
                chains.join("; ")
            )
        });
        let capacity = (self.load.is_none() && self.queued > self.startable_within_timeout).then(|| {
            format!(
                "{} passengers are queued and the fleet can start about {} of them within the queue timeout of {} minutes, so the rest will time out waiting: add capacity, raise limits.queue_timeout_seconds or hold submissions",
                self.queued,
                self.startable_within_timeout,
                self.queue_timeout_seconds / 60
            )
        });
        match (chains, capacity) {
            (Some(chains), Some(capacity)) => Some(format!("{chains}; {capacity}")),
            (chains, capacity) => chains.or(capacity),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusesResponse {
    pub buses: Vec<BusInfo>,
    pub observed_at_ms: u64,
    /// `false` means the list is stale or empty because the manager could not be asked.
    pub backend_healthy: bool,
    pub backend_error: Option<String>,
    #[serde(default)]
    pub gone: Vec<GoneBus>,
    #[serde(default)]
    pub fleet_now: ResourceRequest,
    #[serde(default)]
    pub fleet_peak_24h: ResourceRequest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub degraded: Vec<crate::fleet_watch::Degraded>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sweeps: Vec<LastSweep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reapable: Vec<Reapable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<FleetLimits>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub io_top: BTreeMap<String, crate::io_attribution::IoTop>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drive_life: BTreeMap<String, Vec<crate::drive_life::DriveLife>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seats: BTreeMap<String, crate::seats::BusSeats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reapable {
    pub bus: String,
    pub id: String,
    pub name: String,
    pub trip: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FleetLimits {
    pub max_cpu_pressure: u32,
    pub max_io_pressure: u32,
    pub max_memory_pressure: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreported_max_passengers: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LastSweep {
    pub bus: String,
    pub at_ms: u64,
    pub shortfall_bytes: u64,
    pub freed_bytes: u64,
    pub removed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GoneBus {
    pub id: String,
    pub hostname: String,
    pub platform: Platform,
    pub last_seen_ms: u64,
    pub last_state: Availability,
    pub total: ResourceRequest,
}

impl GoneBus {
    pub fn describe(&self) -> String {
        let minutes = self.last_seen_ms / 60_000 % (24 * 60);
        format!(
            "{}  gone since {:02}:{:02}Z (no longer in the swarm)",
            self.hostname,
            minutes / 60,
            minutes % 60
        )
    }
}

fn span(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m{:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h{:02}m", seconds / 3600, seconds % 3600 / 60),
    }
}

fn wait_line(
    name: &str,
    hour: (&crate::stats::Spread, bool),
    day: (&crate::stats::Spread, bool),
) -> String {
    let window = |(spread, at_least): (&crate::stats::Spread, bool)| {
        let value = |ms: Option<u64>, prefix: &str| {
            ms.map_or_else(|| "n/a".to_string(), |ms| format!("{prefix}{}", span(ms)))
        };
        format!(
            "p50 {} p95 {} (n={})",
            value(spread.p50, ""),
            value(spread.p95, if at_least { "at least " } else { "" }),
            spread.count
        )
    };
    format!("{name:<15} 1h {}, 24h {}", window(hour), window(day))
}

pub(crate) fn label(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Spread {
    pub count: u32,
    pub p50: u64,
    pub p95: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BusUse {
    pub id: String,
    pub hostname: String,
    pub capacity: ResourceRequest,
    pub reserved: Option<ResourceRequest>,
    pub binds_first: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StateVolume {
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub floor_bytes: u64,
    pub ceiling_bytes: u64,
    pub configured_ceiling_bytes: u64,
    pub below_floor: bool,
}

impl StateVolume {
    pub fn describe(&self) -> String {
        let mut text = format!(
            "the state volume has {} free of {}, floor {}, ceiling in force {}",
            crate::resources::format_size(self.free_bytes),
            crate::resources::format_size(self.total_bytes),
            crate::resources::format_size(self.floor_bytes),
            crate::resources::format_size(self.ceiling_bytes)
        );
        if self.ceiling_bytes < self.configured_ceiling_bytes {
            text.push_str(&format!(
                " (cleanup.state_dir_ceiling is {}; the floor holds it lower)",
                crate::resources::format_size(self.configured_ceiling_bytes)
            ));
        }
        text
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FleetStatus {
    pub observed_at_ms: u64,
    pub queue: BTreeMap<String, u32>,
    pub oldest_pending_age_ms: Option<u64>,
    pub queue_wait_ms_hour: Spread,
    pub queue_wait_ms_day: Spread,
    #[serde(default)]
    pub queue_wait_spread_hour: crate::stats::Spread,
    #[serde(default)]
    pub queue_wait_spread_day: crate::stats::Spread,
    #[serde(default)]
    pub queue_wait_p95_at_least_hour: bool,
    #[serde(default)]
    pub queue_wait_p95_at_least_day: bool,
    #[serde(default)]
    pub queue_wait_by_profile_hour: BTreeMap<String, crate::stats::Spread>,
    #[serde(default)]
    pub queue_wait_by_profile_day: BTreeMap<String, crate::stats::Spread>,
    #[serde(default)]
    pub requeue_wait_ms_hour: crate::stats::Spread,
    #[serde(default)]
    pub requeue_wait_ms_day: crate::stats::Spread,
    #[serde(default)]
    pub still_waiting: u32,
    #[serde(default)]
    pub expired_day: u32,
    pub run_time_ms_hour: Spread,
    pub run_time_ms_day: Spread,
    pub cancelled_before_start_day: u32,
    pub stuck_removals: u64,
    pub pass_duration_ms: Option<u64>,
    #[serde(default)]
    pub pass_duration_ms_p50: Option<u64>,
    #[serde(default)]
    pub pass_duration_ms_p95: Option<u64>,
    #[serde(default)]
    pub stale_reads: Vec<String>,
    #[serde(default)]
    pub placement_wait: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_over_ceiling: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_volume: Option<StateVolume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins_off_while_waiting: Option<String>,
    pub memory_peak_percent_of_reserved_day: Spread,
    pub buses: Vec<BusUse>,
    #[serde(default)]
    pub report_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<crate::stats::Load>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queues: Vec<QueueBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SeriesResponse {
    pub window: String,
    pub step_ms: u64,
    pub observed_at_ms: u64,
    pub queue: Option<String>,
    pub points: Vec<crate::stats::Bucket>,
    pub buses: BTreeMap<String, Vec<crate::stats::BusPoint>>,
}

impl FleetStatus {
    pub fn render(&self) -> String {
        let timed = |name: &str, hour: &Spread, day: &Spread| {
            format!(
                "{name:<15} 1h p50 {} p95 {} (n={}), 24h p50 {} p95 {} (n={})",
                span(hour.p50),
                span(hour.p95),
                hour.count,
                span(day.p50),
                span(day.p95),
                day.count
            )
        };
        let queue = if self.queue.is_empty() {
            "empty".to_string()
        } else {
            self.queue
                .iter()
                .map(|(state, n)| format!("{state} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut lines = vec![
            format!("{:<15} {queue}", "queue"),
            format!(
                "{} {}",
                "oldest pending",
                self.oldest_pending_age_ms
                    .map_or_else(|| "none".to_string(), span)
            ),
            wait_line(
                "queue wait",
                (
                    &self.queue_wait_spread_hour,
                    self.queue_wait_p95_at_least_hour,
                ),
                (
                    &self.queue_wait_spread_day,
                    self.queue_wait_p95_at_least_day,
                ),
            ),
            format!(
                "still waiting {}, expired (24h) {}",
                self.still_waiting, self.expired_day
            ),
            timed("run time", &self.run_time_ms_hour, &self.run_time_ms_day),
            format!(
                "cancelled before start (24h) {}",
                self.cancelled_before_start_day
            ),
            format!("stuck removals now {}", self.stuck_removals),
            format!(
                "last pass {}{}",
                self.pass_duration_ms
                    .map_or_else(|| "not yet".to_string(), |ms| format!("{ms}ms")),
                self.pass_duration_ms_p50
                    .zip(self.pass_duration_ms_p95)
                    .map_or_else(String::new, |(p50, p95)| format!(
                        ", p50 {p50}ms p95 {p95}ms"
                    ))
            ),
            format!(
                "memory peak p50 {}% p95 {}% of reserved (24h, n={})",
                self.memory_peak_percent_of_reserved_day.p50,
                self.memory_peak_percent_of_reserved_day.p95,
                self.memory_peak_percent_of_reserved_day.count
            ),
        ];
        if self.requeue_wait_ms_hour.count > 0 || self.requeue_wait_ms_day.count > 0 {
            lines.push(wait_line(
                "requeue wait",
                (&self.requeue_wait_ms_hour, false),
                (&self.requeue_wait_ms_day, false),
            ));
        }
        let profiles: BTreeSet<&String> = self
            .queue_wait_by_profile_hour
            .keys()
            .chain(self.queue_wait_by_profile_day.keys())
            .collect();
        let none = crate::stats::Spread::default();
        for profile in profiles {
            lines.push(wait_line(
                &format!("  {profile}"),
                (
                    self.queue_wait_by_profile_hour
                        .get(profile)
                        .unwrap_or(&none),
                    false,
                ),
                (
                    self.queue_wait_by_profile_day.get(profile).unwrap_or(&none),
                    false,
                ),
            ));
        }
        if !self.stale_reads.is_empty() {
            lines.push(format!("stale reads {}", self.stale_reads.join(", ")));
        }
        if let Some(wait) = &self.placement_wait {
            lines.push(format!("nothing is placed: {wait}"));
        }
        if let Some(volume) = &self.state_volume {
            lines.push(volume.describe());
        }
        for w in &self.buses {
            lines.push(format!(
                "{:<20} {} cpu, {:.1} GiB  reserved {}  binds first {}  driver {}",
                w.hostname,
                w.capacity.nano_cpus as f64 / 1e9,
                w.capacity.memory_bytes as f64 / f64::from(1u32 << 30),
                w.reserved.map_or_else(
                    || "unknown".to_string(),
                    |r| format!(
                        "{} cpu, {:.1} GiB",
                        r.nano_cpus as f64 / 1e9,
                        r.memory_bytes as f64 / f64::from(1u32 << 30)
                    )
                ),
                w.binds_first.as_deref().unwrap_or("nothing"),
                w.driver.as_deref().unwrap_or("swarm")
            ));
        }
        if let Some(version) = &self.coordinator_version {
            lines.push(version_line(version, CLIENT_VERSION));
        }
        if let Some(load) = &self.load {
            lines.splice(0..0, load.render().lines().map(str::to_string));
        }
        lines.join("\n")
    }

    pub fn prometheus(&self) -> String {
        let mut out = Vec::new();
        for (state, n) in &self.queue {
            out.push(format!(
                "depot_queue_passengers{{state=\"{}\"}} {n}",
                label(state)
            ));
        }
        if let Some(age) = self.oldest_pending_age_ms {
            out.push(format!("depot_oldest_pending_age_seconds {}", age / 1000));
        }
        for (metric, window, spread) in [
            (
                "depot_queue_wait_seconds",
                "hour",
                &self.queue_wait_spread_hour,
            ),
            (
                "depot_queue_wait_seconds",
                "day",
                &self.queue_wait_spread_day,
            ),
            (
                "depot_requeue_wait_seconds",
                "hour",
                &self.requeue_wait_ms_hour,
            ),
            (
                "depot_requeue_wait_seconds",
                "day",
                &self.requeue_wait_ms_day,
            ),
        ] {
            for (quantile, ms) in [("0.5", spread.p50), ("0.95", spread.p95)] {
                if let Some(ms) = ms {
                    out.push(format!(
                        "{metric}{{window=\"{window}\",quantile=\"{quantile}\"}} {}",
                        ms / 1000
                    ));
                }
            }
        }
        for (metric, window, spread) in [
            ("depot_run_seconds", "hour", &self.run_time_ms_hour),
            ("depot_run_seconds", "day", &self.run_time_ms_day),
        ] {
            for (quantile, ms) in [("0.5", spread.p50), ("0.95", spread.p95)] {
                out.push(format!(
                    "{metric}{{window=\"{window}\",quantile=\"{quantile}\"}} {}",
                    ms / 1000
                ));
            }
        }
        out.push(format!(
            "depot_cancelled_before_start_day {}",
            self.cancelled_before_start_day
        ));
        out.push(format!("depot_still_waiting {}", self.still_waiting));
        out.push(format!("depot_expired_day {}", self.expired_day));
        out.push(format!("depot_stuck_removals {}", self.stuck_removals));
        if let Some(ms) = self.pass_duration_ms {
            out.push(format!(
                "depot_pass_duration_seconds {}",
                ms as f64 / 1000.0
            ));
        }
        for (quantile, ms) in [
            ("0.5", self.pass_duration_ms_p50),
            ("0.95", self.pass_duration_ms_p95),
        ] {
            if let Some(ms) = ms {
                out.push(format!(
                    "depot_pass_duration_seconds{{quantile=\"{quantile}\"}} {}",
                    ms as f64 / 1000.0
                ));
            }
        }
        for (quantile, percent) in [
            ("0.5", self.memory_peak_percent_of_reserved_day.p50),
            ("0.95", self.memory_peak_percent_of_reserved_day.p95),
        ] {
            out.push(format!(
                "depot_memory_peak_percent_of_reserved{{quantile=\"{quantile}\"}} {percent}"
            ));
        }
        for w in &self.buses {
            let name = label(&w.hostname);
            out.push(format!(
                "depot_bus_capacity_cpus{{bus=\"{name}\"}} {}",
                w.capacity.nano_cpus as f64 / 1e9
            ));
            out.push(format!(
                "depot_bus_capacity_memory_bytes{{bus=\"{name}\"}} {}",
                w.capacity.memory_bytes
            ));
            if let Some(r) = w.reserved {
                out.push(format!(
                    "depot_bus_reserved_cpus{{bus=\"{name}\"}} {}",
                    r.nano_cpus as f64 / 1e9
                ));
                out.push(format!(
                    "depot_bus_reserved_memory_bytes{{bus=\"{name}\"}} {}",
                    r.memory_bytes
                ));
            }
        }
        out.push(String::new());
        out.join("\n")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCopy {
    pub bus: String,
    pub volume: String,
    pub bytes: u64,
    pub doomed: bool,
    pub last_used_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheKeyInfo {
    pub principal: String,
    pub key: String,
    pub platform: String,
    pub pr: Option<u64>,
    pub repo: Option<String>,
    pub state: String,
    pub generation: u32,
    pub last_used_ms: u64,
    pub busy: bool,
    #[serde(default)]
    pub destroy_started_ms: Option<u64>,
    pub copies: Vec<CacheCopy>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheLeftover {
    pub bus: String,
    pub volume: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheOverBudget {
    pub bus: String,
    pub bytes: u64,
    pub max_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStatus {
    pub keys: Vec<CacheKeyInfo>,
    pub leftovers: Vec<CacheLeftover>,
    pub over_budget: Vec<CacheOverBudget>,
    pub idle_days: u32,
    pub max_bytes_per_bus: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_buses: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheDrop {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forget_bus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_than_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheDropped {
    pub keys: Vec<String>,
    pub volumes: u32,
    pub bytes: u64,
    #[serde(default)]
    pub passengers_cancelled: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub destroying: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
}
