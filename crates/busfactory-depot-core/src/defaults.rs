use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bus::Arch;
use crate::config::DepotConfig;
use crate::error::{DepotError, ErrorCode};
use crate::resources::parse_bytes;

pub const SHIPPED: &str = include_str!("../defaults/fleet.toml");

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Coordinator {
    pub host: Option<String>,
    pub in_container: bool,
    pub manager_runs_passengers: bool,
    pub tls: bool,
    pub tokens_in_file: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Registry {
    pub tls: bool,
    pub pin_by_digest: bool,
    pub trust_ca_on_every_bus: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Join {
    pub role: String,
    pub include_arm64: bool,
    pub label_after_probe_passenger: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Reserve {
    pub cpus: u32,
    pub memory: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Guard {
    pub server: Reserve,
    pub laptop: Reserve,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchboardRule {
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
#[serde(default, deny_unknown_fields)]
pub struct FleetDefaults {
    pub min_docker_major: u32,
    pub benchmark_hosts: Vec<String>,
    pub containers_only_hosts: Vec<String>,
    pub pause_benchmark_hosts: bool,
    pub default_host_class: Option<HostClass>,
    pub local: Vec<String>,
    pub hosts: BTreeMap<String, HostEntry>,
    pub coordinator: Coordinator,
    pub registry: Registry,
    pub join: Join,
    pub guard: Guard,
    pub switchboard_rules: Vec<SwitchboardRule>,
    pub images: BTreeMap<String, ImageAlias>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostEntry {
    pub class: Option<HostClass>,
}

impl FleetDefaults {
    pub fn pauses_during_benchmark(&self, host: &str) -> bool {
        self.pause_benchmark_hosts && self.benchmark_hosts.iter().any(|h| h == host)
    }

    pub fn layered(
        shipped: &str,
        user: Option<&str>,
        project: Option<&str>,
    ) -> Result<Self, DepotError> {
        let mut merged = toml::Table::new();
        for (layer, text) in [
            ("shipped", Some(shipped)),
            ("user", user),
            ("project", project),
        ] {
            let Some(text) = text else { continue };
            let table: toml::Table = text
                .parse()
                .map_err(|e| invalid(format!("{layer} fleet defaults: {e}")))?;
            table
                .clone()
                .try_into::<Self>()
                .map_err(|e| invalid(format!("{layer} fleet defaults: {e}")))?;
            overlay(&mut merged, table);
        }
        let defaults: Self = merged
            .try_into()
            .map_err(|e| invalid(format!("fleet defaults: {e}")))?;
        defaults.check()?;
        Ok(defaults)
    }

    pub fn load(config_home: Option<&Path>, project: Option<&Path>) -> Result<Self, DepotError> {
        let read = |path: Option<PathBuf>| -> Result<Option<String>, DepotError> {
            match path {
                Some(p) if p.is_file() => std::fs::read_to_string(&p)
                    .map(Some)
                    .map_err(|e| invalid(format!("{}: {e}", p.display()))),
                _ => Ok(None),
            }
        };
        let user = read(config_home.map(|h| h.join("depot").join("fleet-defaults.toml")))?;
        let project = read(project.map(|p| p.join(".busfactory").join("depot-fleet.toml")))?;
        Self::layered(SHIPPED, user.as_deref(), project.as_deref())
    }

    pub fn export(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    pub fn unanswered(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.coordinator.host.is_none() {
            missing.push("coordinator.host");
        }
        missing
    }

    pub fn reserve_for(&self, host: &str) -> &Reserve {
        let class = self
            .hosts
            .get(host)
            .and_then(|h| h.class)
            .or(self.default_host_class)
            .unwrap_or(HostClass::Server);
        match class {
            HostClass::Server => &self.guard.server,
            HostClass::Laptop => &self.guard.laptop,
        }
    }

    fn check(&self) -> Result<(), DepotError> {
        let starter = DepotConfig::default();
        for switchboard_rule in &self.switchboard_rules {
            starter.profile(&switchboard_rule.profile).map_err(|e| {
                invalid(format!(
                    "switchboard_rules {:?}: {}",
                    switchboard_rule.pattern, e.message
                ))
            })?;
        }
        for (class, reserve) in [
            ("server", &self.guard.server),
            ("laptop", &self.guard.laptop),
        ] {
            if reserve.cpus == 0 {
                return Err(invalid(format!("guard.{class}.cpus must be at least 1")));
            }
            parse_bytes(&reserve.memory)
                .map_err(|e| invalid(format!("guard.{class}.memory: {}", e.message)))?;
        }
        Ok(())
    }
}

fn invalid(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

fn overlay(base: &mut toml::Table, top: toml::Table) {
    for (key, value) in top {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(below)), toml::Value::Table(above)) => overlay(below, above),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}
