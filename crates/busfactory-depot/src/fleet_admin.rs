use busfactory_core::process::Run;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use busfactory_depot_core::bus::BusInfo;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{parse_duration_seconds, DepotConfig, Role};
use busfactory_depot_core::{DepotError, ErrorCode};
use serde_json::{json, Value};

use crate::client::HttpClient;
use crate::role_lease::RoleLeaseChange;
use crate::roster::{BusChange, RoleChange, Standing};

pub struct FleetAdmin {
    config: DepotConfig,
    file: Option<PathBuf>,
}

impl FleetAdmin {
    pub fn new(config: DepotConfig, file: Option<PathBuf>) -> Self {
        Self { config, file }
    }
}

pub async fn bus_standing(
    client: &HttpClient,
    config_file: Option<&Path>,
    name: &str,
    standing: Standing,
    why: &str,
    now: bool,
) -> Result<Value, DepotError> {
    let change = BusChange {
        standing,
        why: why.to_owned(),
        now,
    };
    let riding = client.set_bus(name, &change).await?;
    let listed = match (config_file, standing) {
        (Some(file), Standing::Out) => crate::buses::remove_from_config(file, name)?,
        _ => false,
    };
    Ok(
        json!({ "bus": name, "standing": standing, "why": why, "dropped_from_expected": listed, "riding": riding }),
    )
}

pub async fn bus_role(
    client: &HttpClient,
    name: &str,
    role: Role,
    why: &str,
    lease: Option<&str>,
) -> Result<Value, DepotError> {
    match lease.map(parse_duration_seconds).transpose()? {
        Some(for_seconds) => {
            let change = RoleLeaseChange {
                role,
                why: why.to_owned(),
                for_seconds,
            };
            client.lease_role(name, &change).await?
        }
        None => {
            let change = RoleChange {
                role,
                why: why.to_owned(),
            };
            client.set_role(name, &change).await?
        }
    }
    Ok(json!({ "bus": name, "role": role, "why": why }))
}

struct GuardTarget {
    guard_bus: String,
    image: String,
    command: String,
    listed: Vec<String>,
}

fn resolve_guard(
    bus: &str,
    flag: Option<&str>,
    gpu: Option<(&str, u32)>,
    config_file: Option<&Path>,
    buses: impl FnOnce() -> Result<Vec<BusInfo>, DepotError>,
) -> Result<GuardTarget, DepotError> {
    let invalid = |message: String| DepotError::new(ErrorCode::InvalidArgument, message);
    let setup = config_file
        .and_then(Path::parent)
        .map(|dir| dir.join("setup.toml"))
        .filter(|file| file.exists());
    let settings = match &setup {
        Some(file) => Some(
            std::fs::read_to_string(file)
                .map_err(|e| invalid(format!("cannot read {}: {e}", file.display())))
                .and_then(|text| {
                    crate::setup_config::SetupSettings::parse(&text)
                        .map_err(|e| invalid(format!("{}: {e}", file.display())))
                })?,
        ),
        None => None,
    };
    let buses = match flag {
        Some(_) => Vec::new(),
        None => buses()?,
    };
    let listed: Vec<String> = std::process::Command::new("docker")
        .args(["service", "ls", "--format", "{{.Name}}"])
        .run_output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let (guard_bus, arch) = crate::guard::target(bus, &buses, &listed);
    let empty = BTreeMap::new();
    let (images, single) = settings.as_ref().map_or((&empty, None), |s| {
        (&s.guard_images, s.guard_image.as_deref())
    });
    let image = crate::guard::choose_image(flag, images, single, arch).map_err(invalid)?;
    let command = crate::guard::update_bus(&guard_bus, &image, gpu).map_err(invalid)?;
    Ok(GuardTarget {
        guard_bus,
        image,
        command,
        listed,
    })
}

pub fn guard_update(
    bus: &str,
    flag: Option<&str>,
    gpu: Option<(&str, u32)>,
    config_file: Option<&Path>,
    buses: impl FnOnce() -> Result<Vec<BusInfo>, DepotError>,
    said: &mut String,
) -> Result<Value, DepotError> {
    let GuardTarget {
        guard_bus,
        image,
        command,
        listed,
    } = resolve_guard(bus, flag, gpu, config_file, buses)?;
    let wanted = format!("depot-guard-{guard_bus}");
    let service = listed
        .iter()
        .find(|name| name.eq_ignore_ascii_case(&wanted))
        .cloned();
    let output = std::process::Command::new("sh")
        .args(["-c", &command])
        .run_output()
        .map_err(|e| DepotError::new(ErrorCode::Internal, format!("cannot run docker: {e}")))?;
    said.push_str(&String::from_utf8_lossy(&output.stdout));
    let paused = said.contains(crate::guard::PAUSED);
    let status = output.status;
    let docker_said = {
        let text = String::from_utf8_lossy(&output.stderr);
        let text = text.trim();
        if text.is_empty() {
            String::new()
        } else {
            format!(": {text}")
        }
    };
    match (status.success(), service) {
        (true, Some(service)) => Ok(json!({ "bus": bus, "service": service, "image": image, "paused": paused })),
        (true, None) => Ok(json!({ "bus": bus, "service": wanted, "image": image, "paused": paused })),
        (false, Some(service)) => Err(DepotError::new(ErrorCode::Internal, format!("docker service update {service} exited with {status}; run this on the manager{docker_said}"))),
        (false, None) => Err(DepotError::new(ErrorCode::Internal, format!("the swarm has no guard service for {bus} ({wanted} in any letter case); run this on the manager, and use join once if the guard does not exist yet{docker_said}"))),
    }
}

#[async_trait]
impl busfactory_mcp::Fleet for FleetAdmin {
    async fn bus_standing(
        &self,
        name: &str,
        standing: &str,
        why: &str,
        now: bool,
    ) -> Result<Value, DepotError> {
        let standing: Standing = serde_json::from_value(json!(standing)).map_err(|_| {
            DepotError::new(
                ErrorCode::InvalidArgument,
                format!("{standing:?} is not a standing: in, out or maintenance"),
            )
        })?;
        let client = HttpClient::connect_following(&self.config).await?;
        bus_standing(&client, self.file.as_deref(), name, standing, why, now).await
    }

    async fn bus_role(
        &self,
        name: &str,
        role: Role,
        why: &str,
        lease: Option<&str>,
    ) -> Result<Value, DepotError> {
        let client = HttpClient::connect_following(&self.config).await?;
        bus_role(&client, name, role, why, lease).await
    }

    async fn guard_resolve(
        &self,
        bus: &str,
        image: Option<&str>,
        gpu: Option<(&str, u32)>,
    ) -> Result<(String, String), DepotError> {
        let (config, file) = (self.config.clone(), self.file.clone());
        let (bus, image) = (bus.to_owned(), image.map(str::to_owned));
        let gpu = gpu.map(|(image, cards)| (image.to_owned(), cards));
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            resolve_guard(
                &bus,
                image.as_deref(),
                gpu.as_ref().map(|(image, cards)| (image.as_str(), *cards)),
                file.as_deref(),
                || {
                    runtime.block_on(async {
                        Ok(HttpClient::connect_following(&config)
                            .await?
                            .buses()
                            .await?
                            .buses)
                    })
                },
            )
            .map(|t| (t.image, t.command))
        })
        .await
        .map_err(|e| {
            DepotError::new(
                ErrorCode::Internal,
                format!("the guard update stopped: {e}"),
            )
        })?
    }

    async fn guard_update(
        &self,
        bus: &str,
        image: Option<&str>,
        gpu: Option<(&str, u32)>,
    ) -> Result<Value, DepotError> {
        let (config, file) = (self.config.clone(), self.file.clone());
        let (bus, image) = (bus.to_owned(), image.map(str::to_owned));
        let gpu = gpu.map(|(image, cards)| (image.to_owned(), cards));
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            guard_update(
                &bus,
                image.as_deref(),
                gpu.as_ref().map(|(image, cards)| (image.as_str(), *cards)),
                file.as_deref(),
                || {
                    runtime.block_on(async {
                        Ok(HttpClient::connect_following(&config)
                            .await?
                            .buses()
                            .await?
                            .buses)
                    })
                },
                &mut String::new(),
            )
        })
        .await
        .map_err(|e| {
            DepotError::new(
                ErrorCode::Internal,
                format!("the guard update stopped: {e}"),
            )
        })?
    }
}
