use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use bollard::models::{ContainerCreateBody, DeviceMapping, HostConfig};
use bollard::query_parameters::{
    ListContainersOptionsBuilder, ListImagesOptionsBuilder, ListVolumesOptionsBuilder,
    RemoveContainerOptionsBuilder, RemoveImageOptionsBuilder, RemoveVolumeOptionsBuilder,
};
use bollard::Docker;

use crate::cleanup::{BusDocker, Exited, ImageInfo, Resource};

const SERVICE_LABEL: &str = "com.docker.swarm.service.name";

pub struct DockerBus {
    docker: Docker,
    fleet: String,
}

pub fn connect(
    hosts: &BTreeMap<String, String>,
    fleet: &str,
) -> Result<BTreeMap<String, Arc<dyn BusDocker>>, String> {
    let mut buses: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    for (name, url) in hosts {
        let docker = Docker::connect_with_host(url).map_err(|e| format!("{name}: {e}"))?;
        buses.insert(
            name.clone(),
            Arc::new(DockerBus {
                docker,
                fleet: fleet.to_owned(),
            }),
        );
    }
    Ok(buses)
}

pub fn janitor(
    config: &busfactory_depot_core::config::DepotConfig,
) -> Result<Option<crate::cleanup::Janitor>, busfactory_depot_core::DepotError> {
    let cleanup = &config.cleanup;
    if cleanup.docker_hosts.is_empty() {
        return Ok(None);
    }
    let buses = connect(&cleanup.docker_hosts, &config.fleet.name).map_err(|e| {
        busfactory_depot_core::DepotError::new(
            busfactory_depot_core::ErrorCode::InvalidConfig,
            format!("cleanup.docker_hosts: {e}"),
        )
    })?;
    let approved = config
        .images
        .values()
        .filter_map(|image| {
            image
                .reference
                .split_once("@sha256:")
                .map(|(_, digest)| digest.to_owned())
        })
        .collect();
    Ok(Some(crate::cleanup::Janitor {
        buses,
        policy: crate::cleanup::Policy {
            approved,
            keep_last: cleanup.keep_last_images as usize,
            fleet_repos: crate::cleanup::fleet_repos(
                config.images.values().map(|image| image.reference.as_str()),
            ),
        },
    }))
}

pub fn smartctl_container(image: &str, devices: &[String]) -> ContainerCreateBody {
    let disks: Vec<&String> = devices
        .iter()
        .filter(|device| {
            device.strip_prefix("/dev/").is_some_and(|name| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric())
            })
        })
        .collect();
    let mut cmd = vec![
        "-c".to_owned(),
        "for disk in \"$@\"; do smartctl --json=c -a \"$disk\"; echo; done".to_owned(),
        "reader".to_owned(),
    ];
    cmd.extend(disks.iter().map(|disk| (*disk).clone()));
    ContainerCreateBody {
        image: Some(image.to_owned()),
        entrypoint: Some(vec!["sh".to_owned()]),
        cmd: Some(cmd),
        network_disabled: Some(true),
        host_config: Some(HostConfig {
            network_mode: Some("none".to_owned()),
            readonly_rootfs: Some(true),
            cap_drop: Some(vec!["ALL".to_owned()]),
            cap_add: Some(vec!["SYS_RAWIO".to_owned(), "SYS_ADMIN".to_owned()]),
            security_opt: Some(vec!["no-new-privileges".to_owned()]),
            devices: Some(
                disks
                    .iter()
                    .map(|disk| DeviceMapping {
                        path_on_host: Some((*disk).clone()),
                        path_in_container: Some((*disk).clone()),
                        cgroup_permissions: Some("r".to_owned()),
                    })
                    .collect(),
            ),
            memory: Some(128 << 20),
            pids_limit: Some(64),
            nano_cpus: Some(500_000_000),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn text<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{what}: {e}")
}

fn is_gone(e: &bollard::errors::Error) -> bool {
    matches!(
        e,
        bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
}

pub fn is_fleet_service(fleet: &str, service: Option<&str>) -> bool {
    service.is_some_and(|s| s.starts_with(&format!("depot-{fleet}-")))
}

fn is_anonymous_volume(name: &str) -> bool {
    name.len() == 64 && name.chars().all(|c| c.is_ascii_hexdigit())
}

impl DockerBus {
    fn ours(&self, service: Option<&String>) -> bool {
        is_fleet_service(&self.fleet, service.map(String::as_str))
    }

    async fn containers(
        &self,
        filters: HashMap<&str, Vec<&str>>,
        sized: bool,
    ) -> Result<Vec<bollard::models::ContainerSummary>, String> {
        let options = ListContainersOptionsBuilder::new()
            .all(true)
            .size(sized)
            .filters(&filters)
            .build();
        self.docker
            .list_containers(Some(options))
            .await
            .map_err(text("list containers"))
    }

    fn resource(&self, c: &bollard::models::ContainerSummary) -> Option<Resource> {
        let id = c.id.clone()?;
        let labels = c.labels.clone().unwrap_or_default();
        self.ours(labels.get(SERVICE_LABEL)).then(|| Resource {
            name: c
                .names
                .as_ref()
                .and_then(|n| n.first())
                .map_or_else(|| id.clone(), |n| n.trim_start_matches('/').to_owned()),
            bytes: u64::try_from(c.size_rw.unwrap_or(0)).unwrap_or(0),
            volume: false,
            service: labels.get(SERVICE_LABEL).cloned(),
            id,
        })
    }
}

#[async_trait]
impl BusDocker for DockerBus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        let images = self
            .docker
            .list_images(Some(ListImagesOptionsBuilder::new().all(false).build()))
            .await
            .map_err(text("list images"))?;
        let mut used = HashSet::new();
        let mut last_used: HashMap<String, u64> = HashMap::new();
        for c in self.containers(HashMap::new(), false).await? {
            let Some(image) = c.image_id.clone() else {
                continue;
            };
            let created = u64::try_from(c.created.unwrap_or(0)).unwrap_or(0);
            let seen = last_used.entry(image.clone()).or_default();
            *seen = (*seen).max(created);
            if c.state.is_some_and(|s| s.to_string() == "running") {
                used.insert(image);
            }
        }
        Ok(images
            .into_iter()
            .map(|i| ImageInfo {
                in_use: used.contains(&i.id),
                last_used: last_used.get(&i.id).copied(),
                created: u64::try_from(i.created).unwrap_or(0),
                size: u64::try_from(i.size).unwrap_or(0),
                tags: i.repo_tags,
                digests: i.repo_digests,
                id: i.id,
            })
            .collect())
    }

    async fn remove_image(&self, id: &str) -> Result<(), String> {
        self.docker
            .remove_image(
                id,
                Some(RemoveImageOptionsBuilder::new().force(false).build()),
                None,
            )
            .await
            .map(drop)
            .map_err(text("remove image"))
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        let filters = HashMap::from([("status", vec!["exited", "dead"])]);
        Ok(self
            .containers(filters, true)
            .await?
            .iter()
            .filter_map(|c| self.resource(c))
            .collect())
    }

    async fn remove_container(&self, id: &str) -> Result<(), String> {
        match self
            .docker
            .remove_container(
                id,
                Some(
                    RemoveContainerOptionsBuilder::new()
                        .v(true)
                        .force(false)
                        .build(),
                ),
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if is_gone(&e) => Ok(()),
            Err(e) => Err(format!("remove container: {e}")),
        }
    }

    async fn read_drives(&self, image: &str, devices: &[String]) -> Result<String, String> {
        crate::gpu_probe::run_container(
            &self.docker,
            smartctl_container(image, devices),
            "the drive read",
            std::time::Duration::from_secs(120),
        )
        .await
    }

    async fn remove_volume(&self, id: &str) -> Result<(), String> {
        match self
            .docker
            .remove_volume(
                id,
                Some(RemoveVolumeOptionsBuilder::new().force(false).build()),
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if is_gone(&e) => Ok(()),
            Err(e) => Err(format!("remove volume: {e}")),
        }
    }

    async fn keep_volumes(&self) -> Result<Vec<Resource>, String> {
        let filters = HashMap::from([("label", vec!["depot.keep=true"])]);
        let listed = self
            .docker
            .list_volumes(Some(
                ListVolumesOptionsBuilder::new().filters(&filters).build(),
            ))
            .await
            .map_err(text("list volumes"))?;
        Ok(listed
            .volumes
            .unwrap_or_default()
            .into_iter()
            .filter(|v| {
                v.labels.get(busfactory_depot_core::backend::LABEL_FLEET) == Some(&self.fleet)
            })
            .map(|v| Resource {
                id: v.name.clone(),
                name: v.name,
                bytes: 0,
                volume: true,
                service: None,
            })
            .collect())
    }

    async fn exited(&self) -> Result<Vec<Exited>, String> {
        let filters = HashMap::from([
            ("status", vec!["exited", "dead"]),
            ("label", vec!["depot.managed=true"]),
        ]);
        Ok(self
            .containers(filters, true)
            .await?
            .into_iter()
            .filter(|c| {
                c.state
                    .is_some_and(|s| matches!(s.to_string().as_str(), "exited" | "dead"))
            })
            .filter_map(|c| {
                let id = c.id.clone()?;
                let created = c
                    .created
                    .and_then(|s| u64::try_from(s).ok())
                    .filter(|s| *s > 0)?;
                Some(Exited {
                    name: c
                        .names
                        .as_ref()
                        .and_then(|n| n.first())
                        .map_or_else(|| id.clone(), |n| n.trim_start_matches('/').to_owned()),
                    bytes: u64::try_from(c.size_rw.unwrap_or(0)).unwrap_or(0),
                    created_ms: created.saturating_mul(1000),
                    labels: c.labels.unwrap_or_default().into_iter().collect(),
                    id,
                })
            })
            .collect())
    }

    async fn leftovers(&self, service: &str) -> Result<Vec<Resource>, String> {
        let label = format!("{SERVICE_LABEL}={service}");
        let mut found = Vec::new();
        for c in self
            .containers(HashMap::from([("label", vec![label.as_str()])]), true)
            .await?
        {
            found.extend(self.resource(&c));
            for mount in c.mounts.unwrap_or_default() {
                let name = mount.name.unwrap_or_default();
                if is_anonymous_volume(&name) || name.starts_with("depot-work-") {
                    found.push(Resource {
                        id: name.clone(),
                        name,
                        bytes: 0,
                        volume: true,
                        service: None,
                    });
                }
            }
        }
        Ok(found)
    }
}
