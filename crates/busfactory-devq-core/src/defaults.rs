use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::DevqError;
use crate::worker::Arch;

pub const SHIPPED: &str = include_str!("../defaults/pool.toml");

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coordinator {
    pub host: Option<String>,
    pub in_container: bool,
    pub manager_runs_jobs: bool,
    pub tls: bool,
    pub tokens_in_file: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub tls: bool,
    pub pin_by_digest: bool,
    pub trust_ca_on_every_node: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Join {
    pub role: String,
    pub include_arm64: bool,
    pub label_after_probe_job: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reserve {
    pub cpus: u32,
    pub memory: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    pub server: Reserve,
    pub laptop: Reserve,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    #[serde(rename = "match")]
    pub pattern: String,
    pub profile: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageAlias {
    pub arch: Arch,
    pub build_on: Arch,
    pub dockerfile: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostClass {
    Server,
    Laptop,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoolDefaults {
    pub min_docker_major: u32,
    pub benchmark_hosts: Vec<String>,
    pub containers_only_hosts: Vec<String>,
    pub pause_benchmark_hosts: bool,
    pub default_host_class: Option<HostClass>,
    pub hosts: BTreeMap<String, HostEntry>,
    pub coordinator: Coordinator,
    pub registry: Registry,
    pub join: Join,
    pub guard: Guard,
    pub routes: Vec<Route>,
    pub local: Vec<String>,
    pub images: BTreeMap<String, ImageAlias>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostEntry {
    pub class: Option<HostClass>,
}

impl PoolDefaults {
    pub fn layered(
        _shipped: &str,
        _user: Option<&str>,
        _project: Option<&str>,
    ) -> Result<Self, DevqError> {
        unimplemented!()
    }

    pub fn load(_config_home: Option<&Path>, _project: Option<&Path>) -> Result<Self, DevqError> {
        unimplemented!()
    }

    pub fn export(&self) -> String {
        unimplemented!()
    }

    pub fn unanswered(&self) -> Vec<&'static str> {
        unimplemented!()
    }

    pub fn reserve_for(&self, _host: &str) -> &Reserve {
        unimplemented!()
    }
}
