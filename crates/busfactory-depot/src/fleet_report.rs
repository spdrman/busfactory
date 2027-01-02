use std::collections::{BTreeMap, BTreeSet};

use busfactory_depot_core::api::{
    BusesResponse, CacheChain, CacheLeftover, CacheStatus, FleetStatus, ListQuery, ProfileQueue,
    QueueBlock, QueueResponse, Reapable, Spread, MAX_LIST_LIMIT, REPORT_FIELDS,
};
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::io_attribution::IoTop;
use busfactory_depot_core::slow_pass::SlowPass;
use busfactory_depot_core::{
    Availability, BusInfo, DepotError, ErrorCode, OomEvidence, PassengerState, PassengerStatus,
    ResourceRequest, TicketId,
};
use serde::{Deserialize, Serialize};

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusReport {
    pub id: String,
    pub hostname: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    pub eligible: bool,
    pub availability: Availability,
    pub capacity: ResourceRequest,
    pub reserved: Option<ResourceRequest>,
    pub reserved_cpu_percent: Option<u32>,
    pub reserved_memory_percent: Option<u32>,
    pub binds_first: Option<String>,
    pub measured: Option<BusLoad>,
    pub io_top: Option<IoTop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drives: Vec<busfactory_depot_core::drive_life::DriveLife>,
    pub anon_peak_percent_of_reserved_hour: Spread,
    pub running_passengers: u32,
    pub idle_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassReport {
    pub last_ms: Option<u64>,
    pub held: Option<String>,
    pub slow: Option<String>,
    pub slow_pass: Option<SlowPass>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueReport {
    pub queued: u32,
    pub outstanding: u32,
    pub oldest_pending_age_ms: Option<u64>,
    pub states: BTreeMap<String, u32>,
    pub profiles: Vec<ProfileQueue>,
    pub cache_chains: Vec<CacheChain>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queues: Vec<QueueBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitReport {
    pub queue_wait_ms_hour: busfactory_depot_core::stats::Spread,
    pub queue_wait_ms_day: busfactory_depot_core::stats::Spread,
    pub run_time_ms_hour: Spread,
    pub run_time_ms_day: Spread,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerLeftover {
    pub passenger: TicketId,
    pub bus: Option<String>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftoverReport {
    pub cache_volumes: Vec<CacheLeftover>,
    pub containers: Vec<ContainerLeftover>,
    pub reapable: Vec<Reapable>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheRemoval {
    pub key: String,
    pub started_ms: Option<u64>,
    pub buses: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalReport {
    pub stuck_container_removals_now: u64,
    pub cache_keys: Vec<CacheRemoval>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassengerCounts {
    pub submitted: u32,
    pub started: u32,
    pub finished: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchPassengers {
    pub running_now: u32,
    pub queued_now: u32,
    pub last_15m: PassengerCounts,
    pub last_hour: PassengerCounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    IdleBus,
    CacheKeyChain,
    DriveWear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleReason {
    MemoryBoundElsewhere,
    FitsHereNotPlaced,
    OtherArchBackedUp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flag {
    pub kind: FlagKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<IdleReason>,
    pub bus: Option<String>,
    pub cache_key: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FleetReport {
    pub schema: u32,
    pub observed_at_ms: u64,
    pub buses: Vec<BusReport>,
    pub passes: PassReport,
    pub queue: QueueReport,
    pub waits: WaitReport,
    pub leftovers: LeftoverReport,
    pub pending_removals: RemovalReport,
    pub passengers: BTreeMap<String, ArchPassengers>,
    pub flags: Vec<Flag>,
    pub unavailable: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimates: Option<busfactory_depot_core::estimates::EstimatesReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<busfactory_depot_core::stats::Load>,
}

fn spread(mut values: Vec<u64>) -> Spread {
    values.sort_unstable();
    let n = values.len();
    if n == 0 {
        return Spread::default();
    }
    let at = |percent: usize| busfactory_depot_core::stats::percentile(&values, percent);
    Spread {
        count: u32::try_from(n).unwrap_or(u32::MAX),
        p50: at(50),
        p95: at(95),
    }
}

fn bus_report(
    now: u64,
    w: &BusInfo,
    buses: &BusesResponse,
    fleet: &FleetStatus,
    passengers: &[PassengerStatus],
) -> BusReport {
    let here = || {
        passengers
            .iter()
            .filter(|j| j.trip.bus_id.as_deref() == Some(w.id.as_str()))
    };
    let running_passengers = here().filter(|j| j.state.is_outstanding()).count() as u32;
    let percent = |used: u64, total: u64| {
        (total > 0).then(|| u32::try_from(used.saturating_mul(100) / total).unwrap_or(u32::MAX))
    };
    let unreserved = w
        .reserved
        .is_none_or(|r| r.nano_cpus == 0 && r.memory_bytes == 0);
    let idle_ms = (running_passengers == 0 && unreserved).then(|| {
        here()
            .filter_map(|j| j.trip.finished_at_ms)
            .max()
            .map_or(HOUR_MS, |at| now.saturating_sub(at).min(HOUR_MS))
    });
    BusReport {
        id: w.id.clone(),
        hostname: w.hostname.clone(),
        arch: w.platform.arch.as_str().to_string(),
        cpu: w
            .hardware
            .as_ref()
            .and_then(|h| h.cpu.as_ref()?.model.clone()),
        eligible: w.eligible,
        availability: w.availability,
        capacity: w.total,
        reserved: w.reserved,
        reserved_cpu_percent: w
            .reserved
            .and_then(|r| percent(r.nano_cpus, w.total.nano_cpus)),
        reserved_memory_percent: w
            .reserved
            .and_then(|r| percent(r.memory_bytes, w.total.memory_bytes)),
        binds_first: fleet
            .buses
            .iter()
            .find(|u| u.id == w.id)
            .and_then(|u| u.binds_first.clone()),
        measured: w.load,
        io_top: buses.io_top.get(&w.id).cloned(),
        drives: buses.drive_life.get(&w.id).cloned().unwrap_or_default(),
        anon_peak_percent_of_reserved_hour: spread(
            here()
                .filter(|j| {
                    j.trip
                        .finished_at_ms
                        .is_none_or(|at| at >= now.saturating_sub(HOUR_MS))
                })
                .filter_map(|j| {
                    let reserved = j.request.seat_reservation().memory_bytes;
                    let killed = j
                        .trip
                        .outcome
                        .as_ref()
                        .is_some_and(|o| o.oom != OomEvidence::None);
                    let peak = j
                        .trip
                        .peak_anon_bytes
                        .filter(|_| !killed)
                        .or(j.trip.peak_memory_bytes)?;
                    (reserved > 0).then(|| peak.saturating_mul(100) / reserved)
                })
                .collect(),
        ),
        running_passengers,
        idle_ms,
    }
}

fn idle_flags(
    now: u64,
    reports: &[BusReport],
    buses: &[BusInfo],
    passengers: &[PassengerStatus],
) -> Vec<Flag> {
    let general =
        |w: &BusInfo| w.eligible && w.availability == Availability::Ready && w.exclusive.is_empty();
    let waiting: Vec<&PassengerStatus> = passengers
        .iter()
        .filter(|j| j.state == PassengerState::Queued && !j.waits_on_cache_key())
        .filter(|j| now.saturating_sub(j.trip.created_at_ms) >= MINUTE_MS)
        .collect();
    let mut flags = Vec::new();
    for idle in reports {
        let Some(bus) = buses.iter().find(|w| w.id == idle.id) else {
            continue;
        };
        let idle_for = idle.idle_ms.unwrap_or(0);
        if idle_for < 30 * MINUTE_MS || !bus.eligible || bus.availability != Availability::Ready {
            continue;
        }
        let bound = reports.iter().find(|n| {
            general(bus)
                && n.id != idle.id
                && n.reserved_memory_percent.is_some_and(|p| p >= 90)
                && buses.iter().any(|w| w.id == n.id && general(w))
        });
        let fits = waiting
            .iter()
            .flat_map(|j| {
                j.request.arms().into_iter().find(|arm| {
                    bus.could_fit(
                        &arm.seat_reservation(),
                        arm.platform,
                        &arm.requires,
                        arm.gpus,
                    )
                })
            })
            .count();
        let own = waiting
            .iter()
            .filter(|j| j.request.arches().contains(&bus.platform.arch))
            .count();
        let other = if general(bus) { waiting.len() - own } else { 0 };
        let mut reasons = Vec::new();
        let mut parts = Vec::new();
        if let Some(n) = bound {
            reasons.push(IdleReason::MemoryBoundElsewhere);
            parts.push(format!(
                "{} binds on memory ({}% reserved)",
                n.hostname,
                n.reserved_memory_percent.unwrap_or(0)
            ));
        }
        if fits > 0 {
            reasons.push(IdleReason::FitsHereNotPlaced);
            parts.push(format!(
                "{fits} {} passenger(s) wait that fit here and are not placed",
                idle.arch
            ));
        }
        if other > 0 {
            reasons.push(IdleReason::OtherArchBackedUp);
            let exists = passengers.iter().any(|j| {
                j.state == PassengerState::Queued && j.request.arches().contains(&bus.platform.arch)
            });
            let none_here = if exists {
                String::new()
            } else {
                format!("; no {} passenger exists", idle.arch)
            };
            parts.push(format!(
                "{other} passenger(s) of another arch are queued{none_here}"
            ));
        }
        if reasons.is_empty() {
            continue;
        }
        flags.push(Flag {
            kind: FlagKind::IdleBus,
            reasons,
            bus: Some(idle.hostname.clone()),
            cache_key: None,
            message: format!(
                "{} has been idle for {} min while {}",
                idle.hostname,
                idle_for / MINUTE_MS,
                parts.join(", ")
            ),
        });
    }
    flags
}

pub fn build(
    now: u64,
    buses: &BusesResponse,
    queue: &QueueResponse,
    fleet: &FleetStatus,
    cache: Option<&CacheStatus>,
    passengers: &[PassengerStatus],
) -> FleetReport {
    let mut reports: Vec<BusReport> = buses
        .buses
        .iter()
        .map(|w| bus_report(now, w, buses, fleet, passengers))
        .collect();
    reports.sort_by(|a, b| (&a.hostname, &a.id).cmp(&(&b.hostname, &b.id)));

    let mut per_arch: BTreeMap<String, ArchPassengers> = ["amd64", "arm64"]
        .into_iter()
        .map(|arch| (arch.to_string(), ArchPassengers::default()))
        .collect();
    for passenger in passengers {
        let unplaced =
            passenger.state == PassengerState::Queued && !passenger.request.alternatives.is_empty();
        let arch = if unplaced {
            "any"
        } else {
            passenger.request.platform.arch.as_str()
        };
        let entry = per_arch.entry(arch.to_string()).or_default();
        if passenger.state == PassengerState::Queued {
            entry.queued_now += 1;
        } else if passenger.state.is_outstanding() {
            entry.running_now += 1;
        }
        for (counts, window) in [
            (&mut entry.last_15m, 15 * MINUTE_MS),
            (&mut entry.last_hour, HOUR_MS),
        ] {
            let floor = now.saturating_sub(window);
            counts.submitted += u32::from(passenger.trip.created_at_ms >= floor);
            counts.started += u32::from(passenger.trip.started_at_ms.is_some_and(|at| at >= floor));
            counts.finished +=
                u32::from(passenger.trip.finished_at_ms.is_some_and(|at| at >= floor));
        }
    }

    let mut flags = idle_flags(now, &reports, &buses.buses, passengers);
    flags.extend(reports.iter().flat_map(|report| {
        report.drives.iter().filter_map(|drive| {
            Some(Flag {
                kind: FlagKind::DriveWear,
                bus: Some(report.hostname.clone()),
                cache_key: None,
                reasons: Vec::new(),
                message: format!("{} {}: {}", report.hostname, drive.device, drive.warning()?),
            })
        })
    }));
    flags.extend(
        queue
            .cache_chains
            .iter()
            .filter(|c| c.is_long())
            .map(|c| Flag {
                kind: FlagKind::CacheKeyChain,
                bus: None,
                cache_key: Some(c.cache_key.clone()),
                reasons: Vec::new(),
                message: c.describe(),
            }),
    );

    let cache_keys = cache.map_or_else(Vec::new, |c| {
        c.keys
            .iter()
            .filter(|k| k.destroy_started_ms.is_some() || k.copies.iter().any(|copy| copy.doomed))
            .map(|k| CacheRemoval {
                key: k.key.clone(),
                started_ms: k.destroy_started_ms,
                buses: k
                    .copies
                    .iter()
                    .map(|copy| copy.bus.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            })
            .collect()
    });

    FleetReport {
        schema: 1,
        observed_at_ms: now,
        buses: reports,
        passes: PassReport {
            last_ms: fleet.pass_duration_ms,
            held: queue.held.clone(),
            slow: queue.slow_passes.clone(),
            slow_pass: queue.slow_pass.clone(),
        },
        queue: QueueReport {
            queued: queue.queued,
            outstanding: queue.outstanding,
            oldest_pending_age_ms: fleet.oldest_pending_age_ms,
            states: fleet.queue.clone(),
            profiles: queue.profiles.clone(),
            cache_chains: queue.cache_chains.clone(),
            queues: queue.queues.clone(),
        },
        waits: WaitReport {
            queue_wait_ms_hour: fleet.queue_wait_spread_hour,
            queue_wait_ms_day: fleet.queue_wait_spread_day,
            run_time_ms_hour: fleet.run_time_ms_hour.clone(),
            run_time_ms_day: fleet.run_time_ms_day.clone(),
        },
        leftovers: LeftoverReport {
            cache_volumes: cache.map_or_else(Vec::new, |c| c.leftovers.clone()),
            containers: passengers
                .iter()
                .filter_map(|j| {
                    Some(ContainerLeftover {
                        passenger: j.id,
                        bus: j.trip.bus_id.clone(),
                        note: j.trip.leftover_note.clone()?,
                    })
                })
                .collect(),
            reapable: buses.reapable.clone(),
        },
        pending_removals: RemovalReport {
            stuck_container_removals_now: fleet.stuck_removals,
            cache_keys,
        },
        passengers: per_arch,
        flags,
        unavailable: REPORT_FIELDS
            .iter()
            .filter(|field| !fleet.report_fields.iter().any(|sent| sent == *field))
            .map(|field| format!("{field}: this coordinator is too old to send it"))
            .collect(),
        estimates: None,
        load: fleet.load.clone().or_else(|| queue.load.clone()),
    }
}

fn answered<T>(
    section: &str,
    reply: Result<T, DepotError>,
    unavailable: &mut Vec<String>,
) -> Option<T> {
    reply
        .map_err(|e| unavailable.push(format!("{section}: {}", e.message)))
        .ok()
}

pub async fn collect(client: &dyn DepotClient) -> Result<FleetReport, DepotError> {
    const MAX_PAGES: usize = 20;
    let (buses, queue, fleet) = (
        client.buses().await,
        client.queue().await,
        client.fleet_status().await,
    );
    if let (Err(e), Err(_), Err(_)) = (&buses, &queue, &fleet) {
        return Err(e.clone());
    }
    let own_passengers_only = fleet
        .as_ref()
        .is_err_and(|e| e.code == ErrorCode::PermissionDenied);
    let mut unavailable = Vec::new();
    let buses = answered("buses", buses, &mut unavailable);
    if let Some(stale) = buses.as_ref().filter(|w| !w.backend_healthy) {
        unavailable.push(format!(
            "buses: the list is from the last good pass, {}",
            stale
                .backend_error
                .as_deref()
                .unwrap_or("the manager does not answer")
        ));
    }
    let queue = answered("queue", queue, &mut unavailable);
    let fleet = answered("status", fleet, &mut unavailable);
    let cache = answered("cache", client.cache_status().await, &mut unavailable);
    let now = fleet
        .as_ref()
        .map(|p| p.observed_at_ms)
        .or(queue.as_ref().map(|q| q.observed_at_ms))
        .or(buses.as_ref().map(|w| w.observed_at_ms))
        .unwrap_or_default();
    let buses = buses.unwrap_or_default();
    let queue = queue.unwrap_or_default();
    let fleet = fleet.unwrap_or_else(|| FleetStatus {
        report_fields: REPORT_FIELDS.iter().map(|f| (*f).to_string()).collect(),
        ..FleetStatus::default()
    });
    let floor = now.saturating_sub(HOUR_MS + queue.queue_timeout_seconds.saturating_mul(1000));
    let mut passengers: Vec<PassengerStatus> = Vec::new();
    let mut every_passenger_read = true;
    let mut cursor = None;
    for page_number in 1.. {
        let page = client
            .list(&ListQuery {
                cursor,
                limit: Some(MAX_LIST_LIMIT),
                ..ListQuery::default()
            })
            .await;
        let Some(page) = answered("passengers", page, &mut unavailable) else {
            every_passenger_read = false;
            break;
        };
        let reached_floor = page
            .passengers
            .last()
            .is_none_or(|j| j.trip.created_at_ms < floor);
        passengers.extend(page.passengers);
        match page.next_cursor {
            Some(next) if !reached_floor && page_number < MAX_PAGES => cursor = Some(next),
            Some(_) if !reached_floor => {
                unavailable.push(format!(
                    "passengers: only the newest {} were read",
                    passengers.len()
                ));
                break;
            }
            _ => break,
        }
    }
    if every_passenger_read {
        let running = client
            .list(&ListQuery {
                state: Some(PassengerState::Running),
                limit: Some(MAX_LIST_LIMIT),
                ..ListQuery::default()
            })
            .await;
        let running = answered("passengers", running, &mut unavailable);
        every_passenger_read = running.is_some();
        let known: BTreeSet<TicketId> = passengers.iter().map(|j| j.id).collect();
        passengers.extend(
            running
                .into_iter()
                .flat_map(|page| page.passengers)
                .filter(|j| !known.contains(&j.id)),
        );
    }
    if own_passengers_only {
        unavailable.push("passengers: only your own are listed without an operator token, so no bus is judged idle".into());
        unavailable.push("leftovers: the cache volumes need an operator token".into());
    }
    let mut report = build(now, &buses, &queue, &fleet, cache.as_ref(), &passengers);
    if own_passengers_only || !every_passenger_read {
        report.flags.retain(|f| f.kind != FlagKind::IdleBus);
        for bus in &mut report.buses {
            bus.idle_ms = None;
        }
    }
    report.unavailable.extend(unavailable);
    match client
        .estimates(busfactory_depot_core::seat_reservations::DEFAULT_DAYS)
        .await
    {
        Ok(estimates) => report.estimates = Some(estimates),
        Err(e) if e.code == ErrorCode::NotImplemented => {}
        Err(e) => report.unavailable.push(format!("estimates: {}", e.message)),
    }
    Ok(report)
}

impl FleetReport {
    pub fn lines(&self) -> Vec<String> {
        let percent = |p: Option<u32>| p.map_or_else(|| "?".to_string(), |p| format!("{p}%"));
        let mut lines: Vec<String> = self
            .flags
            .iter()
            .map(|f| format!("flag: {}", f.message))
            .collect();
        for n in &self.buses {
            lines.push(format!(
                "{:<16} {:<6} {}reserved cpu {} mem {}  measured {}  idle {}",
                n.hostname,
                n.arch,
                n.cpu.as_ref().map_or_else(String::new, |cpu| format!(
                    "cpu {}  ",
                    cpu.chars().filter(|c| !c.is_control()).collect::<String>()
                )),
                percent(n.reserved_cpu_percent),
                percent(n.reserved_memory_percent),
                n.measured.map_or_else(
                    || "unknown".to_string(),
                    |m| format!("cpu {}% io {}% mem {}%", m.cpu_pct, m.io_pct, m.memory_pct)
                ),
                match n.idle_ms {
                    Some(ms) => format!("{} min", ms / MINUTE_MS),
                    None if n.running_passengers > 0
                        || n.reserved.is_some_and(|r| r != ResourceRequest::default()) =>
                        "no".to_string(),
                    None => "?".to_string(),
                },
            ));
            lines.extend(
                n.drives
                    .iter()
                    .map(|drive| format!("{:<16} drive {}", n.hostname, drive.describe())),
            );
        }
        lines.push(format!(
            "{} queued, {} running or starting, last pass {}",
            self.queue.queued,
            self.queue.outstanding,
            self.passes
                .last_ms
                .map_or_else(|| "not yet".to_string(), |ms| format!("{ms}ms"))
        ));
        if self.queue.queues.iter().any(|q| q.name != "default") {
            for q in &self.queue.queues {
                let count = |n: Option<u32>| n.map_or_else(|| "-".to_string(), |n| n.to_string());
                lines.push(format!(
                    "queue {}: {} queued, {} running, oldest {}",
                    q.name,
                    count(q.queued),
                    count(q.running),
                    q.oldest_wait_ms
                        .map_or_else(|| "-".to_string(), |ms| format!("{}s", ms / 1000))
                ));
            }
        }
        if let Some(load) = &self.load {
            lines.extend(load.render().lines().map(str::to_string));
            lines.push("advice:".to_string());
            lines.extend(load.advice.render().lines().map(|line| format!("  {line}")));
        }
        if let Some(estimates) = &self.estimates {
            lines.push("estimates (what passengers asked for against what they used):".into());
            lines.extend(estimates.render().into_iter().map(|l| format!("  {l}")));
        }
        lines.extend(self.unavailable.iter().map(|u| format!("not read: {u}")));
        lines
    }
}
