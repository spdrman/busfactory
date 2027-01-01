use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;

use busfactory_depot_core::api::{
    CacheDrop, CacheDropped, CacheKeyInfo, CacheLeftover, CacheOverBudget, CacheStatus,
};
use busfactory_depot_core::bus::Availability;
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::{DepotError, ErrorCode, PassengerState};

use std::sync::Arc;
use std::time::Duration;

use super::{lock, Coordinator};
use crate::auth::Principal;
use crate::cleanup::BusDocker;
use crate::store;

const DAY_MS: u64 = 86_400_000;
const SWEEP_EVERY_MS: u64 = 60_000;
const UNVERIFIED_AFTER_MS: u64 = 600_000;
const BUS_CALL: Duration = Duration::from_secs(15);

async fn within<T>(
    call: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(BUS_CALL, call)
        .await
        .unwrap_or_else(|_| Err(format!("no answer within {}s", BUS_CALL.as_secs())))
}

type Identity = (String, String, String);

fn identity(key: &CacheKeyInfo) -> Identity {
    (key.principal.clone(), key.platform.clone(), key.key.clone())
}

impl Coordinator {
    fn busy_keys(&self) -> Result<HashSet<Identity>, DepotError> {
        let states: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding() || *s == PassengerState::Queued)
            .collect();
        Ok(store::in_states(&*self.readers.get()?, &states)?
            .into_iter()
            .filter_map(|r| {
                let key = r.passenger.request.cache_key.clone()?;
                Some(
                    r.passenger
                        .request
                        .arches()
                        .into_iter()
                        .map(move |arch| {
                            (
                                r.passenger.principal.clone(),
                                arch.as_str().to_string(),
                                key.clone(),
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .flatten()
            .collect())
    }

    fn cache_budget(&self) -> (u64, u64) {
        let config = self.config();
        let max = parse_bytes(&config.cache.max_bytes_per_bus).unwrap_or(u64::MAX);
        (u64::from(config.cache.idle_days) * DAY_MS, max)
    }

    pub(super) fn engine_for(&self, hostname: &str) -> Option<Arc<dyn BusDocker>> {
        if let Some(engine) = lock(&self.janitor)
            .as_ref()
            .and_then(|janitor| janitor.buses.get(hostname).cloned())
        {
            return Some(engine);
        }
        let config = self.config();
        let url = config.fleet.bus_engines.get(hostname)?;
        crate::drivers::engine(hostname, url, &config.fleet.name)
    }

    pub(super) fn engine_hostnames(&self) -> Vec<String> {
        let mut names: Vec<String> = self.config().fleet.bus_engines.keys().cloned().collect();
        if let Some(janitor) = lock(&self.janitor).as_ref() {
            names.extend(janitor.buses.keys().cloned());
        }
        names.sort();
        names.dedup();
        names
    }

    async fn bus_hostname(&self, bus: &str) -> String {
        let buses = tokio::time::timeout(BUS_CALL, self.live_buses(None))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        buses
            .into_iter()
            .find(|w| w.id == bus)
            .map_or_else(|| bus.to_string(), |w| w.hostname)
    }

    async fn remove_copy(&self, bus: &str, volume: &str) -> Result<(), String> {
        let hostname = self.bus_hostname(bus).await;
        match self.engine_for(&hostname) {
            Some(engine) => within(engine.remove_volume(volume)).await,
            None => Err(format!(
                "neither [cleanup] docker_hosts nor fleet.bus_engines has an address for {hostname}, so {volume} stays"
            )),
        }
    }

    async fn leftover_volumes(&self, keys: &[CacheKeyInfo]) -> Vec<(String, String)> {
        let known: HashSet<(&str, &str)> = keys
            .iter()
            .flat_map(|k| &k.copies)
            .map(|c| (c.bus.as_str(), c.volume.as_str()))
            .collect();
        let buses = tokio::time::timeout(BUS_CALL, self.live_buses(None))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let mut found = Vec::new();
        for hostname in self.engine_hostnames() {
            let Some(engine) = self.engine_for(&hostname) else {
                continue;
            };
            let id = buses
                .iter()
                .find(|w| w.hostname == hostname)
                .map_or(hostname.clone(), |w| w.id.clone());
            for volume in within(engine.keep_volumes()).await.unwrap_or_default() {
                if !known.contains(&(id.as_str(), volume.name.as_str())) {
                    found.push((id.clone(), volume.name));
                }
            }
        }
        found
    }

    pub async fn cache_upkeep(&self) -> Result<(), DepotError> {
        let _one_at_a_time = self.upkeep.lock().await;
        for step in [
            self.forge_poll().await,
            self.destroy_step().await,
            self.cache_sweep().await,
        ] {
            if let Err(e) = step {
                tracing::warn!(error = %e, "cache upkeep failed");
            }
        }
        Ok(())
    }

    pub async fn cache_status(&self, who: &Principal) -> Result<CacheStatus, DepotError> {
        let busy = self.busy_keys()?;
        let mut keys = store::cache_overview(&*self.readers.get()?)?;
        for key in &mut keys {
            key.busy = busy.contains(&identity(key));
        }
        let (idle_ms, max_bytes) = self.cache_budget();
        let mut per_bus: BTreeMap<String, u64> = BTreeMap::new();
        for copy in keys.iter().flat_map(|k| &k.copies) {
            *per_bus.entry(copy.bus.clone()).or_default() += copy.bytes;
        }
        let leftovers = if who.operator {
            self.leftover_volumes(&keys)
                .await
                .into_iter()
                .map(|(bus, volume)| CacheLeftover { bus, volume })
                .collect()
        } else {
            Vec::new()
        };
        let over_budget = if who.operator {
            per_bus
                .into_iter()
                .filter(|(_, bytes)| *bytes > max_bytes)
                .map(|(bus, bytes)| CacheOverBudget {
                    bus,
                    bytes,
                    max_bytes,
                })
                .collect()
        } else {
            Vec::new()
        };
        keys.retain(|k| who.operator || k.principal == who.name);
        Ok(CacheStatus {
            keys,
            leftovers,
            over_budget,
            idle_days: u32::try_from(idle_ms / DAY_MS).unwrap_or(u32::MAX),
            max_bytes_per_bus: max_bytes,
            engine_buses: Some(self.engine_hostnames()),
        })
    }

    pub async fn cache_drop(
        &self,
        who: &Principal,
        drop: &CacheDrop,
    ) -> Result<CacheDropped, DepotError> {
        if let Some(bus) = &drop.forget_bus {
            return self.forget_bus(who, bus).await;
        }
        let (matching, busy) = self.select_drop(who, drop)?;
        if let Some(reason @ ("merged" | "closed")) = drop.reason.as_deref() {
            return self
                .start_destroy(&matching, reason, "command", &who.name)
                .await;
        }
        if let Some(key) = matching.iter().find(|k| busy.contains(&identity(k))) {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!("cache key {} has a passenger queued or running; cancel it or wait, then drop the key", key.key),
            ));
        }
        let (mut volumes, mut bytes) = (0u32, 0u64);
        let (mut dropped, mut skipped) = (Vec::new(), Vec::new());
        for key in matching {
            match self
                .drop_key(&who.name, "cache_drop", drop.reason.as_deref(), &key)
                .await
            {
                Ok((key_volumes, key_bytes)) => {
                    volumes += key_volumes;
                    bytes += key_bytes;
                    dropped.push(key.key);
                }
                Err(e) if drop.older_than_seconds.is_some() => {
                    skipped.push(format!("{}: {}", key.key, e.message));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(CacheDropped {
            keys: dropped,
            volumes,
            bytes,
            passengers_cancelled: 0,
            destroying: Vec::new(),
            skipped,
        })
    }

    pub fn cache_drop_plan(
        &self,
        who: &Principal,
        drop: &CacheDrop,
    ) -> Result<CacheDropped, DepotError> {
        if drop.forget_bus.is_some() {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                "forgetting a bus has no dry run",
            ));
        }
        let (mut matching, busy) = self.select_drop(who, drop)?;
        let mut passengers_cancelled = 0u32;
        if matches!(drop.reason.as_deref(), Some("merged" | "closed")) {
            matching.retain(|k| k.state != "destroying");
            for key in &matching {
                passengers_cancelled +=
                    u32::try_from(self.passengers_on(key)?.len()).unwrap_or(u32::MAX);
            }
        } else if let Some(key) = matching.iter().find(|k| busy.contains(&identity(k))) {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!("cache key {} has a passenger queued or running; cancel it or wait, then drop the key", key.key),
            ));
        }
        Ok(CacheDropped {
            volumes: u32::try_from(matching.iter().map(|k| k.copies.len()).sum::<usize>())
                .unwrap_or(u32::MAX),
            bytes: matching
                .iter()
                .flat_map(|k| &k.copies)
                .map(|c| c.bytes)
                .sum(),
            keys: matching.into_iter().map(|k| k.key).collect(),
            passengers_cancelled,
            destroying: Vec::new(),
            skipped: Vec::new(),
        })
    }

    fn select_drop(
        &self,
        who: &Principal,
        drop: &CacheDrop,
    ) -> Result<(Vec<CacheKeyInfo>, HashSet<Identity>), DepotError> {
        let by_age = drop.older_than_seconds.is_some();
        if drop.key.is_none() && drop.pr.is_none() && !by_age {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                "name the cache key, or the pull request number (with --repo when more than one repository uses the fleet), or --older-than",
            ));
        }
        if drop.pr.is_some() && drop.repo.is_none() {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                "a pull request number needs its repository (repo OWNER/NAME), the same number exists in every repository",
            ));
        }
        let busy = self.busy_keys()?;
        let unused_since = drop.older_than_seconds.map(|seconds| {
            self.clock
                .now_ms()
                .saturating_sub(seconds.saturating_mul(1000))
        });
        let mut matching: Vec<CacheKeyInfo> = store::cache_overview(&*self.readers.get()?)?
            .into_iter()
            .filter(|k| who.operator || k.principal == who.name)
            .filter(|k| drop.principal.as_ref().is_none_or(|p| &k.principal == p))
            .filter(|k| drop.platform.as_ref().is_none_or(|p| &k.platform == p))
            .filter(|k| unused_since.is_none_or(|since| k.last_used_ms < since))
            .filter(|k| drop.key.as_ref().is_none_or(|key| &k.key == key))
            .filter(|k| drop.pr.is_none_or(|pr| k.pr == Some(pr)))
            .filter(|k| {
                drop.repo
                    .as_ref()
                    .is_none_or(|repo| k.repo.as_ref() == Some(repo))
            })
            .collect();
        if by_age {
            matching.retain(|k| k.state != "destroying" && !busy.contains(&identity(k)));
        }
        if matching.is_empty() && !by_age {
            return Err(DepotError::new(ErrorCode::NotFound, "no such cache key"));
        }
        Ok((matching, busy))
    }

    async fn drop_key(
        &self,
        actor: &str,
        audit_kind: &str,
        reason: Option<&str>,
        key: &CacheKeyInfo,
    ) -> Result<(u32, u64), DepotError> {
        let (mut volumes, mut bytes) = (0u32, 0u64);
        for copy in &key.copies {
            self.remove_copy(&copy.bus, &copy.volume)
                .await
                .map_err(|why| {
                    DepotError::new(
                        ErrorCode::BackendError,
                        format!(
                            "could not remove {} on {}: {why}; the key stays, run the drop again",
                            copy.volume, copy.bus
                        ),
                    )
                })?;
            store::forget_cache_copy(
                &lock(&self.db),
                &key.principal,
                &key.platform,
                &key.key,
                &copy.bus,
            )?;
            volumes += 1;
            bytes += copy.bytes;
        }
        store::forget_cache_key(&lock(&self.db), &key.principal, &key.platform, &key.key)?;
        self.audit(
            actor,
            audit_kind,
            &key.key,
            serde_json::json!({
                "principal": key.principal,
                "platform": key.platform,
                "pr": key.pr,
                "repo": key.repo,
                "volumes": key.copies.iter().map(|c| format!("{}:{}", c.bus, c.volume)).collect::<Vec<_>>(),
                "bytes": key.copies.iter().map(|c| c.bytes).sum::<u64>(),
                "reason": reason,
            }),
        );
        Ok((volumes, bytes))
    }

    async fn forget_bus(&self, who: &Principal, bus: &str) -> Result<CacheDropped, DepotError> {
        if !who.operator {
            return Err(DepotError::new(
                ErrorCode::PermissionDenied,
                "only an operator forgets the cache copies of a bus",
            ));
        }
        let buses = tokio::time::timeout(BUS_CALL, self.live_buses(None))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let mut ids: Vec<String> = buses
            .iter()
            .filter(|w| w.id == bus || w.hostname.eq_ignore_ascii_case(bus))
            .map(|w| w.id.clone())
            .collect();
        ids.push(bus.to_string());
        ids.sort();
        ids.dedup();
        let mut gone = Vec::new();
        for id in &ids {
            gone.extend(store::forget_bus_copies(&lock(&self.db), id)?);
        }
        let known_bus = !buses.is_empty()
            && buses
                .iter()
                .any(|w| w.id == bus || w.hostname.eq_ignore_ascii_case(bus))
            || self
                .engine_hostnames()
                .iter()
                .any(|h| h.eq_ignore_ascii_case(bus));
        if gone.is_empty() && !known_bus {
            return Err(DepotError::new(
                ErrorCode::NotFound,
                format!("no cache copy sits on a bus called {bus}; give the bus's name or its swarm id as busfactory depot cache list shows it"),
            ));
        }
        store::mark_buses_forgotten(&lock(&self.db), &ids, self.clock.now_ms())?;
        self.audit(
            &who.name,
            "cache_forget_bus",
            bus,
            serde_json::json!({
                "copies": gone.iter().map(|(key, volume)| format!("{key}:{volume}")).collect::<Vec<_>>(),
            }),
        );
        Ok(CacheDropped {
            keys: gone.iter().map(|(key, _)| key.clone()).collect(),
            volumes: u32::try_from(gone.len()).unwrap_or(u32::MAX),
            bytes: 0,
            passengers_cancelled: 0,
            destroying: Vec::new(),
            skipped: Vec::new(),
        })
    }

    fn passengers_on(
        &self,
        key: &CacheKeyInfo,
    ) -> Result<Vec<(busfactory_depot_core::TicketId, PassengerState)>, DepotError> {
        let states: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding() || *s == PassengerState::Queued)
            .collect();
        Ok(store::in_states(&*self.readers.get()?, &states)?
            .into_iter()
            .filter(|r| {
                r.passenger.principal == key.principal
                    && r.passenger.request.cache_key.as_deref() == Some(key.key.as_str())
                    && r.passenger
                        .request
                        .arches()
                        .iter()
                        .any(|a| a.as_str() == key.platform)
            })
            .map(|r| (r.passenger.id, r.passenger.state))
            .collect())
    }

    async fn start_destroy(
        &self,
        keys: &[CacheKeyInfo],
        reason: &str,
        trigger: &str,
        actor: &str,
    ) -> Result<CacheDropped, DepotError> {
        let now = self.clock.now_ms();
        let (mut volumes, mut bytes, mut cancelled) = (0u32, 0u64, 0u32);
        let mut named = Vec::new();
        for key in keys.iter().filter(|k| k.state != "destroying") {
            let message = format!(
                "cache key destroyed: PR #{} {reason}",
                key.pr.map_or_else(|| key.key.clone(), |pr| pr.to_string())
            );
            store::begin_destroy(
                &lock(&self.db),
                &key.principal,
                &key.platform,
                &key.key,
                reason,
                now,
            )?;
            let owner = Principal {
                name: key.principal.clone(),
                operator: true,
            };
            let passengers = self.passengers_on(key)?;
            for (passenger, _) in &passengers {
                self.cancel_with(&owner, *passenger, Some(&message))?;
            }
            volumes += u32::try_from(key.copies.len()).unwrap_or(u32::MAX);
            bytes += key.copies.iter().map(|c| c.bytes).sum::<u64>();
            cancelled += u32::try_from(passengers.len()).unwrap_or(u32::MAX);
            named.push(key.key.clone());
            self.audit(
                actor,
                "cache_destroy_started",
                &key.key,
                serde_json::json!({
                    "principal": key.principal,
                    "platform": key.platform,
                    "pr": key.pr,
                    "repo": key.repo,
                    "reason": reason,
                    "trigger": trigger,
                    "volumes": key.copies.iter().map(|c| c.volume.clone()).collect::<Vec<_>>(),
                    "buses": key.copies.iter().map(|c| c.bus.clone()).collect::<Vec<_>>(),
                    "bytes": key.copies.iter().map(|c| c.bytes).sum::<u64>(),
                    "passengers_cancelled": passengers.iter().map(|(passenger, _)| passenger.to_string()).collect::<Vec<_>>(),
                }),
            );
        }
        self.wake.notify_one();
        self.destroy_step().await?;
        let destroying = store::cache_overview(&*self.readers.get()?)?
            .into_iter()
            .filter(|left| keys.iter().any(|k| identity(k) == identity(left)))
            .map(|left| left.key)
            .collect();
        Ok(CacheDropped {
            keys: named,
            volumes,
            bytes,
            passengers_cancelled: cancelled,
            destroying,
            skipped: Vec::new(),
        })
    }

    pub(super) async fn destroy_step(&self) -> Result<(), DepotError> {
        let pending = store::destroying_keys(&*self.readers.get()?)?;
        if pending.is_empty() {
            return Ok(());
        }
        let busy = self.busy_keys()?;
        let overview = store::cache_overview(&*self.readers.get()?)?;
        for (principal, platform, key, reason) in pending {
            let Some(info) = overview
                .iter()
                .find(|k| k.principal == principal && k.platform == platform && k.key == key)
            else {
                continue;
            };
            let owner = Principal {
                name: principal.clone(),
                operator: true,
            };
            let message = format!(
                "cache key destroyed: PR #{} {reason}",
                info.pr.map_or_else(|| key.clone(), |pr| pr.to_string())
            );
            for (passenger, state) in self.passengers_on(info)? {
                if state != PassengerState::CancelRequested {
                    self.cancel_with(&owner, passenger, Some(&message))?;
                }
            }
            if busy.contains(&(principal.clone(), platform.clone(), key.clone())) {
                continue;
            }
            let mut left = 0;
            let mut unverified: Vec<String> = Vec::new();
            for copy in &info.copies {
                match self.remove_copy(&copy.bus, &copy.volume).await {
                    Ok(()) => {
                        store::forget_cache_copy(
                            &lock(&self.db),
                            &principal,
                            &platform,
                            &key,
                            &copy.bus,
                        )?;
                    }
                    Err(why) => {
                        left += 1;
                        tracing::warn!(key = %key, bus = %copy.bus, volume = %copy.volume, "cache copy not destroyed yet: {why}");
                    }
                }
            }
            if left == 0 {
                let name = busfactory_depot_core::cache::keep_volume(
                    &self.config().fleet.name,
                    &principal,
                    &platform,
                    &key,
                );
                let mut stray = Vec::new();
                let forgotten = store::forgotten_buses(&*self.readers.get()?)?;
                let buses = tokio::time::timeout(BUS_CALL, self.live_buses(None))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                let grace_over = self
                    .clock
                    .now_ms()
                    .saturating_sub(info.destroy_started_ms.unwrap_or(0))
                    >= UNVERIFIED_AFTER_MS;
                for hostname in self.engine_hostnames() {
                    let id = buses
                        .iter()
                        .find(|w| w.hostname == hostname)
                        .map_or(hostname.clone(), |w| w.id.clone());
                    let marked = forgotten.contains(&id) || forgotten.contains(&hostname);
                    let back = buses.iter().any(|w| {
                        w.hostname == hostname
                            && matches!(
                                w.availability,
                                Availability::Ready | Availability::Draining
                            )
                    });
                    if marked && back {
                        store::unforget_buses(&lock(&self.db), &[id.clone(), hostname.clone()])?;
                    } else if marked {
                        continue;
                    }
                    let Some(engine) = self.engine_for(&hostname) else {
                        continue;
                    };
                    match within(engine.keep_volumes()).await {
                        Ok(listed) if listed.iter().any(|v| v.name == name) => {
                            if let Err(why) = within(engine.remove_volume(&name)).await {
                                tracing::warn!(key = %key, bus = %hostname, "leftover cache volume not removed: {why}");
                            }
                            stray.push(format!("{hostname}:{name}"));
                        }
                        Ok(_) => {}
                        Err(why) => {
                            tracing::warn!(key = %key, bus = %hostname, "could not list the volumes to confirm the destroy: {why}");
                            if grace_over {
                                unverified.push(hostname.clone());
                            } else {
                                left += 1;
                            }
                        }
                    }
                }
                if !stray.is_empty() {
                    left += stray.len();
                    self.audit(
                        "coordinator",
                        "cache_destroy_leftover",
                        &key,
                        serde_json::json!({
                            "principal": principal,
                            "platform": platform,
                            "volumes": stray,
                        }),
                    );
                }
            }
            if left == 0 {
                let now = self.clock.now_ms();
                if !unverified.is_empty() {
                    self.audit(
                        "coordinator",
                        "cache_destroy_unverified",
                        &key,
                        serde_json::json!({
                            "principal": principal,
                            "platform": platform,
                            "buses": unverified,
                        }),
                    );
                }
                store::finish_destroy(&lock(&self.db), &principal, &platform, &key, &reason, now)?;
                self.audit(
                    "coordinator",
                    "cache_destroyed",
                    &key,
                    serde_json::json!({
                        "principal": principal,
                        "platform": platform,
                        "pr": info.pr,
                        "repo": info.repo,
                        "reason": reason,
                        "started_ms": info.destroy_started_ms,
                        "finished_ms": now,
                    }),
                );
            }
        }
        Ok(())
    }

    pub(super) async fn forge_poll(&self) -> Result<(), DepotError> {
        let config = self.config();
        let Some(forge) = config.cache.forge.clone() else {
            return Ok(());
        };
        let now = self.clock.now_ms();
        if now.saturating_sub(self.cache_forge_ms.load(Ordering::Relaxed))
            < forge.interval_seconds * 1000
        {
            return Ok(());
        }
        self.cache_forge_ms.store(now, Ordering::Relaxed);
        let token = match std::fs::read_to_string(&forge.token_file) {
            Ok(text) => text.trim().to_string(),
            Err(e) => {
                tracing::warn!(error = %e, "the forge token file cannot be read, so no cache key is checked");
                return Ok(());
            }
        };
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(store::internal)?;
        let keys = store::cache_overview(&*self.readers.get()?)?;
        for key in keys.iter().filter(|k| k.state != "destroying") {
            let (Some(pr), Some(repo)) = (key.pr, &key.repo) else {
                continue;
            };
            let url = format!(
                "{}/repos/{repo}/pulls/{pr}",
                forge.api_url.trim_end_matches('/')
            );
            let answer = http
                .get(url)
                .bearer_auth(&token)
                .header("accept", "application/vnd.github+json")
                .header("user-agent", "depot")
                .send()
                .await;
            let body: serde_json::Value = match answer {
                Ok(reply) if reply.status().is_success() => match reply.text().await {
                    Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
                    Err(_) => continue,
                },
                Ok(reply) => {
                    tracing::warn!(repo = %repo, pr, status = %reply.status(), "the forge did not say whether the pull request ended");
                    continue;
                }
                Err(e) => {
                    tracing::warn!(repo = %repo, pr, error = %e, "the forge could not be asked");
                    continue;
                }
            };
            let reason = match (body["state"].as_str(), body["merged"].as_bool()) {
                (Some("closed"), Some(true)) => "merged",
                (Some("closed"), Some(false)) => "closed",
                _ => continue,
            };
            self.start_destroy(std::slice::from_ref(key), reason, "forge", "coordinator")
                .await?;
        }
        Ok(())
    }

    pub(super) async fn cache_sweep(&self) -> Result<(), DepotError> {
        let now = self.clock.now_ms();
        let last = self.cache_swept_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) < SWEEP_EVERY_MS {
            return Ok(());
        }
        self.cache_swept_ms.store(now, Ordering::Relaxed);
        let (idle_ms, max_bytes) = self.cache_budget();
        let busy = self.busy_keys()?;
        let all = store::cache_overview(&*self.readers.get()?)?;
        let keys: Vec<CacheKeyInfo> = all
            .iter()
            .filter(|k| k.state != "destroying")
            .cloned()
            .collect();
        let mut going: Vec<(&CacheKeyInfo, usize)> = Vec::new();
        let mut per_bus: HashMap<&str, u64> = HashMap::new();
        for key in &keys {
            for (at, copy) in key.copies.iter().enumerate() {
                let idle = !busy.contains(&identity(key))
                    && now.saturating_sub(copy.last_used_ms) > idle_ms;
                if copy.doomed || idle {
                    going.push((key, at));
                } else {
                    *per_bus.entry(copy.bus.as_str()).or_default() += copy.bytes;
                }
            }
        }
        let mut oldest: Vec<(&CacheKeyInfo, usize)> = keys
            .iter()
            .filter(|k| !busy.contains(&identity(k)))
            .flat_map(|k| (0..k.copies.len()).map(move |at| (k, at)))
            .filter(|(k, at)| !going.iter().any(|(g, a)| std::ptr::eq(*g, *k) && a == at))
            .collect();
        oldest.sort_by_key(|(k, at)| k.copies[*at].last_used_ms);
        for (key, at) in oldest {
            let copy = &key.copies[at];
            let total = per_bus.entry(copy.bus.as_str()).or_default();
            if *total > max_bytes {
                *total -= copy.bytes;
                going.push((key, at));
            }
        }
        if self.engine_hostnames().is_empty() {
            going.clear();
        }
        for (key, at) in going {
            let copy = &key.copies[at];
            match self.remove_copy(&copy.bus, &copy.volume).await {
                Ok(()) => {
                    store::forget_cache_copy(
                        &lock(&self.db),
                        &key.principal,
                        &key.platform,
                        &key.key,
                        &copy.bus,
                    )?;
                    self.audit(
                        "coordinator",
                        "cache_evict",
                        &key.key,
                        serde_json::json!({
                            "principal": key.principal,
                            "bus": copy.bus,
                            "volume": copy.volume,
                            "bytes": copy.bytes,
                            "doomed": copy.doomed,
                        }),
                    );
                }
                Err(why) => {
                    tracing::warn!(key = %key.key, bus = %copy.bus, volume = %copy.volume, "cache copy not removed: {why}");
                }
            }
        }
        for (bus, volume) in self.leftover_volumes(&all).await {
            match self.remove_copy(&bus, &volume).await {
                Ok(()) => self.audit(
                    "coordinator",
                    "cache_orphan_removed",
                    &volume,
                    serde_json::json!({ "bus": bus, "volume": volume }),
                ),
                Err(why) => {
                    tracing::warn!(bus = %bus, volume = %volume, "cache volume with no key not removed: {why}");
                }
            }
        }
        let busy = self.busy_keys()?;
        for key in store::cache_overview(&*self.readers.get()?)? {
            if key.state != "destroying"
                && key.copies.is_empty()
                && !busy.contains(&identity(&key))
                && now.saturating_sub(key.last_used_ms) > idle_ms
            {
                let forgotten = store::forget_idle_cache_key(
                    &lock(&self.db),
                    &key.principal,
                    &key.platform,
                    &key.key,
                    now.saturating_sub(idle_ms),
                )?;
                if forgotten {
                    self.audit(
                        "coordinator",
                        "cache_key_expired",
                        &key.key,
                        serde_json::json!({
                            "principal": key.principal,
                            "platform": key.platform,
                            "generation": key.generation,
                        }),
                    );
                }
            }
        }
        let limit = self.config().cache.max_keys_per_principal as usize;
        if limit == 0 {
            return Ok(());
        }
        let mut by_principal: BTreeMap<String, Vec<CacheKeyInfo>> = BTreeMap::new();
        for key in store::cache_overview(&*self.readers.get()?)? {
            if key.state != "destroying" {
                by_principal
                    .entry(key.principal.clone())
                    .or_default()
                    .push(key);
            }
        }
        for mut keys in by_principal.into_values() {
            let mut excess = keys.len().saturating_sub(limit);
            keys.sort_by_key(|k| k.last_used_ms);
            for key in keys.iter().filter(|k| !busy.contains(&identity(k))) {
                if excess == 0 {
                    break;
                }
                match self
                    .drop_key(
                        "coordinator",
                        "cache_key_limited",
                        Some("over cache.max_keys_per_principal"),
                        key,
                    )
                    .await
                {
                    Ok(_) => excess -= 1,
                    Err(e) => {
                        tracing::warn!(key = %key.key, error = %e, "key over the per-principal limit not dropped yet");
                    }
                }
            }
        }
        Ok(())
    }
}
