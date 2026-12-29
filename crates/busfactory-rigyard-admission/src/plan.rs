use std::collections::{BTreeMap, BTreeSet};

use busfactory_rigyard_journal::schema::Priority;
use uuid::Uuid;

use crate::model::{Constraint, Fairness, Limits, Probe, Reason, Refusal, Request, Tick, Who};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub reservation_id: String,
    pub nano_cpus: u64,
    pub memory_bytes: u64,
    pub slots: u32,
    pub gpus: u32,
    pub devices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostState {
    pub id: String,
    pub aliases: BTreeSet<String>,
    pub probe: Probe,
    pub failure: Option<(Tick, String)>,
    pub limits: Limits,
    pub held: Vec<Held>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub job_id: Uuid,
    pub attempt: u32,
    pub seq: u64,
    pub who: Who,
    pub priority: Priority,
    pub request: Request,
    pub enqueued: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct World {
    pub fairness: Fairness,
    pub hosts: Vec<HostState>,
    pub unresolved: BTreeMap<String, Option<(Tick, String)>>,
    pub waiting: Vec<Waiting>,
    pub usage: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub host_id: String,
    pub limit_in_force: u32,
    pub running_before: u32,
    pub nano_cpus_before: u64,
    pub allowed_nano_cpus: u64,
    pub memory_before: u64,
    pub allowed_memory: u64,
    pub gpus_before: u32,
    pub gpus_have: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Admit(Grant),
    Wait(Reason),
    Refuse(Vec<Refusal>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub job_id: Uuid,
    pub attempt: u32,
    pub decision: Decision,
}

enum Judged {
    Blocked(Reason),
    Impossible(Vec<Constraint>),
    Open(Result<Grant, Reason>),
}

pub fn usage_keys(who: &Who) -> [String; 3] {
    [
        format!("p:{}", who.project),
        format!("u:{}/{}", who.project, who.principal),
        format!("a:{}/{}/{}", who.project, who.principal, who.agent),
    ]
}

pub fn weight(request: &Request) -> u64 {
    const GIB: u64 = 1 << 30;
    const NANO: u64 = 1_000_000_000;
    u64::from(request.slots)
        .max(request.nano_cpus.div_ceil(NANO))
        .max(request.memory_bytes.div_ceil(GIB))
        .max(1)
}

fn is_aged(waiting: &Waiting, fairness: &Fairness, now: Tick) -> bool {
    now.saturating_sub(waiting.enqueued) >= fairness.aging_ticks
}

pub fn blocked(host: &HostState, now: Tick) -> Option<Reason> {
    if let Some((tick, error)) = &host.failure {
        return Some(Reason::ProbeFailed {
            tick: *tick,
            error: error.clone(),
        });
    }
    let age = now.saturating_sub(host.probe.taken);
    (age > host.limits.max_probe_age).then_some(Reason::ProbeStale {
        age,
        max: host.limits.max_probe_age,
    })
}

pub fn reservation_id(job_id: Uuid, attempt: u32) -> String {
    format!("{job_id}/{attempt}")
}

pub fn plan(world: &World, now: Tick) -> Vec<Verdict> {
    let mut hosts = world.hosts.clone();
    let mut usage = world.usage.clone();
    let mut remaining: Vec<&Waiting> = world.waiting.iter().collect();
    let mut closed: BTreeMap<String, (Uuid, Tick)> = BTreeMap::new();
    let mut verdicts = Vec::with_capacity(remaining.len());

    while !remaining.is_empty() {
        let fairness = &world.fairness;
        let key = |w: &Waiting| {
            if is_aged(w, fairness, now) {
                return (0u8, w.enqueued, 0u8, 0u8, 0u64, 0u64, 0u64, w.seq);
            }
            let [project, principal, agent] = usage_keys(&w.who);
            let used = |key: &String| usage.get(key).copied().unwrap_or(0);
            let rank = match w.priority {
                Priority::Low => 0u8,
                Priority::Normal => 1,
                Priority::High => 2,
            };
            let small = w.request.nano_cpus <= fairness.small_nano_cpus
                && w.request.memory_bytes <= fairness.small_memory_bytes;
            (
                1,
                0,
                2 - rank,
                u8::from(!small),
                used(&project),
                used(&principal),
                used(&agent),
                w.seq,
            )
        };
        let at = remaining
            .iter()
            .enumerate()
            .min_by_key(|(_, w)| key(w))
            .map_or(0, |(i, _)| i);
        let waiting = remaining.remove(at);
        let (decision, busy_hosts) = 'decide: {
            let request = &waiting.request;
            let candidates: Vec<&HostState> = match &request.host {
                Some(alias) => hosts.iter().filter(|h| h.aliases.contains(alias)).collect(),
                None => hosts.iter().collect(),
            };
            if candidates.is_empty() {
                let reason = match &request.host {
                    Some(alias) => match world.unresolved.get(alias) {
                        Some(Some((tick, error))) => Reason::ProbeFailed {
                            tick: *tick,
                            error: error.clone(),
                        },
                        _ => Reason::NeverProbed {
                            alias: alias.clone(),
                        },
                    },
                    None => Reason::NoHost,
                };
                break 'decide (Decision::Wait(reason), Vec::new());
            }

            let judged: Vec<(&HostState, Judged)> = candidates
                .into_iter()
                .map(|host| {
                    let outcome = 'judge: {
                        if let Some(reason) = blocked(host, now) {
                            break 'judge Judged::Blocked(reason);
                        }
                        let probe = &host.probe;
                        let limits = &host.limits;
                        let allowed_cpu = probe.nano_cpus.saturating_sub(limits.headroom_nano_cpus);
                        let allowed_memory = probe
                            .memory_bytes
                            .saturating_sub(limits.headroom_memory_bytes);

                        let mut broken = Vec::new();
                        for label in &request.requires {
                            if !probe.labels.contains(label) {
                                broken.push(Constraint::Label {
                                    name: label.clone(),
                                });
                            }
                        }
                        for device in &request.devices {
                            if !probe.devices.contains(device) {
                                broken.push(Constraint::Device {
                                    name: device.clone(),
                                });
                            }
                        }
                        if request.gpus > probe.gpus {
                            broken.push(Constraint::Gpus {
                                need: request.gpus,
                                have: probe.gpus,
                            });
                        }
                        if limits.slots > 0 && request.slots > limits.slots {
                            broken.push(Constraint::Slots {
                                need: request.slots,
                                limit: limits.slots,
                            });
                        }
                        if request.nano_cpus > allowed_cpu {
                            broken.push(Constraint::Cpu {
                                need: request.nano_cpus,
                                allowed: allowed_cpu,
                            });
                        }
                        if request.memory_bytes > allowed_memory {
                            broken.push(Constraint::Memory {
                                need: request.memory_bytes,
                                allowed: allowed_memory,
                            });
                        }
                        if !broken.is_empty() {
                            break 'judge Judged::Impossible(broken);
                        }

                        let in_use: u32 = host.held.iter().map(|h| h.slots).sum();
                        let cpu_held: u64 = host.held.iter().map(|h| h.nano_cpus).sum();
                        let memory_held: u64 = host.held.iter().map(|h| h.memory_bytes).sum();
                        let gpus_held: u32 = host.held.iter().map(|h| h.gpus).sum();
                        let busy = if limits.slots == 0 {
                            Some(Reason::Paused)
                        } else if in_use > limits.slots {
                            Some(Reason::SlotsOverLimit {
                                in_use,
                                limit: limits.slots,
                            })
                        } else if in_use + request.slots > limits.slots {
                            Some(Reason::SlotsFull {
                                in_use,
                                limit: limits.slots,
                            })
                        } else if request.nano_cpus > allowed_cpu.saturating_sub(cpu_held) {
                            Some(Reason::CpuBusy {
                                need: request.nano_cpus,
                                free: allowed_cpu.saturating_sub(cpu_held),
                            })
                        } else if request.memory_bytes > allowed_memory.saturating_sub(memory_held)
                        {
                            Some(Reason::MemoryBusy {
                                need: request.memory_bytes,
                                free: allowed_memory.saturating_sub(memory_held),
                            })
                        } else if request.gpus > probe.gpus.saturating_sub(gpus_held) {
                            Some(Reason::GpusBusy {
                                need: request.gpus,
                                free: probe.gpus.saturating_sub(gpus_held),
                            })
                        } else {
                            request.devices.iter().find_map(|device| {
                                host.held
                                    .iter()
                                    .find(|h| h.devices.contains(device))
                                    .map(|h| Reason::DeviceBusy {
                                        name: device.clone(),
                                        holder: h.reservation_id.clone(),
                                    })
                            })
                        };
                        Judged::Open(match busy {
                            Some(reason) => Err(reason),
                            None => Ok(Grant {
                                host_id: host.id.clone(),
                                limit_in_force: limits.slots,
                                running_before: in_use,
                                nano_cpus_before: cpu_held,
                                allowed_nano_cpus: allowed_cpu,
                                memory_before: memory_held,
                                allowed_memory,
                                gpus_before: gpus_held,
                                gpus_have: probe.gpus,
                            }),
                        })
                    };
                    let verdict = match outcome {
                        Judged::Open(open) => match closed.get(&host.id) {
                            Some((job, since)) if *job != waiting.job_id => {
                                Judged::Open(Err(Reason::HeldForAged {
                                    job: *job,
                                    age: now.saturating_sub(*since),
                                }))
                            }
                            _ => Judged::Open(open),
                        },
                        other => other,
                    };
                    (host, verdict)
                })
                .collect();

            let mut best: Option<(u64, &Grant)> = None;
            for (_, verdict) in &judged {
                if let Judged::Open(Ok(grant)) = verdict {
                    let left = grant
                        .allowed_memory
                        .saturating_sub(grant.memory_before)
                        .saturating_sub(request.memory_bytes);
                    if best.is_none_or(|(score, _)| left > score) {
                        best = Some((left, grant));
                    }
                }
            }
            if let Some((_, grant)) = best {
                break 'decide (Decision::Admit(grant.clone()), Vec::new());
            }

            if judged
                .iter()
                .all(|(_, v)| matches!(v, Judged::Impossible(_)))
            {
                let refusals = judged
                    .iter()
                    .flat_map(|(host, v)| match v {
                        Judged::Impossible(list) => list
                            .iter()
                            .map(|c| Refusal {
                                host: host.id.clone(),
                                constraint: c.clone(),
                            })
                            .collect::<Vec<_>>(),
                        _ => Vec::new(),
                    })
                    .collect();
                break 'decide (Decision::Refuse(refusals), Vec::new());
            }

            let busy_hosts: Vec<String> = judged
        .iter()
        .filter(
            |(_, v)| matches!(v, Judged::Open(Err(r)) if !matches!(r, Reason::HeldForAged { .. })),
        )
        .map(|(h, _)| h.id.clone())
        .collect();
            let first_busy = judged.iter().find_map(|(_, v)| match v {
                Judged::Open(Err(reason)) => Some(reason.clone()),
                _ => None,
            });
            if let Some(reason) = first_busy {
                break 'decide (Decision::Wait(reason), busy_hosts);
            }
            let blocked = judged
                .iter()
                .find_map(|(_, v)| match v {
                    Judged::Blocked(reason) => Some(reason.clone()),
                    _ => None,
                })
                .unwrap_or(Reason::NoHost);
            (Decision::Wait(blocked), Vec::new())
        };
        match &decision {
            Decision::Admit(grant) => {
                if let Some(host) = hosts.iter_mut().find(|h| h.id == grant.host_id) {
                    host.held.push(Held {
                        reservation_id: reservation_id(waiting.job_id, waiting.attempt),
                        nano_cpus: waiting.request.nano_cpus,
                        memory_bytes: waiting.request.memory_bytes,
                        slots: waiting.request.slots,
                        gpus: waiting.request.gpus,
                        devices: waiting.request.devices.clone(),
                    });
                }
                for key in usage_keys(&waiting.who) {
                    *usage.entry(key).or_insert(0) += weight(&waiting.request);
                }
            }
            Decision::Wait(_) if is_aged(waiting, &world.fairness, now) => {
                for host in busy_hosts {
                    closed
                        .entry(host)
                        .or_insert((waiting.job_id, waiting.enqueued));
                }
            }
            _ => {}
        }
        verdicts.push(Verdict {
            job_id: waiting.job_id,
            attempt: waiting.attempt,
            decision,
        });
    }
    verdicts
}
