#![allow(dead_code)]

pub const MARGIN: i64 = 180;
pub const STARVATION: i64 = 3600;
pub const DRAIN_AFTER: i64 = 1800;
pub const QUEUE_TIMEOUT: i64 = 14400;
pub const RUNNER_GRACE: i64 = 1800;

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

pub fn dispatch(pins: bool, buses: &[Bus], holders: &[Holder], queue: &[Cand], now: i64) -> Plan {
    let mut held = holders.to_vec();
    let mut order: Vec<&Cand> = queue.iter().collect();
    order.sort_by_key(|c| (!c.high, c.arrived, c.id));
    let mut plan = Plan::default();
    let mut barrier: Option<(usize, i64, u32)> = None;
    let mut waiting = false;
    for c in order {
        let mut picked = None;
        for (b, bus) in buses.iter().enumerate() {
            if bus.arch != c.arch
                || free_cpu(bus, b, &held) < c.want.cpu
                || free_heavy(bus, b, &held) < c.want.heavy
            {
                continue;
            }
            if pins {
                if let Some((bb, shadow, spare)) = barrier.as_mut() {
                    if *bb == b {
                        let ends = now + c.timeout + RUNNER_GRACE;
                        if ends <= *shadow {
                        } else if c.want.cpu <= *spare {
                            *spare -= c.want.cpu;
                        } else {
                            continue;
                        }
                    }
                }
            }
            picked = Some(b);
            break;
        }
        if let Some(b) = picked {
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
        if !pins || waiting {
            continue;
        }
        waiting = true;
        let mut best: Option<(usize, i64, u32)> = None;
        for (b, bus) in buses.iter().enumerate() {
            if bus.arch != c.arch || c.want.cpu > bus.cpu {
                continue;
            }
            let mut ends: Vec<(i64, u32)> = held
                .iter()
                .filter(|h| h.bus == b)
                .map(|h| {
                    (
                        h.started_at.unwrap_or(now) + h.timeout + RUNNER_GRACE,
                        h.want.cpu,
                    )
                })
                .collect();
            ends.sort();
            let mut room = free_cpu(bus, b, &held);
            let mut shadow = if room >= c.want.cpu { Some(now) } else { None };
            for (end, cpu) in ends {
                if shadow.is_some() {
                    break;
                }
                room += cpu;
                if room >= c.want.cpu {
                    shadow = Some(end);
                }
            }
            if let Some(s) = shadow {
                if best.map_or(true, |x| s < x.1) {
                    best = Some((b, s, room - c.want.cpu));
                }
            }
        }
        if let Some((b, s, spare)) = best {
            barrier = Some((b, s, spare));
            plan.pins.push((c.id, b, s));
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
        let plan = dispatch(pins, buses, &holders, &queue, now);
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
