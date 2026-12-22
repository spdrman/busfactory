use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use bollard::models::{ContainerCreateBody, HostConfig};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, ListContainersOptionsBuilder, ListImagesOptionsBuilder, ListVolumesOptionsBuilder,
    LogsOptionsBuilder, PruneBuildOptionsBuilder, RemoveContainerOptionsBuilder, RemoveImageOptionsBuilder,
    RemoveVolumeOptionsBuilder, WaitContainerOptionsBuilder,
};
use bollard::Docker;
use futures_util::StreamExt;

use crate::cleanup::{ImageInfo, NodeDocker, Resource, Space};

const SERVICE_LABEL: &str = "com.docker.swarm.service.name";

pub struct DockerNode {
    docker: Docker,
    pool: String,
    helper_image: String,
}

pub fn connect(hosts: &BTreeMap<String, String>, pool: &str, helper_image: &str) -> Result<BTreeMap<String, Arc<dyn NodeDocker>>, String> {
    let mut nodes: BTreeMap<String, Arc<dyn NodeDocker>> = BTreeMap::new();
    for (name, url) in hosts {
        let docker = Docker::connect_with_host(url).map_err(|e| format!("{name}: {e}"))?;
        nodes.insert(
            name.clone(),
            Arc::new(DockerNode { docker, pool: pool.to_owned(), helper_image: helper_image.to_owned() }),
        );
    }
    Ok(nodes)
}

fn text<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{what}: {e}")
}

fn is_anonymous_volume(name: &str) -> bool {
    name.len() == 64 && name.chars().all(|c| c.is_ascii_hexdigit())
}

impl DockerNode {
    fn ours(&self, service: Option<&String>) -> bool {
        service.is_some_and(|s| s.starts_with(&format!("devq-{}-", self.pool)))
    }

    async fn containers(&self, filters: HashMap<&str, Vec<&str>>) -> Result<Vec<bollard::models::ContainerSummary>, String> {
        let options = ListContainersOptionsBuilder::new().all(true).size(true).filters(&filters).build();
        self.docker.list_containers(Some(options)).await.map_err(text("list containers"))
    }

    fn resource(&self, c: &bollard::models::ContainerSummary) -> Option<Resource> {
        let id = c.id.clone()?;
        let labels = c.labels.clone().unwrap_or_default();
        Some(Resource {
            name: c.names.as_ref().and_then(|n| n.first()).map_or_else(|| id.clone(), |n| n.trim_start_matches('/').to_owned()),
            bytes: u64::try_from(c.size_rw.unwrap_or(0)).unwrap_or(0),
            created_by_pool: self.ours(labels.get(SERVICE_LABEL)),
            created: u64::try_from(c.created.unwrap_or(0)).unwrap_or(0),
            volume: false,
            id,
        })
    }
}

#[async_trait]
impl NodeDocker for DockerNode {
    async fn space(&self) -> Result<Space, String> {
        let info = self.docker.info().await.map_err(text("docker info"))?;
        let root = info.docker_root_dir.ok_or("the node did not say where its images live")?;
        let name = format!("devq-df-{}", std::process::id());
        let body = ContainerCreateBody {
            image: Some(self.helper_image.clone()),
            cmd: Some(vec!["df".into(), "-Pk".into(), "/d".into()]),
            host_config: Some(HostConfig { binds: Some(vec![format!("{root}:/d:ro")]), ..HostConfig::default() }),
            ..ContainerCreateBody::default()
        };
        let options = CreateContainerOptionsBuilder::new().name(&name).build();
        self.docker.create_container(Some(options), body).await.map_err(text("create the df container"))?;
        let ran = async {
            self.docker.start_container(&name, None).await.map_err(text("start the df container"))?;
            let mut waiting = self.docker.wait_container(&name, Some(WaitContainerOptionsBuilder::new().build()));
            while let Some(done) = waiting.next().await {
                done.map_err(text("wait for the df container"))?;
            }
            let mut logs = self.docker.logs(&name, Some(LogsOptionsBuilder::new().stdout(true).build()));
            let mut out = String::new();
            while let Some(chunk) = logs.next().await {
                out.push_str(&chunk.map_err(text("read the df container"))?.to_string());
            }
            Ok::<String, String>(out)
        }
        .await;
        let _ = self.docker.remove_container(&name, Some(RemoveContainerOptionsBuilder::new().force(true).build())).await;
        let out = ran?;
        let line = out.lines().nth(1).ok_or("df printed nothing")?;
        let columns: Vec<&str> = line.split_whitespace().collect();
        let kib = |n: Option<&&str>| n.and_then(|v| v.parse::<u64>().ok()).map(|v| v * 1024).ok_or("df gave an unreadable line");
        Ok(Space { total: kib(columns.get(1))?, free: kib(columns.get(3))? })
    }

    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        let images = self
            .docker
            .list_images(Some(ListImagesOptionsBuilder::new().all(false).build()))
            .await
            .map_err(text("list images"))?;
        let mut used = HashSet::new();
        let mut last_used: HashMap<String, u64> = HashMap::new();
        for c in self.containers(HashMap::new()).await? {
            let Some(image) = c.image_id.clone() else { continue };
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
                dangling: i.repo_tags.is_empty() || i.repo_tags.iter().all(|t| t == "<none>:<none>"),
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

    async fn remove_image(&self, id: &str) -> Result<u64, String> {
        let size = self.images().await?.into_iter().find(|i| i.id == id).map_or(0, |i| i.size);
        self.docker
            .remove_image(id, Some(RemoveImageOptionsBuilder::new().force(false).build()), None)
            .await
            .map_err(text("remove image"))?;
        Ok(size)
    }

    async fn prune_build_cache(&self, older_than_hours: u32) -> Result<u64, String> {
        let until = format!("{older_than_hours}h");
        let filters = HashMap::from([("until", vec![until.as_str()])]);
        let options = PruneBuildOptionsBuilder::new().all(true).filters(&filters).build();
        let pruned = self.docker.prune_build(Some(options)).await.map_err(text("prune the build cache"))?;
        Ok(u64::try_from(pruned.space_reclaimed.unwrap_or(0)).unwrap_or(0))
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        let filters = HashMap::from([("status", vec!["exited", "dead", "created"])]);
        Ok(self.containers(filters).await?.iter().filter_map(|c| self.resource(c)).collect())
    }

    async fn unused_volumes(&self) -> Result<Vec<Resource>, String> {
        let filters = HashMap::from([("dangling", vec!["true"])]);
        let listed = self
            .docker
            .list_volumes(Some(ListVolumesOptionsBuilder::new().filters(&filters).build()))
            .await
            .map_err(text("list volumes"))?;
        Ok(listed
            .volumes
            .unwrap_or_default()
            .into_iter()
            .map(|v| Resource {
                created_by_pool: is_anonymous_volume(&v.name) || v.labels.get("devq.managed").is_some_and(|m| m == "true"),
                id: v.name.clone(),
                name: v.name,
                bytes: 0,
                created: 0,
                volume: true,
            })
            .collect())
    }

    async fn remove_container(&self, id: &str) -> Result<u64, String> {
        let size = self
            .containers(HashMap::new())
            .await?
            .iter()
            .find(|c| c.id.as_deref() == Some(id))
            .and_then(|c| c.size_rw)
            .map_or(0, |s| u64::try_from(s).unwrap_or(0));
        self.docker
            .remove_container(id, Some(RemoveContainerOptionsBuilder::new().v(true).force(false).build()))
            .await
            .map_err(text("remove container"))?;
        Ok(size)
    }

    async fn remove_volume(&self, id: &str) -> Result<u64, String> {
        self.docker
            .remove_volume(id, Some(RemoveVolumeOptionsBuilder::new().force(false).build()))
            .await
            .map_err(text("remove volume"))?;
        Ok(0)
    }

    async fn leftovers(&self, service: &str) -> Result<Vec<Resource>, String> {
        let label = format!("{SERVICE_LABEL}={service}");
        let mut found = Vec::new();
        for c in self.containers(HashMap::from([("label", vec![label.as_str()])])).await? {
            found.extend(self.resource(&c));
            for mount in c.mounts.unwrap_or_default() {
                let name = mount.name.unwrap_or_default();
                if is_anonymous_volume(&name) {
                    found.push(Resource { id: name.clone(), name, bytes: 0, created_by_pool: true, created: 0, volume: true });
                }
            }
        }
        Ok(found)
    }
}
