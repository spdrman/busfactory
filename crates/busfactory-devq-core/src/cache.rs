use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const KNOWN: [&str; 2] = ["cargo-registry", "sccache"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheMount {
    pub volume: String,
    pub target: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CacheReport {
    pub hits: u64,
    pub misses: u64,
}

impl CacheReport {
    pub fn hit_rate(&self) -> f64 {
        0.0
    }
}

pub fn plan(
    pool: &str,
    principal: &str,
    caches: &[String],
) -> (Vec<CacheMount>, BTreeMap<String, String>) {
    let _ = (pool, principal, caches);
    (Vec::new(), BTreeMap::new())
}

pub fn parse_sccache_stats(json: &str) -> Option<CacheReport> {
    let _ = json;
    None
}
