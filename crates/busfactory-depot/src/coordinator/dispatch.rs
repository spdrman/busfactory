use super::*;

impl Coordinator {
    pub(super) async fn dispatch(&self, buses: &[BusInfo]) -> Result<(), DepotError> {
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
                            format_bytes(wanted),
                            format_bytes(free)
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
}
