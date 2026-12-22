#![allow(unused)]
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::worker::Arch;

pub const MIN_DOCKER_MAJOR: u32 = 29;
pub const INFO_COMMAND: &str = "docker info --format '{{json .}}'";
pub const MAX_HOSTS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSpec {
    pub name: String,
    pub ssh: Option<String>,
    pub address: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Daemon {
    Rootless,
    Rootful,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    Native,
    Colima,
    DockerDesktop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmRole {
    Inactive,
    Worker,
    Manager,
    Unsettled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PortCheck {
    pub port: u16,
    pub protocol: &'static str,
    pub open: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HostReport {
    pub name: String,
    pub reachable: bool,
    pub problem: Option<String>,
    pub arch: Option<Arch>,
    pub cpus: Option<u32>,
    pub memory_bytes: Option<u64>,
    pub docker_version: Option<String>,
    pub docker_supported: Option<bool>,
    pub daemon: Option<Daemon>,
    pub runtime: Option<Runtime>,
    pub swarm: Option<SwarmRole>,
    pub ports: Vec<PortCheck>,
}

#[async_trait]
pub trait HostShell: Send + Sync {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String>;
    async fn tcp_open(&self, address: &str, port: u16) -> bool;
}

impl HostSpec {
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

pub async fn probe_host(shell: &dyn HostShell, host: &HostSpec) -> HostReport {
    unimplemented!()
}
