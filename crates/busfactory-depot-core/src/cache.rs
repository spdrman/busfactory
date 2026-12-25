use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const KNOWN: [&str; 2] = ["cargo-registry", "sccache"];

const CARGO_HOME: &str = "/home/depot/.cargo";
const SCCACHE_DIR: &str = "/home/depot/.sccache";
const SCCACHE_CACHE_SIZE: &str = "10G";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheMount {
    pub volume: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CacheReport {
    pub hits: u64,
    pub misses: u64,
    pub compile_ms: u64,
    pub cache_read_ms: u64,
    pub cache_write_ms: u64,
}

impl CacheReport {
    pub fn hit_rate(&self) -> f64 {
        match self.hits + self.misses {
            0 => 0.0,
            total => self.hits as f64 / total as f64,
        }
    }
}

fn owner_slug(fleet: &str, principal: &str) -> String {
    let readable: String = principal
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(24)
        .collect();
    let digest = Sha256::digest(format!("{fleet}\0{principal}"));
    let short: String = digest.iter().take(5).map(|b| format!("{b:02x}")).collect();
    format!("{fleet}-{readable}-{short}")
}

pub fn keep_volume(fleet: &str, principal: &str, arch: &str, key: &str) -> String {
    let digest = Sha256::digest(format!("{fleet}\0{principal}\0{arch}\0{key}"));
    let short: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("depot-keep-{}-{short}", owner_slug(fleet, principal))
}

pub fn plan(
    fleet: &str,
    principal: &str,
    caches: &[String],
) -> (Vec<CacheMount>, BTreeMap<String, String>) {
    let owner = owner_slug(fleet, principal);
    let mount = |cache: &str, part: &str, target: String| CacheMount {
        volume: format!("depot-cache-{owner}-{cache}{part}"),
        target,
        options: None,
    };
    let mut mounts = Vec::new();
    let mut env = BTreeMap::new();
    for cache in caches {
        match cache.as_str() {
            "cargo-registry" => {
                mounts.push(mount(cache, "", format!("{CARGO_HOME}/registry")));
                mounts.push(mount(cache, "-git", format!("{CARGO_HOME}/git")));
            }
            "sccache" => {
                mounts.push(mount(cache, "", SCCACHE_DIR.into()));
                env.extend([
                    ("SCCACHE_DIR".to_string(), SCCACHE_DIR.to_string()),
                    ("RUSTC_WRAPPER".to_string(), "sccache".to_string()),
                    (
                        "SCCACHE_CACHE_SIZE".to_string(),
                        SCCACHE_CACHE_SIZE.to_string(),
                    ),
                ]);
            }
            _ => {}
        }
    }
    (mounts, env)
}

pub fn parse_sccache_stats(json: &str) -> Option<CacheReport> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let stats = value.get("stats").unwrap_or(&value);
    let total = |key: &str| -> Option<u64> {
        let counts = stats.get(key)?.get("counts")?.as_object()?;
        Some(counts.values().filter_map(serde_json::Value::as_u64).sum())
    };
    let millis = |key: &str| -> u64 {
        let Some(duration) = stats.get(key) else {
            return 0;
        };
        let part = |name: &str| duration.get(name).and_then(serde_json::Value::as_u64);
        part("secs").unwrap_or(0) * 1000 + part("nanos").unwrap_or(0) / 1_000_000
    };
    Some(CacheReport {
        hits: total("cache_hits")?,
        misses: total("cache_misses")?,
        compile_ms: millis("compiler_write_duration"),
        cache_read_ms: millis("cache_read_hit_duration"),
        cache_write_ms: millis("cache_write_duration"),
    })
}
