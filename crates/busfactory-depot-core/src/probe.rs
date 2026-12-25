use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    pub docker_root_dir: Option<String>,
    pub daemon: Option<Daemon>,
    pub runtime: Option<Runtime>,
    pub swarm: Option<SwarmRole>,
    pub ports: Vec<PortCheck>,
    #[serde(skip)]
    pub spec: Option<HostSpec>,
}

#[async_trait]
pub trait HostShell: Send + Sync {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String>;

    async fn run_with_input(
        &self,
        _host: &HostSpec,
        _command: &str,
        _input: &str,
    ) -> Result<String, String> {
        Err("this shell cannot pass input to a command".into())
    }
    async fn tcp_open(&self, address: &str, port: u16) -> bool;
}

const PORTS: [(u16, &str); 5] = [
    (2377, "tcp"),
    (7946, "tcp"),
    (4789, "udp"),
    (5000, "tcp"),
    (8787, "tcp"),
];

fn plain(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | ':' | '[' | ']')
        })
}

impl HostSpec {
    pub fn validate(&self) -> Result<(), String> {
        let name_ok =
            self.name.len() <= 64 && plain(&self.name) && !self.name.contains(['@', ':', '[', ']']);
        if !name_ok {
            return Err(format!("host name {:.40} is not a plain name of up to 64 letters, digits, dots, dashes and underscores", self.name));
        }
        for (what, value) in [("ssh", &self.ssh), ("address", &self.address)] {
            if let Some(v) = value {
                if v.len() > 128 || !plain(v) {
                    return Err(format!(
                        "{what} of host {}: {:.40} is not a plain user@host or address",
                        self.name, v
                    ));
                }
            }
        }
        Ok(())
    }

    fn reach(&self) -> &str {
        match (&self.address, &self.ssh) {
            (Some(address), _) => address,
            (None, Some(ssh)) => ssh.rsplit('@').next().unwrap_or(ssh),
            (None, None) => "127.0.0.1",
        }
    }
}

fn arch_of(text: &str) -> Option<Arch> {
    match text {
        "x86_64" | "amd64" => Some(Arch::Amd64),
        "aarch64" | "arm64" => Some(Arch::Arm64),
        _ => None,
    }
}

fn major(version: &str) -> Option<u32> {
    let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn describe(report: &mut HostReport, info: &Value) {
    let text = |key: &str| info.get(key).and_then(Value::as_str).unwrap_or_default();
    report.docker_root_dir = info
        .get("DockerRootDir")
        .and_then(Value::as_str)
        .map(str::to_owned);
    report.cpus = info.get("NCPU").and_then(Value::as_u64).map(|n| n as u32);
    report.memory_bytes = info.get("MemTotal").and_then(Value::as_u64);
    let version = text("ServerVersion");
    if !version.is_empty() {
        report.docker_version = Some(version.to_owned());
        report.docker_supported = major(version).map(|m| m >= MIN_DOCKER_MAJOR);
    }
    let rootless = info
        .get("SecurityOptions")
        .and_then(Value::as_array)
        .is_some_and(|o| {
            o.iter()
                .filter_map(Value::as_str)
                .any(|s| s.split(',').any(|p| p == "name=rootless"))
        });
    report.daemon = Some(if rootless {
        Daemon::Rootless
    } else {
        Daemon::Rootful
    });
    report.runtime = Some(if text("OperatingSystem").contains("Docker Desktop") {
        Runtime::DockerDesktop
    } else if text("Name").to_ascii_lowercase().contains("colima") {
        Runtime::Colima
    } else {
        Runtime::Native
    });
    let swarm = info.get("Swarm");
    let state = swarm
        .and_then(|s| s.get("LocalNodeState"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let control = swarm
        .and_then(|s| s.get("ControlAvailable"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    report.swarm = Some(match (state, control) {
        ("inactive", _) => SwarmRole::Inactive,
        ("active", true) => SwarmRole::Manager,
        ("active", false) => SwarmRole::Worker,
        _ => SwarmRole::Unsettled,
    });
    match arch_of(text("Architecture")) {
        Some(arch) => report.arch = Some(arch),
        None => {
            report.problem = Some(format!(
                "architecture {:.40} is not one busfactory runs passengers for",
                text("Architecture")
            ))
        }
    }
}

pub async fn probe_host(shell: &dyn HostShell, host: &HostSpec) -> HostReport {
    let mut report = HostReport {
        name: host.name.clone(),
        reachable: false,
        problem: None,
        arch: None,
        cpus: None,
        memory_bytes: None,
        docker_version: None,
        docker_supported: None,
        docker_root_dir: None,
        daemon: None,
        runtime: None,
        swarm: None,
        ports: Vec::new(),
        spec: Some(host.clone()),
    };
    match shell.run(host, INFO_COMMAND).await {
        Err(why) => report.problem = Some(why),
        Ok(answer) => match serde_json::from_str::<Value>(answer.trim()) {
            Ok(info) if info.is_object() => {
                report.reachable = true;
                describe(&mut report, &info);
            }
            _ => {
                report.problem = Some(format!(
                    "docker info did not answer with JSON: {:.200}",
                    answer.trim()
                ))
            }
        },
    }
    let address = host.reach();
    for (port, protocol) in PORTS {
        let open = if protocol == "tcp" {
            Some(shell.tcp_open(address, port).await)
        } else {
            None
        };
        report.ports.push(PortCheck {
            port,
            protocol,
            open,
        });
    }
    report
}
