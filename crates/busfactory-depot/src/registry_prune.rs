use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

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
    digest: Option<&'a str>,
    repo: &'a str,
    tag: Option<&'a str>,
}

fn reference(text: &str) -> Reference<'_> {
    let (name, digest) = match text.split_once('@') {
        Some((name, digest)) => (name, Some(digest)),
        None => (text, None),
    };
    let path = match name.split_once('/') {
        Some((host, rest)) if host.contains(['.', ':']) || host == "localhost" => rest,
        _ => name,
    };
    let (repo, tag) = match path.rfind(':') {
        Some(at) if !path[at..].contains('/') => (&path[..at], Some(&path[at + 1..])),
        _ => (path, None),
    };
    Reference { digest, repo, tag }
}

fn protects(protected: &[Reference<'_>], repo: &str, manifest: &Manifest) -> bool {
    protected.iter().any(|p| {
        p.digest == Some(manifest.digest.as_str())
            || (p.digest.is_none()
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
        unpinned: Vec::new(),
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
    let mut images = lines(
        shell,
        host,
        "docker service ls -q | xargs -r docker service inspect --format '{{.Spec.TaskTemplate.ContainerSpec.Image}}'",
    )
    .await
    .map_err(|e| format!("cannot list the images the services run (is this the Swarm manager?): {e}"))?;
    images.extend(
        lines(shell, host, "docker ps --format '{{.Image}}'")
            .await
            .map_err(|e| format!("cannot list the images the containers run: {e}"))?,
    );
    images.sort();
    images.dedup();
    Ok(images)
}

pub async fn collect_garbage(
    shell: &dyn HostShell,
    host: &HostSpec,
    container: &str,
) -> Result<(), String> {
    if !safe_name(container) {
        return Err(format!("{container:?} is not a container name"));
    }
    let facts = shell
        .run(
            host,
            &format!(
                "docker inspect -f '{{{{.Config.Image}}}} {{{{range .Config.Cmd}}}}{{{{.}}}} {{{{end}}}}' {container}"
            ),
        )
        .await
        .map_err(|e| format!("cannot inspect the container {container}: {e}"))?;
    let words: Vec<&str> = facts.split_whitespace().collect();
    let (Some(image), Some(config)) = (words.first(), words.last().filter(|_| words.len() > 1))
    else {
        return Err(format!(
            "{container} shows no image or config file: {facts:.80}"
        ));
    };
    if !safe_name(image) || !safe_name(config) {
        return Err(format!(
            "{container} has an image or config path I will not put in a command"
        ));
    }
    shell
        .run(host, &format!("docker stop {container}"))
        .await
        .map_err(|e| format!("cannot stop {container}, so nothing was collected: {e}"))?;
    let collected = shell
        .run(
            host,
            &format!(
                "docker run --rm --volumes-from {container} --entrypoint registry {image} garbage-collect --delete-untagged {config}"
            ),
        )
        .await;
    let started = shell.run(host, &format!("docker start {container}")).await;
    let running = shell
        .run(
            host,
            &format!("docker inspect -f '{{{{.State.Running}}}}' {container}"),
        )
        .await;
    let up = matches!(&running, Ok(text) if text.trim() == "true");
    if started.is_err() || !up {
        return Err(format!(
            "{container} is not running after the collection, run docker start {container} now"
        ));
    }
    collected
        .map(drop)
        .map_err(|e| format!("the garbage collection failed ({e}); {container} was started again"))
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
    let in_use = in_use_images(shell, host).await?;
    let repos = api.repos().await?;
    let plan = plan(&repos, keep, &in_use)?;
    let mut report = Report {
        plan,
        ..Report::default()
    };
    if dry_run {
        return Ok(report);
    }
    for doomed in &report.plan.drop {
        match api.delete(&doomed.repo, &doomed.digest).await {
            Ok(()) => report.deleted += 1,
            Err(RegistryError::DeletesOff) => {
                return Err(format!("the registry refuses deletes: recreate {container} with -e REGISTRY_STORAGE_DELETE_ENABLED=true (the volume keeps the images; docs/depot/DEPLOY.md step 4), then run this again"));
            }
            Err(RegistryError::Failed(why)) => {
                report
                    .failed
                    .push(format!("{}@{}: {why}", doomed.repo, doomed.digest));
            }
        }
    }
    if collect {
        collect_garbage(shell, host, container).await?;
        report.collected = true;
    }
    Ok(report)
}

struct Got {
    digest: Option<String>,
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
        let next = header("Link")
            .and_then(|v| v.split_once('<').map(|(_, rest)| rest.to_owned()))
            .and_then(|rest| rest.split_once('>').map(|(target, _)| target.to_owned()));
        let body = reply
            .bytes()
            .await
            .map_err(|e| format!("{path}: {e}"))?
            .to_vec();
        Ok(Got { digest, next, body })
    }

    async fn image(
        &self,
        repo: &str,
        body: &Value,
    ) -> Result<(u64, BTreeMap<String, u64>), String> {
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
        let created = match body["config"]["digest"].as_str() {
            Some(config) => {
                let raw = self
                    .get(&format!("/v2/{repo}/blobs/{config}"), false)
                    .await?;
                serde_json::from_slice::<Value>(&raw.body)
                    .ok()
                    .and_then(|v| v["created"].as_str().and_then(unix_seconds))
                    .unwrap_or(u64::MAX)
            }
            None => u64::MAX,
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
        let mut created = 0;
        let mut blobs = BTreeMap::new();
        if let Some(listed) = parsed["manifests"].as_array() {
            for child in listed.iter().filter_map(|c| c["digest"].as_str()) {
                let raw = self
                    .get(&format!("/v2/{repo}/manifests/{child}"), true)
                    .await?;
                let value: Value = serde_json::from_slice(&raw.body)
                    .map_err(|e| format!("{repo}@{child}: {e}"))?;
                let (made, own) = self.image(repo, &value).await?;
                created = created.max(made);
                blobs.extend(own);
                children.push(child.to_owned());
            }
        } else {
            (created, blobs) = self.image(repo, &parsed).await?;
        }
        Ok(Manifest {
            digest: digest.to_owned(),
            tags,
            created,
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

    async fn pin(&self, _repo: &str, _digest: &str) -> Result<(), String> {
        Err("not built".into())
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

pub async fn inspect_container(
    _shell: &dyn HostShell,
    _host: &HostSpec,
    _name: &str,
) -> Result<Container, String> {
    Err("not built".into())
}

pub fn recreate_command(_container: &Container) -> Result<String, String> {
    Err("not built".into())
}

pub fn remember(_dir: &Path, _plan: &Plan) {}

pub fn remembered(_dir: &Path, _max_age_secs: u64) -> Option<Plan> {
    None
}

pub fn keep_for(
    config: &DepotConfig,
    images: &BTreeMap<String, Image>,
    keep_last: Option<usize>,
) -> Result<Keep, String> {
    let mut approved: Vec<String> = images.values().map(|i| i.reference.clone()).collect();
    let setup = config
        .source
        .as_deref()
        .and_then(Path::parent)
        .map(|dir| dir.join("setup.toml"))
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| crate::setup_config::SetupSettings::parse(&text).ok());
    if let Some(setup) = setup {
        approved.extend(setup.guard_images.into_values());
        approved.extend(setup.guard_image);
    }
    Ok(Keep {
        approved,
        keep_last: keep_last.unwrap_or(config.cleanup.registry_keep_last as usize),
        registry: String::new(),
        guards: None,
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

pub async fn read_plan(
    config: &DepotConfig,
    images: &BTreeMap<String, Image>,
) -> Result<Plan, String> {
    let api = open(config, images, None, None)?;
    let keep = keep_for(config, images, None)?;
    let report = tokio::time::timeout(
        Duration::from_secs(60),
        prune(
            &api,
            &LocalShell,
            &local_host(),
            &keep,
            "depot-registry",
            true,
            false,
        ),
    )
    .await
    .map_err(|_| "the registry took over a minute to answer".to_owned())??;
    Ok(report.plan)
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
                "deleted": report.deleted,
                "failed": report.failed,
                "collected": report.collected,
                "registry_bytes": report.plan.total_bytes,
                "freed_bytes": report.plan.freed_bytes(),
            })
        );
    } else {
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
