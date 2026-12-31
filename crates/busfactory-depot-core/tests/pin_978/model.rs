#![allow(dead_code)]

use busfactory_depot_core::pin::{
    boarding, choose_bus, guaranteed_start, hard_end, Holder as PinHolder, Limit, Start,
};

pub const MARGIN: i64 = 180;
pub const STARVATION: i64 = 3600;
pub const DRAIN_AFTER: i64 = 1800;
pub const QUEUE_TIMEOUT: i64 = 14400;
pub const START_TIMEOUT: i64 = 600;

#[derive(Clone, Copy)]
pub struct Want {
    pub cpu: u32,
    pub heavy: u32,
}

#[derive(Clone)]
pub struct Bus {
    pub arch: &'static str,
    pub cpu: u32,
    pub heavy_slots: u32,
    pub outside_cpu: u32,
}

#[derive(Clone)]
pub struct Holder {
    pub bus: usize,
    pub want: Want,
    pub started_at: Option<i64>,
    pub placed_at: i64,
    pub timeout: i64,
}

#[derive(Clone)]
pub struct Cand {
    pub id: u32,
    pub arch: &'static str,
    pub want: Want,
    pub timeout: i64,
    pub high: bool,
    pub arrived: i64,
}

#[derive(Default)]
pub struct Plan {
    pub placed: Vec<(u32, usize)>,
    pub pins: Vec<(u32, usize, i64)>,
}

impl Plan {
    pub fn bus_of(&self, id: u32) -> Option<usize> {
        self.placed.iter().find(|p| p.0 == id).map(|p| p.1)
    }

    pub fn pin_of(&self, id: u32) -> Option<(usize, i64)> {
        self.pins.iter().find(|p| p.0 == id).map(|p| (p.1, p.2))
    }
}

fn free_cpu(bus: &Bus, b: usize, held: &[Holder]) -> u32 {
    let used: u32 = held.iter().filter(|h| h.bus == b).map(|h| h.want.cpu).sum();
    bus.cpu.saturating_sub(bus.outside_cpu + used)
}

fn free_heavy(bus: &Bus, b: usize, held: &[Holder]) -> u32 {
    let used: u32 = held
        .iter()
        .filter(|h| h.bus == b)
        .map(|h| h.want.heavy)
        .sum();
    bus.heavy_slots.saturating_sub(used)
}

fn want_vec(w: Want) -> Vec<u64> {
    vec![w.cpu as u64, w.heavy as u64]
}

fn limits(bus: &Bus) -> Vec<Limit> {
    vec![
        Limit {
            capacity: bus.cpu.saturating_sub(bus.outside_cpu) as u64,
            spareable: true,
        },
        Limit {
            capacity: bus.heavy_slots as u64,
            spareable: false,
        },
    ]
}

fn pin_holders(b: usize, held: &[Holder]) -> Vec<PinHolder> {
    held.iter()
        .filter(|h| h.bus == b)
        .map(|h| PinHolder {
            want: want_vec(h.want),
            hard_end: Some(hard_end(
                h.started_at,
                h.placed_at,
                START_TIMEOUT,
                h.timeout,
                MARGIN,
            )),
            expected_end: None,
        })
        .collect()
}

struct BusPin {
    id: u32,
    at: i64,
    spare: Vec<u64>,
}

pub fn dispatch(pins: bool, buses: &[Bus], holders: &[Holder], queue: &[Cand], now: i64) -> Plan {
    dispatch_from(pins, &[], buses, holders, queue, now)
}

pub fn dispatch_from(
    pins: bool,
    previous: &[(u32, usize)],
    buses: &[Bus],
    holders: &[Holder],
    queue: &[Cand],
    now: i64,
) -> Plan {
    let mut held = holders.to_vec();
    let mut order: Vec<&Cand> = queue.iter().collect();
    order.sort_by_key(|c| (!c.high, c.arrived, c.id));
    order.sort_by_key(|c| !previous.iter().any(|p| p.0 == c.id));
    let mut plan = Plan::default();
    let mut bus_pin: Vec<Option<BusPin>> = buses.iter().map(|_| None).collect();
    if pins {
        for (id, b) in previous {
            let Some(c) = queue.iter().find(|c| c.id == *id) else {
                continue;
            };
            if let Some(s) = guaranteed_start(
                &limits(&buses[*b]),
                &pin_holders(*b, &held),
                &want_vec(c.want),
                now,
            ) {
                plan.pins.push((c.id, *b, s.at));
                bus_pin[*b] = Some(BusPin {
                    id: c.id,
                    at: s.at,
                    spare: s.spare,
                });
            }
        }
    }
    for c in order {
        let own = bus_pin
            .iter()
            .position(|p| p.as_ref().map_or(false, |p| p.id == c.id));
        let tries: Vec<usize> = own
            .into_iter()
            .chain((0..buses.len()).filter(|b| Some(*b) != own))
            .collect();
        let mut picked = None;
        for b in tries {
            let bus = &buses[b];
            if bus.arch != c.arch
                || free_cpu(bus, b, &held) < c.want.cpu
                || free_heavy(bus, b, &held) < c.want.heavy
            {
                continue;
            }
            if pins {
                if let Some(p) = bus_pin[b].as_mut() {
                    if p.id != c.id
                        && boarding(
                            p.at,
                            &mut p.spare,
                            &want_vec(c.want),
                            now + c.timeout + MARGIN,
                            None,
                            MARGIN,
                        )
                        .is_none()
                    {
                        continue;
                    }
                }
            }
            picked = Some(b);
            break;
        }
        if let Some(b) = picked {
            for p in bus_pin.iter_mut() {
                if p.as_ref().map_or(false, |p| p.id == c.id) {
                    *p = None;
                }
            }
            plan.pins.retain(|p| p.0 != c.id);
            held.push(Holder {
                bus: b,
                want: c.want,
                started_at: None,
                placed_at: now,
                timeout: c.timeout,
            });
            plan.placed.push((c.id, b));
            continue;
        }
        if !pins || own.is_some() {
            continue;
        }
        let options: Vec<(usize, Start)> = buses
            .iter()
            .enumerate()
            .filter(|(b, bus)| bus.arch == c.arch && bus_pin[*b].is_none())
            .filter_map(|(b, bus)| {
                guaranteed_start(&limits(bus), &pin_holders(b, &held), &want_vec(c.want), now)
                    .map(|s| (b, s))
            })
            .collect();
        if let Some(b) = choose_bus(&options, None, 0) {
            let s = options.into_iter().find(|o| o.0 == b).unwrap().1;
            plan.pins.push((c.id, b, s.at));
            bus_pin[b] = Some(BusPin {
                id: c.id,
                at: s.at,
                spare: s.spare,
            });
        }
    }
    plan
}

#[derive(Clone)]
pub struct Job {
    pub cand: Cand,
    pub run: i64,
    pub big: bool,
}

pub struct Rec {
    pub id: u32,
    pub big: bool,
    pub cpu: u32,
    pub arrived: i64,
    pub start: Option<i64>,
    pub end: i64,
    pub expired: Option<i64>,
    pub first_pin: Option<i64>,
}

pub fn run(pins: bool, buses: &[Bus], jobs: &[Job], horizon: i64) -> Vec<Rec> {
    let mut recs: Vec<Rec> = jobs
        .iter()
        .map(|j| Rec {
            id: j.cand.id,
            big: j.big,
            cpu: j.cand.want.cpu,
            arrived: j.cand.arrived,
            start: None,
            end: 0,
            expired: None,
            first_pin: None,
        })
        .collect();
    let mut arrived = 0;
    let mut queue: Vec<Cand> = Vec::new();
    let mut running: Vec<(Holder, usize, i64)> = Vec::new();
    let mut pinned: Vec<(u32, usize)> = Vec::new();
    loop {
        let next_arrival = jobs.get(arrived).map_or(i64::MAX, |j| j.cand.arrived);
        let next_end = running.iter().map(|r| r.2).min().unwrap_or(i64::MAX);
        let next_expiry = queue
            .iter()
            .map(|c| c.arrived + QUEUE_TIMEOUT)
            .min()
            .unwrap_or(i64::MAX);
        let now = next_arrival.min(next_end).min(next_expiry);
        if now > horizon {
            break;
        }
        running.retain(|r| r.2 > now);
        queue.retain(|c| {
            if c.arrived + QUEUE_TIMEOUT <= now {
                recs[c.id as usize].expired = Some(now);
                false
            } else {
                true
            }
        });
        while jobs.get(arrived).map_or(false, |j| j.cand.arrived <= now) {
            queue.push(jobs[arrived].cand.clone());
            arrived += 1;
        }
        let holders: Vec<Holder> = running.iter().map(|r| r.0.clone()).collect();
        let plan = dispatch_from(pins, &pinned, buses, &holders, &queue, now);
        pinned = plan.pins.iter().map(|p| (p.0, p.1)).collect();
        for (id, _, s) in &plan.pins {
            recs[*id as usize].first_pin.get_or_insert(*s);
        }
        for (id, b) in plan.placed {
            let job = &jobs[id as usize];
            let end = now + job.run.min(job.cand.timeout);
            recs[id as usize].start = Some(now);
            recs[id as usize].end = end;
            queue.retain(|c| c.id != id);
            running.push((
                Holder {
                    bus: b,
                    want: job.cand.want,
                    started_at: Some(now),
                    placed_at: now,
                    timeout: job.cand.timeout,
                },
                id as usize,
                end,
            ));
        }
    }
    recs
}
