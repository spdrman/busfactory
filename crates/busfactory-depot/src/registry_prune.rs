use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use crate::bootstrap::word;
use async_trait::async_trait;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::probe::{HostShell, HostSpec};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub digest: String,
    pub tags: Vec<String>,
    pub created: u64,
    pub children: Vec<String>,
    pub blobs: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub name: String,
    pub manifests: Vec<Manifest>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keep {
    pub approved: Vec<String>,
    pub keep_last: usize,
    pub registry: String,
    pub guards: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unpinned {
    pub repo: String,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub source: String,
    pub destination: String,
    pub volume: bool,
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub cmd: Vec<String>,
    pub env: Vec<String>,
    pub mounts: Vec<Mount>,
    pub ports: Vec<(String, String)>,
    pub restart: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doomed {
    pub repo: String,
    pub digest: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub drop: Vec<Doomed>,
    pub unpinned: Vec<Unpinned>,
    pub total_bytes: u64,
    pub kept_bytes: u64,
}

impl Plan {
    pub fn freed_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.kept_bytes)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    DeletesOff,
    Failed(String),
}

#[async_trait]
pub trait RegistryApi: Send + Sync {
    async fn repos(&self) -> Result<Vec<Repo>, String>;
    async fn delete(&self, repo: &str, digest: &str) -> Result<(), RegistryError>;
    async fn pin(&self, repo: &str, digest: &str) -> Result<(), String>;
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub plan: Plan,
    pub deleted: usize,
    pub pinned: usize,
    pub failed: Vec<String>,
    pub collected: bool,
}

pub fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

struct Reference<'a> {
    host: Option<&'a str>,
    digest: Option<&'a str>,
    repo: &'a str,
    tag: Option<&'a str>,
}

fn reference(text: &str) -> Reference<'_> {
    let (name, digest) = match text.split_once('@') {
        Some((name, digest)) => (name, Some(digest)),
        None => (text, None),
    };
    let (host, path) = match name.split_once('/') {
        Some((host, rest)) if host.contains(['.', ':']) || host == "localhost" => {
            (Some(host), rest)
        }
        _ => (None, name),
    };
    let (repo, tag) = match path.rfind(':') {
        Some(at) if !path[at..].contains('/') => (&path[..at], Some(&path[at + 1..])),
        _ => (path, None),
    };
    Reference {
        host,
        digest,
        repo,
        tag,
    }
}

fn protects(protected: &[Reference<'_>], repo: &str, manifest: &Manifest) -> bool {
    protected.iter().any(|p| {
        p.digest.is_some_and(|d| {
            d == manifest.digest || manifest.children.iter().any(|child| child == d)
        }) || (p.digest.is_none()
            && p.repo == repo
            && p.tag
                .is_some_and(|tag| manifest.tags.iter().any(|t| t == tag)))
    })
}

pub fn plan(repos: &[Repo], keep: &Keep, in_use: &[String]) -> Result<Plan, String> {
    if keep.approved.is_empty() {
        return Err("the config approves no image, so there is nothing to tell a needed image from a stale one; approve the images under [images] first".into());
    }
    let protected: Vec<Reference<'_>> = keep
        .approved
        .iter()
        .chain(in_use)
        .map(|r| reference(r))
        .collect();
    let mut all: BTreeMap<&str, u64> = BTreeMap::new();
    let mut kept_blobs: BTreeMap<&str, u64> = BTreeMap::new();
    let mut drop = Vec::new();
    let mut unpinned: Vec<Unpinned> = Vec::new();
    for repo in repos {
        let mut newest: Vec<&Manifest> = repo.manifests.iter().collect();
        newest.sort_by(|a, b| {
            b.created
                .cmp(&a.created)
                .then_with(|| a.digest.cmp(&b.digest))
        });
        let mut kept: BTreeSet<&str> = newest
            .iter()
            .take(keep.keep_last)
            .map(|m| m.digest.as_str())
            .collect();
        kept.extend(
            repo.manifests
                .iter()
                .filter(|m| protects(&protected, &repo.name, m))
                .map(|m| m.digest.as_str()),
        );
        let listed: Vec<&str> = repo
            .manifests
            .iter()
            .filter(|m| kept.contains(m.digest.as_str()))
            .flat_map(|m| m.children.iter().map(String::as_str))
            .collect();
        kept.extend(listed);
        for wanted in &protected {
            let Some(digest) = wanted.digest else {
                continue;
            };
            let ours = wanted.host.is_some() && wanted.repo == repo.name;
            if ours
                && !kept.contains(digest)
                && !unpinned
                    .iter()
                    .any(|u| u.repo == repo.name && u.digest == digest)
            {
                unpinned.push(Unpinned {
                    repo: repo.name.clone(),
                    digest: digest.to_owned(),
                });
            }
        }
        for manifest in &repo.manifests {
            let blobs = manifest.blobs.iter().map(|(d, s)| (d.as_str(), *s));
            all.extend(blobs.clone());
            if kept.contains(manifest.digest.as_str()) {
                kept_blobs.extend(blobs);
            } else {
                drop.push(Doomed {
                    repo: repo.name.clone(),
                    digest: manifest.digest.clone(),
                    tags: manifest.tags.clone(),
                });
            }
        }
    }
    Ok(Plan {
        drop,
        unpinned,
        total_bytes: all.values().sum(),
        kept_bytes: kept_blobs.values().sum(),
    })
}

fn safe_name(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./:@-".contains(c))
}

async fn lines(
    shell: &dyn HostShell,
    host: &HostSpec,
    command: &str,
) -> Result<Vec<String>, String> {
    let out = shell.run(host, command).await?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect())
}

pub async fn in_use_images(shell: &dyn HostShell, host: &HostSpec) -> Result<Vec<String>, String> {
    let ids = service_ids(shell, host).await?;
    let mut images = Vec::new();
    if !ids.is_empty() {
        images = lines(
            shell,
            host,
            &format!(
                "docker service inspect --format '{{{{.Spec.TaskTemplate.ContainerSpec.Image}}}}' {}",
                ids.join(" ")
            ),
        )
        .await
        .map_err(|e| format!("cannot read the images the services run: {e}"))?;
    }
    images.extend(
        lines(shell, host, "docker ps --format '{{.Image}}'")
            .await
            .map_err(|e| format!("cannot list the images the containers run: {e}"))?,
    );
    images.sort();
    images.dedup();
    Ok(images)
}

async fn service_ids(shell: &dyn HostShell, host: &HostSpec) -> Result<Vec<String>, String> {
    let ids = lines(shell, host, "docker service ls -q")
        .await
        .map_err(|e| {
            format!("cannot list the Swarm services, so I cannot tell what is in use: {e}")
        })?;
    match ids.iter().find(|id| !safe_name(id)) {
        Some(odd) => Err(format!(
            "the service id {odd:?} is not one I will put in a command"
        )),
        None => Ok(ids),
    }
}

async fn starting_tasks(shell: &dyn HostShell, host: &HostSpec) -> Result<usize, String> {
    let ids = service_ids(shell, host).await?;
    if ids.is_empty() {
        return Ok(0);
    }
    let states = lines(
        shell,
        host,
        &format!(
            "docker service ps --filter desired-state=running --format '{{{{.CurrentState}}}}' {}",
            ids.join(" ")
        ),
    )
    .await
    .map_err(|e| format!("cannot read the state of the services' tasks: {e}"))?;
    Ok(states.iter().filter(|s| !s.starts_with("Running")).count())
}

pub async fn inspect_container(
    shell: &dyn HostShell,
    host: &HostSpec,
    name: &str,
) -> Result<Container, String> {
    if !safe_name(name) {
        return Err(format!("{name:?} is not a container name"));
    }
    let out = shell
        .run(host, &format!("docker inspect {name}"))
        .await
        .map_err(|e| format!("no container {name} answers on this host, so run this on the registry's host or pass --container: {e}"))?;
    let parsed: Value =
        serde_json::from_str(&out).map_err(|e| format!("docker inspect {name}: {e}"))?;
    let found = &parsed[0];
    let strings = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    };
    let image = found["Config"]["Image"]
        .as_str()
        .ok_or_else(|| format!("docker inspect {name} shows no image"))?
        .to_owned();
    let mounts = found["Mounts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let volume = m["Type"].as_str() == Some("volume");
            Mount {
                source: m[if volume { "Name" } else { "Source" }]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                destination: m["Destination"].as_str().unwrap_or_default().to_owned(),
                volume,
                writable: m["RW"].as_bool().unwrap_or(true),
            }
        })
        .collect();
    let ports = found["HostConfig"]["PortBindings"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(inside, bound)| {
            Some((
                bound[0]["HostPort"].as_str()?.to_owned(),
                inside.split('/').next()?.to_owned(),
            ))
        })
        .collect();
    Ok(Container {
        name: name.to_owned(),
        image,
        cmd: strings(&found["Config"]["Cmd"]),
        env: strings(&found["Config"]["Env"]),
        mounts,
        ports,
        restart: found["HostConfig"]["RestartPolicy"]["Name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    })
}

pub fn recreate_command(container: &Container) -> Result<String, String> {
    if !container
        .mounts
        .iter()
        .any(|m| m.destination == "/var/lib/registry")
    {
        return Err(format!(
            "{} keeps its images in no volume or bind mount, so recreating it would lose them; copy /var/lib/registry out first",
            container.name
        ));
    }
    let mut command = format!(
        "docker rm -f {name} && docker run -d --name {name}",
        name = word(&container.name)
    );
    if !matches!(container.restart.as_str(), "" | "no") {
        command.push_str(&format!(" --restart {}", word(&container.restart)));
    }
    for (outside, inside) in &container.ports {
        command.push_str(&format!(" -p {}", word(&format!("{outside}:{inside}"))));
    }
    for mount in &container.mounts {
        let spec = format!(
            "{}:{}{}",
            mount.source,
            mount.destination,
            if mount.writable { "" } else { ":ro" }
        );
        command.push_str(&format!(" -v {}", word(&spec)));
    }
    let mut env: Vec<&str> = container
        .env
        .iter()
        .map(String::as_str)
        .filter(|e| e.starts_with("REGISTRY_"))
        .collect();
    if !env
        .iter()
        .any(|e| e.starts_with("REGISTRY_STORAGE_DELETE_ENABLED="))
    {
        env.push("REGISTRY_STORAGE_DELETE_ENABLED=true");
    }
    for entry in env {
        command.push_str(&format!(" -e {}", word(entry)));
    }
    command.push_str(&format!(" {}", word(&container.image)));
    Ok(command)
}

fn is_registry_3(image: &str) -> bool {
    let name = image.split('@').next().unwrap_or(image);
    match name.rsplit_once(':') {
        Some((_, tag)) if !tag.contains('/') => tag.trim_start_matches('v').starts_with('3'),
        _ => false,
    }
}

async fn preflight(
    shell: &dyn HostShell,
    host: &HostSpec,
    container: &str,
) -> Result<Container, String> {
    let manager = shell
        .run(host, "docker info -f '{{.Swarm.ControlAvailable}}'")
        .await
        .map_err(|e| format!("cannot ask docker whether this host is a Swarm manager: {e}"))?;
    if manager.trim() != "true" {
        return Err("this host is not a Swarm manager, so it cannot see what the services run; run this on the manager".into());
    }
    inspect_container(shell, host, container).await
}

pub async fn collect_garbage(
    shell: &dyn HostShell,
    host: &HostSpec,
    container: &Container,
) -> Result<(), String> {
    let name = word(&container.name);
    let config = container
        .cmd
        .last()
        .filter(|c| safe_name(c))
        .ok_or_else(|| format!("{name} shows no config file path in its command"))?;
    if !safe_name(&container.image) {
        return Err(format!("{name} has an image I will not put in a command"));
    }
    let script = format!(
        "trap '' INT TERM HUP; docker stop {name} >/dev/null 2>&1; s=$?; if [ $s -eq 0 ]; then g=$(docker run --rm --volumes-from {name} --entrypoint registry {image} garbage-collect --delete-untagged {config} 2>&1); gs=$?; else g=; gs=skipped; fi; docker start {name} >/dev/null 2>&1; a=$?; r=$(docker inspect -f '{{{{.State.Running}}}}' {name} 2>/dev/null); echo \"stop=$s gc=$gs start=$a running=$r\"; echo \"$g\" | tail -5",
        image = container.image
    );
    let out = shell.run(host, &script).await.map_err(|e| {
        format!("the collection script did not finish ({e}); check docker ps and run docker start {name} if it is down")
    })?;
    let (marks, detail) = out.split_once('\n').unwrap_or((out.as_str(), ""));
    let mark = |key: &str| {
        marks
            .split_whitespace()
            .find_map(|w| w.strip_prefix(key))
            .unwrap_or("?")
    };
    if mark("start=") != "0" || mark("running=") != "true" {
        return Err(format!(
            "{name} is NOT running after the collection: run docker start {name} now ({marks})"
        ));
    }
    if mark("stop=") != "0" {
        return Err(format!(
            "docker stop {name} failed, so nothing was collected; {name} was started again"
        ));
    }
    if mark("gc=") != "0" {
        return Err(format!(
            "the garbage collection failed ({}); {name} was started again",
            detail.trim()
        ));
    }
    Ok(())
}

pub async fn prune(
    api: &dyn RegistryApi,
    shell: &dyn HostShell,
    host: &HostSpec,
    keep: &Keep,
    container: &str,
    dry_run: bool,
    collect: bool,
) -> Result<Report, String> {
    let found = preflight(shell, host, container).await?;
    if collect && !is_registry_3(&found.image) {
        return Err(format!(
            "{container} runs {}; registry garbage-collect --delete-untagged deletes the platform manifests of multi-arch images on anything older than registry:3 (distribution#3004), so recreate it on registry:3 (DEPLOY.md step 4) or pass --no-collect",
            found.image
        ));
    }
    let in_use = in_use_images(shell, host).await?;
    if collect && !dry_run {
        let starting = starting_tasks(shell, host).await?;
        if starting > 0 {
            return Err(format!(
                "{starting} tasks are still starting and may be pulling from the registry; run this again when they are up, or pass --no-collect"
            ));
        }
    }
    let repos = api.repos().await?;
    let plan = plan(&repos, keep, &in_use)?;
    let mut report = Report {
        plan,
        ..Report::default()
    };
    if dry_run {
        return Ok(report);
    }
    for wanted in &report.plan.unpinned {
        api.pin(&wanted.repo, &wanted.digest).await.map_err(|e| {
            format!(
                "cannot keep {}@{}, an approved or running image no tag lists that the collection would delete: {e}",
                wanted.repo, wanted.digest
            )
        })?;
        report.pinned += 1;
    }
    for doomed in &report.plan.drop {
        match api.delete(&doomed.repo, &doomed.digest).await {
            Ok(()) => report.deleted += 1,
            Err(RegistryError::DeletesOff) => {
                let how = recreate_command(&found).unwrap_or_else(|why| why);
                return Err(format!("the registry refuses deletes, {container} was started without REGISTRY_STORAGE_DELETE_ENABLED=true. Recreate it with this command, which keeps the volume it mounts now, then run this again:\n{how}"));
            }
            Err(RegistryError::Failed(why)) => {
                report
                    .failed
                    .push(format!("{}@{}: {why}", doomed.repo, doomed.digest));
            }
        }
    }
    if collect && report.deleted > 0 {
        collect_garbage(shell, host, &found).await?;
        report.collected = true;
    }
    Ok(report)
}

struct Got {
    digest: Option<String>,
    content_type: Option<String>,
    next: Option<String>,
    body: Vec<u8>,
}

pub struct HttpRegistry {
    client: reqwest::Client,
    base: String,
}

const ACCEPT: &str = "application/vnd.docker.distribution.manifest.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.index.v1+json";

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn unix_seconds(text: &str) -> Option<u64> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let base = days_from_civil(number(0, 4)?, number(5, 7)?, number(8, 10)?) * 86_400
        + number(11, 13)? * 3600
        + number(14, 16)? * 60
        + number(17, 19)?;
    let rest = text
        .get(19..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match rest.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            let seconds = hours * 3600 + minutes * 60;
            if sign == '+' {
                seconds
            } else {
                -seconds
            }
        }
        _ => 0,
    };
    u64::try_from(base - offset).ok()
}

impl HttpRegistry {
    pub fn host(&self) -> &str {
        self.base
            .split_once("://")
            .map_or(self.base.as_str(), |(_, h)| h)
    }

    pub fn new(base: &str, ca_pem: Option<&str>) -> Result<Self, String> {
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(60));
        if let Some(pem) = ca_pem {
            for cert in reqwest::Certificate::from_pem_bundle(pem.as_bytes())
                .map_err(|e| format!("the registry CA is not PEM: {e}"))?
            {
                builder = builder.add_root_certificate(cert);
            }
        }
        Ok(Self {
            client: builder.build().map_err(|e| e.to_string())?,
            base: base.trim_end_matches('/').to_owned(),
        })
    }

    async fn get(&self, path: &str, accept: bool) -> Result<Got, String> {
        let mut request = self.client.get(format!("{}{path}", self.base));
        if accept {
            request = request.header("Accept", ACCEPT);
        }
        let reply = request.send().await.map_err(|e| format!("{path}: {e}"))?;
        if !reply.status().is_success() {
            return Err(format!("{path}: the registry answered {}", reply.status()));
        }
        let header = |name: &str| {
            reply
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let digest = header("Docker-Content-Digest");
        let content_type = header("Content-Type");
        let next = header("Link")
            .and_then(|v| v.split_once('<').map(|(_, rest)| rest.to_owned()))
            .and_then(|rest| rest.split_once('>').map(|(target, _)| target.to_owned()));
        let body = reply
            .bytes()
            .await
            .map_err(|e| format!("{path}: {e}"))?
            .to_vec();
        Ok(Got {
            digest,
            content_type,
            next,
            body,
        })
    }

    async fn image(
        &self,
        repo: &str,
        body: &Value,
        want_created: bool,
    ) -> Result<(Option<u64>, BTreeMap<String, u64>), String> {
        let mut blobs = BTreeMap::new();
        let size = |v: &Value| v["size"].as_u64().unwrap_or(0);
        if let Some(config) = body["config"]["digest"].as_str() {
            blobs.insert(config.to_owned(), size(&body["config"]));
        }
        for layer in body["layers"].as_array().into_iter().flatten() {
            if let Some(layer_digest) = layer["digest"].as_str() {
                blobs.insert(layer_digest.to_owned(), size(layer));
            }
        }
        let created = match body["config"]["digest"].as_str().filter(|_| want_created) {
            Some(config) => {
                let raw = self
                    .get(&format!("/v2/{repo}/blobs/{config}"), false)
                    .await?;
                serde_json::from_slice::<Value>(&raw.body)
                    .ok()
                    .and_then(|v| v["created"].as_str().and_then(unix_seconds))
            }
            None => None,
        };
        Ok((created, blobs))
    }

    async fn manifest(
        &self,
        repo: &str,
        digest: &str,
        tags: Vec<String>,
        body: &[u8],
    ) -> Result<Manifest, String> {
        let parsed: Value =
            serde_json::from_slice(body).map_err(|e| format!("{repo}@{digest}: {e}"))?;
        let mut children = Vec::new();
        let mut created = None;
        let mut blobs = BTreeMap::new();
        if let Some(listed) = parsed["manifests"].as_array() {
            for entry in listed {
                let Some(child) = entry["digest"].as_str() else {
                    continue;
                };
                let attestation = entry["platform"]["os"].as_str() == Some("unknown")
                    || entry["annotations"]["vnd.docker.reference.type"].is_string();
                let raw = self
                    .get(&format!("/v2/{repo}/manifests/{child}"), true)
                    .await?;
                let value: Value = serde_json::from_slice(&raw.body)
                    .map_err(|e| format!("{repo}@{child}: {e}"))?;
                let (made, own) = self.image(repo, &value, !attestation).await?;
                created = created.max(made);
                blobs.extend(own);
                children.push(child.to_owned());
            }
        } else {
            (created, blobs) = self.image(repo, &parsed, true).await?;
        }
        Ok(Manifest {
            digest: digest.to_owned(),
            tags,
            created: created.unwrap_or(u64::MAX),
            children,
            blobs,
        })
    }
}

#[async_trait]
impl RegistryApi for HttpRegistry {
    async fn repos(&self) -> Result<Vec<Repo>, String> {
        let mut names = Vec::new();
        let mut path = "/v2/_catalog?n=1000".to_owned();
        loop {
            let got = self.get(&path, false).await?;
            let page: Value =
                serde_json::from_slice(&got.body).map_err(|e| format!("catalog: {e}"))?;
            names.extend(
                page["repositories"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_str().map(str::to_owned)),
            );
            match got.next {
                Some(next) => path = next.trim_start_matches(self.base.as_str()).to_owned(),
                None => break,
            }
        }
        let mut repos = Vec::new();
        for name in names {
            let tagged = self.get(&format!("/v2/{name}/tags/list"), false).await?;
            let listed: Value =
                serde_json::from_slice(&tagged.body).map_err(|e| format!("{name}: {e}"))?;
            let mut by_digest: BTreeMap<String, (Vec<String>, Vec<u8>)> = BTreeMap::new();
            for tag in listed["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let got = self
                    .get(&format!("/v2/{name}/manifests/{tag}"), true)
                    .await?;
                let digest = got
                    .digest
                    .unwrap_or_else(|| format!("sha256:{:x}", Sha256::digest(&got.body)));
                let entry = by_digest.entry(digest).or_default();
                entry.0.push(tag.to_owned());
                entry.1 = got.body;
            }
            let mut manifests = Vec::new();
            for (digest, (tags, raw)) in by_digest {
                manifests.push(self.manifest(&name, &digest, tags, &raw).await?);
            }
            repos.push(Repo { name, manifests });
        }
        Ok(repos)
    }

    async fn pin(&self, repo: &str, digest: &str) -> Result<(), String> {
        let got = self
            .get(&format!("/v2/{repo}/manifests/{digest}"), true)
            .await?;
        let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
        let tag = format!("keep-{}", hex.get(..12).unwrap_or(hex));
        let reply = self
            .client
            .put(format!("{}/v2/{repo}/manifests/{tag}", self.base))
            .header(
                "Content-Type",
                got.content_type
                    .unwrap_or_else(|| "application/vnd.oci.image.manifest.v1+json".into()),
            )
            .body(got.body)
            .send()
            .await
            .map_err(|e| format!("{repo}@{digest}: {e}"))?;
        if reply.status().is_success() {
            Ok(())
        } else {
            Err(format!(
                "{repo}@{digest}: the registry answered {} to tagging it {tag}",
                reply.status()
            ))
        }
    }

    async fn delete(&self, repo: &str, digest: &str) -> Result<(), RegistryError> {
        let reply = self
            .client
            .delete(format!("{}/v2/{repo}/manifests/{digest}", self.base))
            .send()
            .await
            .map_err(|e| RegistryError::Failed(e.to_string()))?;
        match reply.status().as_u16() {
            200..=299 | 404 => Ok(()),
            405 => Err(RegistryError::DeletesOff),
            other => Err(RegistryError::Failed(format!(
                "the registry answered {other}"
            ))),
        }
    }
}

pub struct LocalShell;

pub fn local_host() -> HostSpec {
    HostSpec {
        name: "local".into(),
        ssh: None,
        address: None,
    }
}

#[async_trait]
impl HostShell for LocalShell {
    async fn run(&self, _host: &HostSpec, command: &str) -> Result<String, String> {
        let out = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "{}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    async fn tcp_open(&self, address: &str, port: u16) -> bool {
        tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::TcpStream::connect((address, port)),
        )
        .await
        .is_ok_and(|connected| connected.is_ok())
    }
}

pub fn remember(dir: &Path, plan: &Plan) {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let _ = std::fs::write(
        dir.join("registry-summary.json"),
        serde_json::json!({"at": at, "total": plan.total_bytes, "kept": plan.kept_bytes})
            .to_string(),
    );
}

pub fn remembered(dir: &Path, max_age_secs: u64) -> Option<Plan> {
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("registry-summary.json")).ok()?)
            .ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    (now.saturating_sub(saved["at"].as_u64()?) <= max_age_secs).then(|| Plan {
        total_bytes: saved["total"].as_u64().unwrap_or(0),
        kept_bytes: saved["kept"].as_u64().unwrap_or(0),
        ..Plan::default()
    })
}

pub fn keep_for(
    config: &DepotConfig,
    images: &BTreeMap<String, Image>,
    keep_last: Option<usize>,
) -> Result<Keep, String> {
    let mut approved: Vec<String> = images.values().map(|i| i.reference.clone()).collect();
    let mut guards = None;
    if let Some(file) = config
        .source
        .as_deref()
        .and_then(Path::parent)
        .map(|dir| dir.join("setup.toml"))
    {
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                let setup = crate::setup_config::SetupSettings::parse(&text).map_err(|e| {
                    format!(
                        "{} does not parse ({e}); its guard_images are approved images, so fix it or move it away before pruning",
                        file.display()
                    )
                })?;
                let named: Vec<String> = setup
                    .guard_images
                    .into_values()
                    .chain(setup.guard_image)
                    .collect();
                guards = Some(named.len());
                approved.extend(named);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        }
    }
    let hosts: BTreeSet<&str> = approved.iter().filter_map(|r| reference(r).host).collect();
    Ok(Keep {
        registry: match hosts.len() {
            1 => hosts.first().copied().unwrap_or_default().to_owned(),
            _ => String::new(),
        },
        approved,
        keep_last: keep_last.unwrap_or(config.cleanup.registry_keep_last as usize),
        guards,
    })
}

pub fn open(
    config: &DepotConfig,
    images: &BTreeMap<String, Image>,
    registry: Option<&str>,
    ca: Option<&Path>,
) -> Result<HttpRegistry, String> {
    let base = match registry {
        Some(given) if given.contains("://") => given.to_owned(),
        Some(given) => format!("https://{given}"),
        None => {
            let hosts: BTreeSet<&str> = images
                .values()
                .filter_map(|i| i.reference.split_once('/'))
                .map(|(host, _)| host)
                .filter(|host| host.contains(['.', ':']) || *host == "localhost")
                .collect();
            match hosts.len() {
                1 => format!("https://{}", hosts.first().copied().unwrap_or_default()),
                0 => {
                    return Err(
                        "no approved image names a registry; pass --registry host:port".into(),
                    )
                }
                _ => {
                    return Err(format!(
                    "the approved images name several registries ({}); pass --registry host:port",
                    hosts.into_iter().collect::<Vec<_>>().join(", ")
                ))
                }
            }
        }
    };
    let ca_file = ca
        .map(Path::to_path_buf)
        .or_else(|| config.client.ca_file.clone())
        .or_else(|| config.server.bus_ca.clone().filter(|p| p.exists()));
    let pem = match ca_file {
        Some(path) => Some(std::fs::read_to_string(&path).map_err(|e| {
            format!(
                "cannot read the CA {}: {e}; pass --ca <file>",
                path.display()
            )
        })?),
        None => None,
    };
    HttpRegistry::new(&base, pem.as_deref())
}

pub fn run(action: crate::cli::RegistryAction, config: Option<&Path>, json: bool) -> u8 {
    let crate::cli::RegistryAction::Prune {
        dry_run,
        keep_last,
        no_collect,
        container,
        registry,
        ca,
    } = action;
    let config = match DepotConfig::load(busfactory_depot_core::config::discover(config).as_deref())
    {
        Ok(config) => config,
        Err(e) => {
            eprintln!("depot: {} [{}]", e.message, e.code.as_str());
            return exit::VALIDATION;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("depot: {e}");
            return exit::INFRASTRUCTURE;
        }
    };
    let keep = match keep_for(&config, &config.images, keep_last.map(|n| n as usize)) {
        Ok(keep) => keep,
        Err(why) => {
            eprintln!("depot: {why}");
            return exit::VALIDATION;
        }
    };
    let outcome =
        open(&config, &config.images, registry.as_deref(), ca.as_deref()).and_then(|api| {
            let mut keep = keep.clone();
            if !keep.registry.is_empty() && keep.registry != api.host() {
                eprintln!(
                    "depot: note: the approved images name {}, --registry is {}; images are matched by repository name, whatever the host is spelled",
                    keep.registry,
                    api.host()
                );
            }
            keep.registry = api.host().to_owned();
            runtime.block_on(prune(
                &api,
                &LocalShell,
                &local_host(),
                &keep,
                &container,
                dry_run,
                !no_collect,
            ))
        });
    let report = match outcome {
        Ok(report) => report,
        Err(why) => {
            eprintln!("depot: {why}");
            return exit::INFRASTRUCTURE;
        }
    };
    if json {
        let dropped: Vec<Value> = report
            .plan
            .drop
            .iter()
            .map(|d| serde_json::json!({"repo": d.repo, "digest": d.digest, "tags": d.tags}))
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "dry_run": dry_run,
                "dropped": dropped,
                "unpinned": report.plan.unpinned.iter().map(|u| serde_json::json!({"repo": u.repo, "digest": u.digest})).collect::<Vec<_>>(),
                "pinned": report.pinned,
                "guard_images": keep.guards,
                "deleted": report.deleted,
                "failed": report.failed,
                "collected": report.collected,
                "registry_bytes": report.plan.total_bytes,
                "freed_bytes": report.plan.freed_bytes(),
            })
        );
    } else {
        match keep.guards {
            Some(n) => println!("{n} guard images from setup.toml count as approved"),
            None => println!("no setup.toml beside the config: guard images are kept only while a service runs them"),
        }
        for u in &report.plan.unpinned {
            println!(
                "{} {}@{}: approved or running, but no tag lists it, so the collection would delete it",
                if dry_run { "would tag" } else { "tagged" },
                u.repo,
                u.digest
            );
        }
        if dry_run {
            println!("the collection also removes every manifest no tag lists (the registry cannot list them)");
        }
        for d in &report.plan.drop {
            println!(
                "{} {}@{} ({})",
                if dry_run { "would drop" } else { "dropped" },
                d.repo,
                d.digest,
                d.tags.join(", ")
            );
        }
        println!(
            "registry holds {}; {} manifests {}, freeing {}{}",
            gib(report.plan.total_bytes),
            report.plan.drop.len(),
            if dry_run { "would go" } else { "went" },
            gib(report.plan.freed_bytes()),
            if report.collected {
                " (garbage collected)"
            } else {
                ""
            }
        );
        for why in &report.failed {
            eprintln!("depot: not deleted: {why}");
        }
    }
    if report.failed.is_empty() {
        0
    } else {
        exit::INFRASTRUCTURE
    }
}
