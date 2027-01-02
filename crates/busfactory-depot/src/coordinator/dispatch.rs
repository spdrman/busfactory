use busfactory_depot_core::pin::{self, Holder, Start};

use super::*;

const HEADROOM_HOLD_MS: u64 = 600_000;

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
    barrier: Option<(u64, ResourceRequest)>,
    disk_free: Option<u64>,
    load: Option<BusLoad>,
    disk_key: String,
    disk_slots: Option<u32>,
    disk_group: Option<String>,
    awaiting_reading: bool,
    passengers: u32,
    mem_available: Option<u64>,
    gaps: u64,
    parked: bool,
    capacity: Vec<u64>,
}

#[derive(Clone)]
struct Pin {
    passenger: TicketId,
    set_at: u64,
    first_start: Option<i64>,
    start: Option<i64>,
    expected: Option<i64>,
    slipped: bool,
}

#[derive(Clone, Default)]
pub(super) struct Pins {
    by_bus: BTreeMap<String, Pin>,
    gone_since: HashMap<String, u64>,
}

impl Pins {
    pub(super) fn bounded(&self, passenger: TicketId) -> bool {
        self.by_bus
            .values()
            .any(|p| p.passenger == passenger && p.start.is_some())
    }
}

#[derive(Clone)]
struct Load {
    cpu: u64,
    memory: u64,
    gpus: u64,
    disk: u64,
    heavy: u64,
}

impl Load {
    fn new(request: &PassengerRequest, want: ResourceRequest, heavy: bool) -> Self {
        Self {
            cpu: want.nano_cpus,
            memory: want.memory_bytes,
            gpus: u64::from(request.gpus),
            disk: request.disk_bytes.unwrap_or(0),
            heavy: u64::from(heavy),
        }
    }

    fn vector(&self, here: bool, group: bool) -> Vec<u64> {
        match (here, group) {
            (true, _) => vec![self.cpu, self.memory, self.gpus, self.disk, self.heavy, 1],
            (false, true) => vec![0, 0, 0, 0, self.heavy, 1],
            (false, false) => vec![0, 0, 0, 0, 0, 1],
        }
    }
}

struct Occupant {
    load: Load,
    bus: Option<String>,
    disk_key: Option<String>,
    hard_end: i64,
    expected_end: Option<i64>,
}

struct Starved {
    id: TicketId,
    created: u64,
    load: Load,
    can_hold: Vec<usize>,
}

struct Pinned {
    seat: usize,
    passenger: TicketId,
    short: String,
    start: Option<Start>,
    spare: Vec<u64>,
    drained: bool,
}

type Events = Vec<(&'static str, String, serde_json::Value)>;

fn ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX / 4)
}

fn hhmm(at_ms: i64) -> String {
    audit::utc(u64::try_from(at_ms).unwrap_or(0))[11..16].to_string()
}

fn start_on(
    slots: &[Bus],
    occupants: &[Occupant],
    seat: usize,
    want: &[u64],
    now: i64,
) -> Option<Start> {
    let holders: Vec<Holder> = occupants
        .iter()
        .map(|o| Holder {
            want: o.load.vector(
                o.bus.as_deref() == Some(slots[seat].id.as_str()),
                o.disk_key.as_deref() == Some(slots[seat].disk_key.as_str()),
            ),
            hard_end: Some(o.hard_end),
            expected_end: o.expected_end,
        })
        .collect();
    pin::guaranteed_start(&slots[seat].capacity, &holders, want, now)
}

fn boarding_spares(
    pinned: &[Pinned],
    slots: &[Bus],
    seat: usize,
    load: &Load,
    own: TicketId,
    hard_end: i64,
) -> Result<Vec<(usize, Vec<u64>)>, usize> {
    let mut changed = Vec::new();
    let own_bus = pinned
        .iter()
        .any(|held| held.passenger == own && held.seat == seat);
    for (q, held) in pinned.iter().enumerate() {
        if held.passenger == own || (own_bus && held.passenger > own) {
            continue;
        }
        let want = load.vector(
            seat == held.seat,
            slots[seat].disk_key == slots[held.seat].disk_key,
        );
        let mut spare = held.spare.clone();
        match &held.start {
            Some(start) => {
                pin::boarding(start.at, &mut spare, &want, hard_end, None, 0).ok_or(q)?;
            }
            None if held.drained => {
                if want.iter().zip(&spare).any(|(w, s)| w > s) {
                    return Err(q);
                }
                for (s, w) in spare.iter_mut().zip(&want) {
                    *s -= w;
                }
            }
            None => continue,
        }
        if spare != held.spare {
            changed.push((q, spare));
        }
    }
    Ok(changed)
}

fn pinned_of(
    pins: &Pins,
    slots: &[Bus],
    occupants: &[Occupant],
    loads: &[(TicketId, Load)],
    now_ms: u64,
    drain_ms: u64,
) -> Vec<Pinned> {
    pins.by_bus
        .iter()
        .filter_map(|(bus, pin)| {
            let seat = slots.iter().position(|n| n.id == *bus)?;
            let load = &loads.iter().find(|(id, _)| *id == pin.passenger)?.1;
            let want = load.vector(true, true);
            let start = start_on(slots, occupants, seat, &want, ms(now_ms));
            let spare = match &start {
                Some(s) => s.spare.clone(),
                None => slots[seat]
                    .capacity
                    .iter()
                    .zip(&want)
                    .map(|(c, w)| c.saturating_sub(*w))
                    .collect(),
            };
            Some(Pinned {
                seat,
                passenger: pin.passenger,
                short: pin.passenger.to_string()[..8].to_string(),
                drained: start.is_none() && now_ms.saturating_sub(pin.set_at) >= drain_ms,
                start,
                spare,
            })
        })
        .collect()
}

fn assign(
    pins: &mut Pins,
    starved: &[Starved],
    slots: &[Bus],
    occupants: &[Occupant],
    now_ms: u64,
    after_ms: u64,
    gain: i64,
) -> Events {
    let mut events = Vec::new();
    let mut order: Vec<&Starved> = starved
        .iter()
        .filter(|s| now_ms.saturating_sub(s.created) >= after_ms)
        .collect();
    order.sort_by_key(|s| s.created);
    for s in order {
        if pins.by_bus.values().any(|p| p.passenger == s.id) {
            continue;
        }
        let free: Vec<usize> = s
            .can_hold
            .iter()
            .copied()
            .filter(|b| !pins.by_bus.contains_key(&slots[*b].id))
            .collect();
        let want = s.load.vector(true, true);
        let options: Vec<(usize, Start)> = free
            .iter()
            .filter_map(|&b| {
                start_on(slots, occupants, b, &want, ms(now_ms)).map(|start| (b, start))
            })
            .collect();
        let chosen = pin::choose_bus(&options, None, gain)
            .map(|b| {
                let st = options.iter().find(|(o, _)| *o == b).map(|(_, st)| st);
                (b, st.map(|st| st.at), st.map(|st| st.expected))
            })
            .or_else(|| free.first().map(|&b| (b, None, None)));
        let Some((seat, at, expected)) = chosen else {
            continue;
        };
        let bus = slots[seat].id.clone();
        pins.by_bus.insert(
            bus.clone(),
            Pin {
                passenger: s.id,
                set_at: now_ms,
                first_start: at,
                start: at,
                expected,
                slipped: false,
            },
        );
        events.push((
            "pin_set",
            bus.clone(),
            serde_json::json!({"passenger": s.id.to_string(), "bus": bus, "start_at_ms": at}),
        ));
    }
    events
}

fn rebalance(
    pins: &mut Pins,
    starved: &[Starved],
    slots: &[Bus],
    occupants: &[Occupant],
    now_ms: u64,
    gain: i64,
) -> Events {
    let mut events = Vec::new();
    let held: Vec<(String, TicketId)> = pins
        .by_bus
        .iter()
        .map(|(bus, pin)| (bus.clone(), pin.passenger))
        .collect();
    for (bus, id) in held {
        let Some(s) = starved.iter().find(|s| s.id == id) else {
            continue;
        };
        let Some(current) = slots.iter().position(|n| n.id == bus) else {
            continue;
        };
        let want = s.load.vector(true, true);
        let options: Vec<(usize, Start)> = s
            .can_hold
            .iter()
            .copied()
            .filter(|b| *b == current || !pins.by_bus.contains_key(&slots[*b].id))
            .filter_map(|b| {
                start_on(slots, occupants, b, &want, ms(now_ms)).map(|start| (b, start))
            })
            .collect();
        let staying = options
            .iter()
            .any(|(b, _)| *b == current)
            .then_some(current);
        let Some(better) = pin::choose_bus(&options, staying, gain).filter(|b| *b != current)
        else {
            continue;
        };
        let there = options.iter().find(|(b, _)| *b == better).map(|(_, st)| st);
        let at = there.map(|st| st.at);
        let Some(mut moved) = pins.by_bus.remove(&bus) else {
            continue;
        };
        moved.start = at;
        moved.expected = there.map(|st| st.expected);
        moved.first_start = moved.first_start.zip(at).map(|(a, b)| a.min(b)).or(at);
        let to = slots[better].id.clone();
        pins.by_bus.insert(to.clone(), moved);
        events.push((
            "pin_moved",
            to.clone(),
            serde_json::json!({"passenger": id.to_string(), "from": bus, "to": to, "start_at_ms": at}),
        ));
    }
    events
}

fn refresh(
    pins: &mut Pins,
    starved: &[Starved],
    slots: &[Bus],
    occupants: &[Occupant],
    now_ms: u64,
    slack: i64,
) -> Events {
    let mut events = Vec::new();
    for (bus, pin) in pins.by_bus.iter_mut() {
        let (Some(s), Some(seat)) = (
            starved.iter().find(|s| s.id == pin.passenger),
            slots.iter().position(|n| n.id == *bus),
        ) else {
            continue;
        };
        let start = start_on(
            slots,
            occupants,
            seat,
            &s.load.vector(true, true),
            ms(now_ms),
        );
        pin.start = start.as_ref().map(|st| st.at);
        pin.expected = start.as_ref().map(|st| st.expected);
        match (pin.first_start, pin.start) {
            (None, Some(at)) => pin.first_start = Some(at),
            (Some(first), Some(at)) if at > first + slack && !pin.slipped => {
                pin.slipped = true;
                events.push((
                    "pin_slip",
                    bus.clone(),
                    serde_json::json!({"passenger": pin.passenger.to_string(), "bus": bus, "first_start_at_ms": first, "start_at_ms": at}),
                ));
            }
            _ => {}
        }
    }
    events
}

impl Coordinator {
    pub fn pin_expected_starts(&self) -> Vec<(TicketId, String, i64)> {
        lock(&self.pins)
            .by_bus
            .iter()
            .filter_map(|(bus, pin)| pin.expected.map(|at| (pin.passenger, bus.clone(), at)))
            .collect()
    }

    fn pin_load(&self, passenger: &PassengerStatus, heavy: bool, now: u64) -> Load {
        let gap = busfactory_depot_core::headroom::gap(&passenger.request);
        let held_too_long =
            gap > 0 && now.saturating_sub(passenger.created_at_ms) >= HEADROOM_HOLD_MS;
        let want = if held_too_long {
            passenger.request.resources
        } else {
            passenger.request.seat_reservation()
        };
        Load::new(&passenger.request, want, heavy)
    }

    fn can_hold(
        &self,
        slots: &[Bus],
        queues: &BTreeMap<String, Queue>,
        passenger: &PassengerStatus,
    ) -> Vec<usize> {
        let asked = asked_labels(queues, passenger.queue_name(), &passenger.request.requires);
        let arches = passenger.request.arches();
        let want = passenger.request.seat_reservation();
        slots
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                n.info.serves(queues, passenger.queue_name())
                    && arches.contains(&n.platform.arch)
                    && asked.iter().all(|r| n.info.carries(r))
                    && n.exclusive.iter().all(|e| asked.contains(e))
                    && self.bus_lacks(&n.id, &passenger.request).is_none()
                    && passenger.request.gpus <= n.gpus
                    && want.fits(&n.total)
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub(super) async fn dispatch(&self, buses: &[BusInfo]) -> Result<(), DepotError> {
        const DISK_SETTLE_MS: u64 = 10_000;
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
            lock(&self.pins).by_bus.clear();
            return Ok(());
        }
        let queued_ids: HashSet<TicketId> = queued.iter().map(|r| r.passenger.id).collect();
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
            lock(&self.pins).by_bus.clear();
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
            .filter(|w| w.eligible && w.availability == Availability::Ready)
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
                let parked = self
                    .pressure_held(
                        w.load.as_ref(),
                        w.hardware.as_ref().and_then(Hardware::threads),
                    )
                    .is_some()
                    || lock(&self.cooling)
                        .get(&w.id)
                        .is_some_and(|until| *until > now);
                let unbounded = 1u64 << 60;
                let capacity = vec![
                    w.total.nano_cpus.saturating_sub(outside.nano_cpus),
                    w.total.memory_bytes.saturating_sub(outside.memory_bytes),
                    if w.gpus.unhealthy.is_some() {
                        0
                    } else {
                        u64::from(w.gpus.total)
                    },
                    w.disk.and_then(|d| d.budget).unwrap_or(unbounded),
                    disk_slots.map_or(unbounded, u64::from),
                    u64::from(self.config().fleet.max_outstanding_services),
                ];
                Bus {
                    parked,
                    capacity,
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
                    barrier: None,
                    disk_free: w
                        .disk
                        .and_then(|d| d.budget.map(|b| b.saturating_sub(d.reserved))),
                    load: w.load,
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
        let mut barrier_open = !self.config().fleet.pins;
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
        let config = self.config();
        let pins_on = config.fleet.pins;
        let after_ms = config.pin_after_seconds().saturating_mul(1000);
        let drain_ms = config.fleet.pin_drain_after_seconds.saturating_mul(1000);
        let gone_ms = config.fleet.pin_bus_gone_seconds.saturating_mul(1000);
        let gain = ms(config.fleet.pin_move_gain_seconds.saturating_mul(1000));
        let margin_ms = ms(config.fleet.pin_stop_margin_seconds.saturating_mul(1000));
        let start_ms = ms(config.limits.start_timeout_seconds.saturating_mul(1000));
        let hard_end = |passenger: &PassengerStatus, started: Option<u64>, placed_at: u64| {
            pin::hard_end(
                started.map(ms),
                ms(placed_at),
                start_ms,
                ms(passenger
                    .request
                    .execution_timeout_seconds
                    .saturating_mul(1000)),
                margin_ms,
            )
        };
        let mut occupants: Vec<Occupant> = placed
            .iter()
            .map(|Record { passenger, .. }| {
                let bus = passenger.trip.bus_id.clone();
                let disk_key = bus
                    .as_deref()
                    .and_then(|id| buses.iter().find(|w| w.id == id))
                    .map(|w| self.disk_seat(w).0);
                Occupant {
                    load: Load::new(
                        &passenger.request,
                        passenger.request.seat_reservation(),
                        self.is_heavy(&passenger.request),
                    ),
                    bus,
                    disk_key,
                    hard_end: hard_end(
                        passenger,
                        passenger.trip.started_at_ms,
                        passenger.updated_at_ms,
                    ),
                    expected_end: self.expected_run_ms(&passenger.request).map(|run| {
                        ms(passenger
                            .trip
                            .started_at_ms
                            .unwrap_or(passenger.updated_at_ms))
                            + run
                    }),
                }
            })
            .collect();
        let mut pinning = lock(&self.pins).clone();
        let mut events: Events = Vec::new();
        let mut starved: Vec<Starved> = Vec::new();
        if !pins_on {
            pinning.by_bus.clear();
        }
        if pins_on {
            let placed_ids: HashSet<TicketId> = placed.iter().map(|r| r.passenger.id).collect();
            let present: HashSet<&str> = buses.iter().map(|w| w.id.as_str()).collect();
            pinning
                .gone_since
                .retain(|bus, _| !present.contains(bus.as_str()));
            for bus in pinning.by_bus.keys() {
                if !present.contains(bus.as_str()) {
                    pinning.gone_since.entry(bus.clone()).or_insert(now);
                }
            }
            let dropped: Vec<(String, TicketId, &'static str)> = pinning
                .by_bus
                .iter()
                .filter_map(|(bus, pin)| {
                    let why = if placed_ids.contains(&pin.passenger) {
                        ""
                    } else if !queued_ids.contains(&pin.passenger) {
                        "no longer queued"
                    } else if slots.iter().any(|n| n.id == *bus) {
                        return None;
                    } else if present.contains(bus.as_str()) {
                        "its bus is not ready"
                    } else if pinning
                        .gone_since
                        .get(bus)
                        .is_some_and(|since| now.saturating_sub(*since) >= gone_ms)
                    {
                        "its bus is gone"
                    } else {
                        return None;
                    };
                    Some((bus.clone(), pin.passenger, why))
                })
                .collect();
            for (bus, passenger, why) in dropped {
                pinning.by_bus.remove(&bus);
                if !why.is_empty() {
                    events.push((
                        "pin_released",
                        bus.clone(),
                        serde_json::json!({"passenger": passenger.to_string(), "bus": bus, "why": why}),
                    ));
                }
            }
            let waiting: Vec<Starved> = queued
                .iter()
                .filter(|r| {
                    now.saturating_sub(r.passenger.created_at_ms) >= after_ms
                        && r.passenger
                            .reason
                            .as_deref()
                            .is_none_or(|why| why.starts_with("number "))
                        && !pinning
                            .by_bus
                            .values()
                            .any(|p| p.passenger == r.passenger.id)
                })
                .filter_map(|r| {
                    let can_hold: Vec<usize> = self
                        .can_hold(&slots, &queues, &r.passenger)
                        .into_iter()
                        .filter(|b| {
                            borrowers.get(&slots[*b].id).copied().unwrap_or(0) == 0
                                && clear_at
                                    .get(&slots[*b].id)
                                    .is_none_or(|until| *until <= now)
                        })
                        .collect();
                    let load =
                        self.pin_load(&r.passenger, self.is_heavy(&r.passenger.request), now);
                    let want = ResourceRequest {
                        nano_cpus: load.cpu,
                        memory_bytes: load.memory,
                    };
                    let fits_now = can_hold.iter().any(|b| {
                        let n = &slots[*b];
                        !n.parked && want.fits(&n.free) && r.passenger.request.gpus <= n.gpus_free
                    });
                    (!can_hold.is_empty() && !fits_now).then_some(Starved {
                        id: r.passenger.id,
                        created: r.passenger.created_at_ms,
                        load,
                        can_hold,
                    })
                })
                .collect();
            events.extend(assign(
                &mut pinning,
                &waiting,
                &slots,
                &occupants,
                now,
                after_ms,
                gain,
            ));
        }
        let loads: Vec<(TicketId, Load)> = queued
            .iter()
            .filter(|r| {
                pinning
                    .by_bus
                    .values()
                    .any(|p| p.passenger == r.passenger.id)
            })
            .map(|r| {
                (
                    r.passenger.id,
                    self.pin_load(&r.passenger, self.is_heavy(&r.passenger.request), now),
                )
            })
            .collect();
        let mut pinned = pinned_of(&pinning, &slots, &occupants, &loads, now, drain_ms);
        let pinned_ids: HashSet<TicketId> = pinned.iter().map(|p| p.passenger).collect();
        queued.sort_by_key(|r| !pinned_ids.contains(&r.passenger.id));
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
            let boarder_end = hard_end(&passenger, None, now);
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
                slots
                    .iter()
                    .filter(|n| !n.parked)
                    .find(|n| n.id == *holder)
                    .is_none_or(|n| {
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
                    .filter(|(_, n)| {
                        !n.parked && outstanding < ceiling && arches.contains(&n.platform.arch)
                    })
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
                        n.barrier.is_none_or(|(shadow, spare)| {
                            ends(&passenger) <= shadow || want.fits(&spare)
                        })
                    })
                    .filter(|(i, _)| {
                        boarding_spares(
                            &pinned,
                            &slots,
                            *i,
                            &Load::new(&passenger.request, want, heavy),
                            passenger.id,
                            boarder_end,
                        )
                        .is_ok()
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
                .find(|h| slots.iter().any(|n| !n.parked && n.id == **h))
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
                            if n.parked
                                || !arches.contains(&n.platform.arch)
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
                let can_hold: Vec<usize> = if pins_on {
                    self.can_hold(&slots, &queues, &passenger)
                        .into_iter()
                        .filter(|b| clearing(&slots[*b]).is_none())
                        .collect()
                } else {
                    Vec::new()
                };
                let waits_for_room =
                    !held_by_cap && holder_waited_for.is_none() && !can_hold.is_empty();
                if waits_for_room {
                    starved.push(Starved {
                        id: passenger.id,
                        created: passenger.created_at_ms,
                        load: self.pin_load(&passenger, heavy, now),
                        can_hold,
                    });
                }
                waiting += 1;
                let mut reason =
                    format!("number {waiting} in the queue, waiting for room on a bus");
                for (ni, n) in slots
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| !n.parked && arches.contains(&n.platform.arch))
                {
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
                    if let Err(q) = boarding_spares(
                        &pinned,
                        &slots,
                        ni,
                        &Load::new(&passenger.request, want, heavy),
                        passenger.id,
                        boarder_end,
                    ) {
                        let head = &pinned[q];
                        let phrase = match &head.start {
                            Some(start) => format!(
                                "; would still be on {} when {} starts at {}",
                                slots[head.seat].name,
                                head.short,
                                hhmm(start.at)
                            ),
                            None => format!(
                                "; leaves room on {} for {}, which has no start time yet",
                                slots[head.seat].name, head.short
                            ),
                        };
                        if !reason.contains(&phrase) {
                            reason.push_str(&phrase);
                        }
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
                if pins_on
                    && waits_for_room
                    && !pinned.iter().any(|p| p.passenger == passenger.id)
                    && now.saturating_sub(passenger.created_at_ms) < after_ms
                {
                    reason.push_str(&format!(
                        "; gets a pin at {} if it still waits",
                        hhmm(ms(passenger.created_at_ms.saturating_add(after_ms)))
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
            let boarded = Load::new(&passenger.request, want, heavy);
            if let Ok(changed) =
                boarding_spares(&pinned, &slots, i, &boarded, passenger.id, boarder_end)
            {
                for (q, spare) in changed {
                    pinned[q].spare = spare;
                }
            }
            if let Some(head) = pinned
                .iter()
                .find(|p| p.seat == i && p.passenger != passenger.id)
            {
                let how = match &head.start {
                    Some(start) if boarder_end <= start.at => "ends before",
                    Some(_) => "fits beside",
                    None => "no start time yet",
                };
                events.push((
                    "boarded_ahead",
                    slots[i].id.clone(),
                    serde_json::json!({"passenger": passenger.id.to_string(), "bus": slots[i].id, "pinned": head.passenger.to_string(), "how": how}),
                ));
            }
            occupants.push(Occupant {
                load: boarded,
                bus: Some(slots[i].id.clone()),
                disk_key: Some(slots[i].disk_key.clone()),
                hard_end: boarder_end,
                expected_end: self
                    .expected_run_ms(&passenger.request)
                    .map(|run| ms(now) + run),
            });
            let bus = &mut slots[i];
            bus.free = minus(bus.free, want);
            bus.disk_free = bus.disk_free.map(|f| f.saturating_sub(disk.unwrap_or(0)));
            bus.gpus_free = bus.gpus_free.saturating_sub(gpus);
            bus.passengers += 1;
            if let Some((shadow, spare)) = &mut bus.barrier {
                if ends(&passenger) > *shadow {
                    *spare = minus(*spare, want);
                }
            }
            bus.held.push((want, ends(&passenger)));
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
        if pins_on {
            let placed_now: HashSet<TicketId> = places.iter().map(|(p, _)| p.id).collect();
            let waiting_now: HashSet<TicketId> = starved.iter().map(|s| s.id).collect();
            let dropped: Vec<(String, TicketId, bool)> = pinning
                .by_bus
                .iter()
                .filter_map(|(bus, pin)| {
                    if placed_now.contains(&pin.passenger) {
                        Some((bus.clone(), pin.passenger, false))
                    } else if !waiting_now.contains(&pin.passenger) {
                        Some((bus.clone(), pin.passenger, true))
                    } else {
                        None
                    }
                })
                .collect();
            for (bus, passenger, waited) in dropped {
                pinning.by_bus.remove(&bus);
                if waited {
                    events.push((
                        "pin_released",
                        bus.clone(),
                        serde_json::json!({"passenger": passenger.to_string(), "bus": bus, "why": "no longer waiting for room"}),
                    ));
                }
            }
            events.extend(rebalance(
                &mut pinning,
                &starved,
                &slots,
                &occupants,
                now,
                gain,
            ));
            events.extend(assign(
                &mut pinning,
                &starved,
                &slots,
                &occupants,
                now,
                after_ms,
                gain,
            ));
            events.extend(refresh(
                &mut pinning,
                &starved,
                &slots,
                &occupants,
                now,
                margin_ms,
            ));
        }
        *lock(&self.pins) = pinning;
        let moved = self.journal_dispatch(&waits, &places, &made_whole)?;
        for (kind, subject, detail) in events {
            self.audit("coordinator", kind, &subject, detail);
        }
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
}
