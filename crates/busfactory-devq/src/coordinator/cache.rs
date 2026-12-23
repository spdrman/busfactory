use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;

use busfactory_devq_core::api::{
    CacheDrop, CacheDropped, CacheKeyInfo, CacheLeftover, CacheOverBudget, CacheStatus,
};
use busfactory_devq_core::resources::parse_bytes;
use busfactory_devq_core::{DevqError, ErrorCode, JobState};

use super::{lock, Coordinator};
use crate::auth::Principal;
use crate::store;

const DAY_MS: u64 = 86_400_000;
const SWEEP_EVERY_MS: u64 = 60_000;

type Identity = (String, String, String);

fn identity(key: &CacheKeyInfo) -> Identity {
    (key.principal.clone(), key.platform.clone(), key.key.clone())
}

impl Coordinator {
    fn busy_keys(&self) -> Result<HashSet<Identity>, DevqError> {
        let states: Vec<JobState> = JobState::ALL
            .into_iter()
            .filter(|s| s.is_outstanding() || *s == JobState::Queued)
            .collect();
        Ok(store::in_states(&lock(&self.db), &states)?
            .into_iter()
            .filter_map(|r| {
                let key = r.job.request.cache_key.clone()?;
                Some((
                    r.job.principal.clone(),
                    r.job.request.platform.arch.as_str().to_string(),
                    key,
                ))
            })
            .collect())
    }

    fn cache_budget(&self) -> (u64, u64) {
        let config = self.config();
        let max = parse_bytes(&config.cache.max_bytes_per_node).unwrap_or(u64::MAX);
        (u64::from(config.cache.idle_days) * DAY_MS, max)
    }

    async fn remove_copy(&self, node: &str, volume: &str) -> Result<(), String> {
        let hostname = match self.backend.workers().await {
            Ok(workers) => workers
                .into_iter()
                .find(|w| w.id == node)
                .map(|w| w.hostname),
            Err(_) => None,
        }
        .unwrap_or_else(|| node.to_string());
        let engine = lock(&self.janitor)
            .as_ref()
            .and_then(|janitor| janitor.nodes.get(&hostname).cloned());
        match engine {
            Some(engine) => engine.remove_volume(volume).await,
            None => Err(format!(
                "[cleanup] docker_hosts has no address for {hostname}, so {volume} stays"
            )),
        }
    }

    pub async fn cache_status(&self, who: &Principal) -> Result<CacheStatus, DevqError> {
        let busy = self.busy_keys()?;
        let mut keys = store::cache_overview(&lock(&self.db))?;
        for key in &mut keys {
            key.busy = busy.contains(&identity(key));
        }
        let (idle_ms, max_bytes) = self.cache_budget();
        let mut per_node: BTreeMap<String, u64> = BTreeMap::new();
        let mut known: HashSet<(String, String)> = HashSet::new();
        for copy in keys.iter().flat_map(|k| &k.copies) {
            *per_node.entry(copy.node.clone()).or_default() += copy.bytes;
            known.insert((copy.node.clone(), copy.volume.clone()));
        }
        let mut leftovers = Vec::new();
        if who.operator {
            let engines: Vec<_> = lock(&self.janitor)
                .as_ref()
                .map(|j| {
                    j.nodes
                        .iter()
                        .map(|(n, e)| (n.clone(), e.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let workers = self.backend.workers().await.unwrap_or_default();
            for (hostname, engine) in engines {
                let id = workers
                    .iter()
                    .find(|w| w.hostname == hostname)
                    .map_or(hostname.clone(), |w| w.id.clone());
                for volume in engine.keep_volumes().await.unwrap_or_default() {
                    if !known.contains(&(id.clone(), volume.name.clone())) {
                        leftovers.push(CacheLeftover {
                            node: id.clone(),
                            volume: volume.name,
                        });
                    }
                }
            }
        }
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
        })
    }

    pub async fn cache_drop(
        &self,
        who: &Principal,
        drop: &CacheDrop,
    ) -> Result<CacheDropped, DevqError> {
        if drop.key.is_none() && drop.pr.is_none() {
            return Err(DevqError::new(
                ErrorCode::InvalidArgument,
                "name the cache key, or the pull request number (with --repo when more than one repository uses the pool)",
            ));
        }
        let busy = self.busy_keys()?;
        let matching: Vec<CacheKeyInfo> = store::cache_overview(&lock(&self.db))?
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
            return Err(DevqError::new(ErrorCode::NotFound, "no such cache key"));
        }
        if let Some(key) = matching.iter().find(|k| busy.contains(&identity(k))) {
            return Err(DevqError::new(
                ErrorCode::InvalidState,
                format!("cache key {} has a job queued or running; cancel it or wait, then drop the key", key.key),
            ));
        }
        let (mut volumes, mut bytes) = (0u32, 0u64);
        for key in &matching {
            for copy in &key.copies {
                self.remove_copy(&copy.node, &copy.volume).await.map_err(|why| {
                    DevqError::new(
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
        })
    }

    pub(super) async fn cache_sweep(&self) -> Result<(), DevqError> {
        let now = self.clock.now_ms();
        let last = self.cache_swept_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) < SWEEP_EVERY_MS || lock(&self.janitor).is_none() {
            return Ok(());
        }
        self.cache_swept_ms.store(now, Ordering::Relaxed);
        let (idle_ms, max_bytes) = self.cache_budget();
        let busy = self.busy_keys()?;
        let keys = store::cache_overview(&lock(&self.db))?;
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
        Ok(())
    }
}
