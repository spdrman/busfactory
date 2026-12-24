use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;

use busfactory_depot_core::api::{
    CacheDrop, CacheDropped, CacheKeyInfo, CacheLeftover, CacheOverBudget, CacheStatus,
};
use busfactory_depot_core::resources::parse_bytes;
use busfactory_depot_core::worker::Availability;
use busfactory_depot_core::{DepotError, ErrorCode, JobState};

use std::sync::Arc;
use std::time::Duration;

use super::{lock, Coordinator};
use crate::cleanup::NodeDocker;
use crate::auth::Principal;
use crate::store;

const DAY_MS: u64 = 86_400_000;
const SWEEP_EVERY_MS: u64 = 60_000;
const UNVERIFIED_AFTER_MS: u64 = 600_000;
const NODE_CALL: Duration = Duration::from_secs(15);

async fn within<T>(call: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(NODE_CALL, call)
        .await
        .unwrap_or_else(|_| Err(format!("no answer within {}s", NODE_CALL.as_secs())))
}

type Identity = (String, String, String);

fn identity(key: &CacheKeyInfo) -> Identity {
    (key.principal.clone(), key.platform.clone(), key.key.clone())
}

impl Coordinator {
    fn busy_keys(&self) -> Result<HashSet<Identity>, DepotError> {
        let states: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding() || *s == JobState::Queued)
            .collect();
        Ok(store::in_states(&*self.readers.get()?, &states)?
            .into_iter()
            .filter_map(|r| {
                let key = r.job.request.cache_key.clone()?;
                Some(
                    r.job
                        .request
                        .arches()
                        .into_iter()
                        .map(move |arch| {
                            (r.job.principal.clone(), arch.as_str().to_string(), key.clone())
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .flatten()
            .collect())
    }

    fn cache_budget(&self) -> (u64, u64) {
        let config = self.config();
        let max = parse_bytes(&config.cache.max_bytes_per_node).unwrap_or(u64::MAX);
        (u64::from(config.cache.idle_days) * DAY_MS, max)
    }

    pub(super) fn engine_for(&self, hostname: &str) -> Option<Arc<dyn NodeDocker>> {
        if let Some(engine) = lock(&self.janitor)
            .as_ref()
            .and_then(|janitor| janitor.nodes.get(hostname).cloned())
        {
            return Some(engine);
        }
        let config = self.config();
        let url = config.pool.node_engines.get(hostname)?;
        let urls = BTreeMap::from([(hostname.to_string(), url.clone())]);
        crate::cleanup_docker::connect(&urls, &config.pool.name)
            .ok()?
            .remove(hostname)
    }

    pub(super) fn engine_hostnames(&self) -> Vec<String> {
        let mut names: Vec<String> = self.config().pool.node_engines.keys().cloned().collect();
        if let Some(janitor) = lock(&self.janitor).as_ref() {
            names.extend(janitor.nodes.keys().cloned());
        }
        names.sort();
        names.dedup();
        names
    }

    async fn node_hostname(&self, node: &str) -> String {
        let workers = tokio::time::timeout(NODE_CALL, self.backend.workers())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        workers
            .into_iter()
            .find(|w| w.id == node)
            .map_or_else(|| node.to_string(), |w| w.hostname)
    }

    async fn remove_copy(&self, node: &str, volume: &str) -> Result<(), String> {
        let hostname = self.node_hostname(node).await;
        match self.engine_for(&hostname) {
            Some(engine) => within(engine.remove_volume(volume)).await,
            None => Err(format!(
                "neither [cleanup] docker_hosts nor pool.node_engines has an address for {hostname}, so {volume} stays"
            )),
        }
    }

    async fn leftover_volumes(&self, keys: &[CacheKeyInfo]) -> Vec<(String, String)> {
        let known: HashSet<(&str, &str)> = keys
            .iter()
            .flat_map(|k| &k.copies)
            .map(|c| (c.node.as_str(), c.volume.as_str()))
            .collect();
        let workers = tokio::time::timeout(NODE_CALL, self.backend.workers())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let mut found = Vec::new();
        for hostname in self.engine_hostnames() {
            let Some(engine) = self.engine_for(&hostname) else {
                continue;
            };
            let id = workers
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
        let mut per_node: BTreeMap<String, u64> = BTreeMap::new();
        for copy in keys.iter().flat_map(|k| &k.copies) {
            *per_node.entry(copy.node.clone()).or_default() += copy.bytes;
        }
        let leftovers = if who.operator {
            self.leftover_volumes(&keys)
                .await
                .into_iter()
                .map(|(node, volume)| CacheLeftover { node, volume })
                .collect()
        } else {
            Vec::new()
        };
        let over_budget = if who.operator {
            per_node
                .into_iter()
                .filter(|(_, bytes)| *bytes > max_bytes)
                .map(|(node, bytes)| CacheOverBudget {
                    node,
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
            max_bytes_per_node: max_bytes,
            engine_nodes: Some(self.engine_hostnames()),
        })
    }

    pub async fn cache_drop(
        &self,
        who: &Principal,
        drop: &CacheDrop,
    ) -> Result<CacheDropped, DepotError> {
        if let Some(node) = &drop.forget_node {
            return self.forget_node(who, node).await;
        }
        if drop.key.is_none() && drop.pr.is_none() {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                "name the cache key, or the pull request number (with --repo when more than one repository uses the pool)",
            ));
        }
        if drop.pr.is_some() && drop.repo.is_none() {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                "a pull request number needs its repository (repo OWNER/NAME), the same number exists in every repository",
            ));
        }
        let busy = self.busy_keys()?;
        let matching: Vec<CacheKeyInfo> = store::cache_overview(&*self.readers.get()?)?
            .into_iter()
            .filter(|k| who.operator || k.principal == who.name)
            .filter(|k| drop.key.as_ref().is_none_or(|key| &k.key == key))
            .filter(|k| drop.pr.is_none_or(|pr| k.pr == Some(pr)))
            .filter(|k| {
                drop.repo
                    .as_ref()
                    .is_none_or(|repo| k.repo.as_ref() == Some(repo))
            })
            .collect();
        if matching.is_empty() {
            return Err(DepotError::new(ErrorCode::NotFound, "no such cache key"));
        }
        if let Some(reason @ ("merged" | "closed")) = drop.reason.as_deref() {
            let actor = if who.operator {
                who.name.as_str()
            } else {
                &who.name
            };
            return self
                .start_destroy(&matching, reason, "command", actor)
                .await;
        }
        if let Some(key) = matching.iter().find(|k| busy.contains(&identity(k))) {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!("cache key {} has a job queued or running; cancel it or wait, then drop the key", key.key),
            ));
        }
        let (mut volumes, mut bytes) = (0u32, 0u64);
        for key in &matching {
            for copy in &key.copies {
                self.remove_copy(&copy.node, &copy.volume).await.map_err(|why| {
                    DepotError::new(
                        ErrorCode::BackendError,
                        format!("could not remove {} on {}: {why}; the key stays, run the drop again", copy.volume, copy.node),
                    )
                })?;
                store::forget_cache_copy(
                    &lock(&self.db),
                    &key.principal,
                    &key.platform,
                    &key.key,
                    &copy.node,
                )?;
                volumes += 1;
                bytes += copy.bytes;
            }
            store::forget_cache_key(&lock(&self.db), &key.principal, &key.platform, &key.key)?;
            self.audit(
                &who.name,
                "cache_drop",
                &key.key,
                serde_json::json!({
                    "principal": key.principal,
                    "platform": key.platform,
                    "pr": key.pr,
                    "repo": key.repo,
                    "volumes": key.copies.iter().map(|c| format!("{}:{}", c.node, c.volume)).collect::<Vec<_>>(),
                    "bytes": key.copies.iter().map(|c| c.bytes).sum::<u64>(),
                    "reason": drop.reason,
                }),
            );
        }
        Ok(CacheDropped {
            keys: matching.into_iter().map(|k| k.key).collect(),
            volumes,
            bytes,
            jobs_cancelled: 0,
            destroying: Vec::new(),
        })
    }

    async fn forget_node(&self, who: &Principal, node: &str) -> Result<CacheDropped, DepotError> {
        if !who.operator {
            return Err(DepotError::new(
                ErrorCode::PermissionDenied,
                "only an operator forgets the cache copies of a node",
            ));
        }
        let workers = tokio::time::timeout(NODE_CALL, self.backend.workers())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let mut ids: Vec<String> = workers
            .iter()
            .filter(|w| w.id == node || w.hostname == node)
            .map(|w| w.id.clone())
            .collect();
        ids.push(node.to_string());
        ids.sort();
        ids.dedup();
        let mut gone = Vec::new();
        for id in &ids {
            gone.extend(store::forget_node_copies(&lock(&self.db), id)?);
        }
        let known_node = !workers.is_empty() && workers.iter().any(|w| w.id == node || w.hostname == node)
            || self.engine_hostnames().iter().any(|h| h == node);
        if gone.is_empty() && !known_node {
            return Err(DepotError::new(
                ErrorCode::NotFound,
                format!("no cache copy sits on a node called {node}; give the node's name or its swarm id as busfactory depot cache list shows it"),
            ));
        }
        store::mark_nodes_forgotten(&lock(&self.db), &ids, self.clock.now_ms())?;
        self.audit(
            &who.name,
            "cache_forget_node",
            node,
            serde_json::json!({
                "copies": gone.iter().map(|(key, volume)| format!("{key}:{volume}")).collect::<Vec<_>>(),
            }),
        );
        Ok(CacheDropped {
            keys: gone.iter().map(|(key, _)| key.clone()).collect(),
            volumes: u32::try_from(gone.len()).unwrap_or(u32::MAX),
            bytes: 0,
            jobs_cancelled: 0,
            destroying: Vec::new(),
        })
    }

    fn jobs_on(
        &self,
        key: &CacheKeyInfo,
    ) -> Result<Vec<(busfactory_depot_core::JobId, JobState)>, DepotError> {
        let states: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding() || *s == JobState::Queued)
            .collect();
        Ok(store::in_states(&*self.readers.get()?, &states)?
            .into_iter()
            .filter(|r| {
                r.job.principal == key.principal
                    && r.job.request.cache_key.as_deref() == Some(key.key.as_str())
                    && r.job.request.arches().iter().any(|a| a.as_str() == key.platform)
            })
            .map(|r| (r.job.id, r.job.state))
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
            let jobs = self.jobs_on(key)?;
            for (job, _) in &jobs {
                self.cancel_with(&owner, *job, Some(&message))?;
            }
            volumes += u32::try_from(key.copies.len()).unwrap_or(u32::MAX);
            bytes += key.copies.iter().map(|c| c.bytes).sum::<u64>();
            cancelled += u32::try_from(jobs.len()).unwrap_or(u32::MAX);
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
                    "nodes": key.copies.iter().map(|c| c.node.clone()).collect::<Vec<_>>(),
                    "bytes": key.copies.iter().map(|c| c.bytes).sum::<u64>(),
                    "jobs_cancelled": jobs.iter().map(|(job, _)| job.to_string()).collect::<Vec<_>>(),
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
            jobs_cancelled: cancelled,
            destroying,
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
            for (job, state) in self.jobs_on(info)? {
                if state != JobState::CancelRequested {
                    self.cancel_with(&owner, job, Some(&message))?;
                }
            }
            if busy.contains(&(principal.clone(), platform.clone(), key.clone())) {
                continue;
            }
            let mut left = 0;
            let mut unverified: Vec<String> = Vec::new();
            for copy in &info.copies {
                match self.remove_copy(&copy.node, &copy.volume).await {
                    Ok(()) => {
                        store::forget_cache_copy(
                            &lock(&self.db),
                            &principal,
                            &platform,
                            &key,
                            &copy.node,
                        )?;
                    }
                    Err(why) => {
                        left += 1;
                        tracing::warn!(key = %key, node = %copy.node, volume = %copy.volume, "cache copy not destroyed yet: {why}");
                    }
                }
            }
            if left == 0 {
                let name = busfactory_depot_core::cache::keep_volume(
                    &self.config().pool.name,
                    &principal,
                    &platform,
                    &key,
                );
                let mut stray = Vec::new();
                let forgotten = store::forgotten_nodes(&*self.readers.get()?)?;
                let workers = tokio::time::timeout(NODE_CALL, self.backend.workers())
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
                    let id = workers
                        .iter()
                        .find(|w| w.hostname == hostname)
                        .map_or(hostname.clone(), |w| w.id.clone());
                    let marked = forgotten.contains(&id) || forgotten.contains(&hostname);
                    let back = workers.iter().any(|w| {
                        w.hostname == hostname
                            && matches!(w.availability, Availability::Ready | Availability::Draining)
                    });
                    if marked && back {
                        store::unforget_nodes(&lock(&self.db), &[id.clone(), hostname.clone()])?;
                    } else if marked {
                        continue;
                    }
                    let Some(engine) = self.engine_for(&hostname) else {
                        continue;
                    };
                    match within(engine.keep_volumes()).await {
                        Ok(listed) if listed.iter().any(|v| v.name == name) => {
                            if let Err(why) = within(engine.remove_volume(&name)).await {
                                tracing::warn!(key = %key, node = %hostname, "leftover cache volume not removed: {why}");
                            }
                            stray.push(format!("{hostname}:{name}"));
                        }
                        Ok(_) => {}
                        Err(why) => {
                            tracing::warn!(key = %key, node = %hostname, "could not list the volumes to confirm the destroy: {why}");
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
                            "nodes": unverified,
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
        if now.saturating_sub(last) < SWEEP_EVERY_MS || self.engine_hostnames().is_empty() {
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
        let mut per_node: HashMap<&str, u64> = HashMap::new();
        for key in &keys {
            for (at, copy) in key.copies.iter().enumerate() {
                let idle = !busy.contains(&identity(key))
                    && now.saturating_sub(copy.last_used_ms) > idle_ms;
                if copy.doomed || idle {
                    going.push((key, at));
                } else {
                    *per_node.entry(copy.node.as_str()).or_default() += copy.bytes;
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
            let total = per_node.entry(copy.node.as_str()).or_default();
            if *total > max_bytes {
                *total -= copy.bytes;
                going.push((key, at));
            }
        }
        for (key, at) in going {
            let copy = &key.copies[at];
            match self.remove_copy(&copy.node, &copy.volume).await {
                Ok(()) => {
                    store::forget_cache_copy(
                        &lock(&self.db),
                        &key.principal,
                        &key.platform,
                        &key.key,
                        &copy.node,
                    )?;
                    self.audit(
                        "coordinator",
                        "cache_evict",
                        &key.key,
                        serde_json::json!({
                            "principal": key.principal,
                            "node": copy.node,
                            "volume": copy.volume,
                            "bytes": copy.bytes,
                            "doomed": copy.doomed,
                        }),
                    );
                }
                Err(why) => {
                    tracing::warn!(key = %key.key, node = %copy.node, volume = %copy.volume, "cache copy not removed: {why}");
                }
            }
        }
        for (node, volume) in self.leftover_volumes(&all).await {
            match self.remove_copy(&node, &volume).await {
                Ok(()) => self.audit(
                    "coordinator",
                    "cache_orphan_removed",
                    &volume,
                    serde_json::json!({ "node": node, "volume": volume }),
                ),
                Err(why) => {
                    tracing::warn!(node = %node, volume = %volume, "cache volume with no key not removed: {why}");
                }
            }
        }
        Ok(())
    }
}
