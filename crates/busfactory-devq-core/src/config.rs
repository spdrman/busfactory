//! The TOML configuration (spec section 6), shared by the coordinator and the clients.
//!
//! Precedence: command line flags, then the file `DEVQ_CONFIG` names, then the file in the user's
//! config directory, then the built-in defaults. A flag overrides the one value it names.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

use crate::backend::MAX_POOL_NAME;
use crate::error::{DevqError, ErrorCode};
use crate::id::JobId;
use crate::request::{is_name, ArtifactPattern, JobRequest, Priority, DEFAULT_PIDS_LIMIT};
use crate::resources::{parse_bytes, parse_cpu, ResourceRequest};
use crate::worker::{Arch, Platform};

pub const CONFIG_ENV: &str = "DEVQ_CONFIG";
/// The image alias used when neither a flag nor a profile names one.
pub const DEFAULT_IMAGE: &str = "rust";
/// The execution timeout used when neither a flag nor a profile gives one.
pub const DEFAULT_EXECUTION_TIMEOUT_SECONDS: u64 = 1800;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DevqConfig {
    pub pool: Pool,
    pub server: Server,
    pub client: Client,
    pub limits: Limits,
    pub cleanup: Cleanup,
    /// Added to the built-in profiles; the same name replaces one.
    pub profiles: BTreeMap<String, Profile>,
    pub images: BTreeMap<String, Image>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pool {
    pub name: String,
    /// `key=value` a node needs to take jobs.
    pub node_label: String,
    pub max_outstanding_services: u32,
    pub max_accepted_jobs: u32,
}

impl Default for Pool {
    fn default() -> Self {
        Self {
            name: "local".into(),
            node_label: "devq.enabled=true".into(),
            max_outstanding_services: 32,
            max_accepted_jobs: 1000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    /// Anything but loopback needs `tls_cert` and `tls_key`.
    pub listen: String,
    pub state_dir: PathBuf,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    /// Client tokens and their principals; readable by the coordinator's account only.
    pub tokens_file: Option<PathBuf>,
    /// How worker containers reach the coordinator. With it the pool's images run `devq-runner`,
    /// which reports back here; without it a job's argv is the container's command.
    pub worker_url: Option<String>,
    /// The CA (PEM) workers check the coordinator's certificate against, when it is not public.
    pub worker_ca: Option<PathBuf>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:8787".into(),
            state_dir: PathBuf::from("devq-state"),
            tls_cert: None,
            tls_key: None,
            tokens_file: None,
            worker_url: None,
            worker_ca: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Client {
    pub url: String,
    /// The bearer token's file. Tokens are never written in this config.
    pub token_file: Option<PathBuf>,
    pub ca_file: Option<PathBuf>,
    /// Directories a snapshot may be taken from. Empty allows the current worktree only.
    pub workspace_roots: Vec<PathBuf>,
    /// Added to the built-in secret exclusions of snapshots.
    pub exclude: Vec<String>,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            url: "http://127.0.0.1:8787".into(),
            token_file: None,
            ca_file: None,
            workspace_roots: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cleanup {
    pub free_floor_percent: u8,
    pub keep_last_images: u32,
    pub build_cache_max_age_hours: u32,
    pub state_dir_ceiling: String,
    pub docker_hosts: BTreeMap<String, String>,
    pub helper_image: String,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self {
            free_floor_percent: 20,
            keep_last_images: 3,
            build_cache_max_age_hours: 72,
            state_dir_ceiling: "50GiB".into(),
            docker_hosts: BTreeMap::new(),
            helper_image: "alpine:3.20".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Per job.
    #[serde(deserialize_with = "cpu_text")]
    pub max_cpu: String,
    pub max_memory: String,
    pub max_snapshot: String,
    pub max_log_per_job: String,
    pub max_artifacts_per_job: String,
    pub queue_timeout_seconds: u64,
    pub max_execution_timeout_seconds: u64,
    pub max_concurrent_staging: u32,
    pub retention_days: u32,
    /// How long one artifact upload from a runner may take, start to end.
    pub artifact_upload_timeout_seconds: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_cpu: "16".into(),
            max_memory: "64GiB".into(),
            max_snapshot: "1GiB".into(),
            max_log_per_job: "32MiB".into(),
            max_artifacts_per_job: "1GiB".into(),
            queue_timeout_seconds: 14_400,
            max_execution_timeout_seconds: 86_400,
            max_concurrent_staging: 4,
            retention_days: 7,
            artifact_upload_timeout_seconds: 900,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(deserialize_with = "cpu_text")]
    pub cpu: String,
    pub memory: String,
    pub execution_timeout_seconds: u64,
    #[serde(default)]
    pub image: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    /// `repository@sha256:<digest>`; tags are refused.
    pub reference: String,
    #[serde(default)]
    pub platform: Platform,
}

/// TOML may write a CPU count as `4`, `2.5` or `"2.5"`.
fn cpu_text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Cpu {
        Int(u64),
        Float(f64),
        Text(String),
    }
    Ok(match Cpu::deserialize(d)? {
        Cpu::Int(n) => n.to_string(),
        Cpu::Float(n) => n.to_string(),
        Cpu::Text(s) => s,
    })
}

/// A job as a person or an agent describes it, before the profile is applied.
#[derive(Clone, Debug, Default)]
pub struct JobSpec {
    pub argv: Vec<String>,
    pub profile: Option<String>,
    pub cpu: Option<String>,
    pub memory: Option<String>,
    pub image: Option<String>,
    pub cwd: Option<String>,
    pub platform: Option<Platform>,
    pub execution_timeout_seconds: Option<u64>,
    pub queue_timeout_seconds: Option<u64>,
    pub env: BTreeMap<String, String>,
    pub artifacts: Vec<ArtifactPattern>,
    /// A fresh one is made when absent, so only a caller that repeats a key gets deduplication.
    pub idempotency_key: Option<String>,
    pub snapshot: Option<String>,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub priority: Priority,
}

/// `90`, `45s`, `30m`, `2h` into seconds.
pub fn parse_duration_seconds(text: &str) -> Result<u64, DevqError> {
    let t = text.trim();
    let (number, unit) = match t.char_indices().last() {
        Some((i, 's')) => (&t[..i], 1),
        Some((i, 'm')) => (&t[..i], 60),
        Some((i, 'h')) => (&t[..i], 3600),
        _ => (t, 1),
    };
    number
        .parse::<u64>()
        .ok()
        .filter(|_| number.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| {
            DevqError::new(
                ErrorCode::InvalidArgument,
                format!("duration {text:?} is not like 90, 45s, 30m or 2h"),
            )
        })
}

/// The config file to read: the flag, else `DEVQ_CONFIG`, else `<config home>/devq/config.toml`
/// if it exists. A path named by the flag or the variable must exist; `load` reports it if not.
pub fn config_path(
    flag: Option<&Path>,
    env: Option<&Path>,
    config_home: Option<&Path>,
) -> Option<PathBuf> {
    flag.or(env.filter(|p| !p.as_os_str().is_empty()))
        .map(Path::to_path_buf)
        .or_else(|| {
            config_home
                .map(|h| h.join("devq").join("config.toml"))
                .filter(|p| p.is_file())
        })
}

/// [`config_path`] with this process's environment.
pub fn discover(flag: Option<&Path>) -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let home = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")));
    config_path(flag, var(CONFIG_ENV).as_deref(), home.as_deref())
}

fn invalid(message: String) -> DevqError {
    DevqError::new(ErrorCode::InvalidConfig, message)
}

impl DevqConfig {
    /// Parses and validates. Unknown keys are errors, so a typo cannot silently lift a limit.
    pub fn parse(text: &str) -> Result<Self, DevqError> {
        let config: Self = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    /// Reads the file, or the defaults when there is none.
    pub fn load(path: Option<&Path>) -> Result<Self, DevqError> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let text = std::fs::read_to_string(path)
            .map_err(|e| invalid(format!("cannot read {}: {e}", path.display())))?;
        Self::parse(&text).map_err(|e| invalid(format!("{}: {}", path.display(), e.message)))
    }

    pub fn validate(&self) -> Result<(), DevqError> {
        let pool = &self.pool.name;
        if !is_name(pool) || pool.len() > MAX_POOL_NAME || pool.contains(['.', '_']) {
            return Err(invalid(format!(
                "pool.name {pool:?} must be 1 to {MAX_POOL_NAME} lower case letters, digits or `-` (it goes into service names)"
            )));
        }
        if !self
            .pool
            .node_label
            .split_once('=')
            .is_some_and(|(k, v)| !k.is_empty() && !v.is_empty())
        {
            return Err(invalid(format!(
                "pool.node_label {:?} must be `key=value`",
                self.pool.node_label
            )));
        }
        if self.pool.max_outstanding_services == 0 || self.pool.max_accepted_jobs == 0 {
            return Err(invalid(
                "pool.max_outstanding_services and max_accepted_jobs must be at least 1".into(),
            ));
        }
        if !(1..=90).contains(&self.cleanup.free_floor_percent) {
            return Err(invalid(format!(
                "cleanup.free_floor_percent {} must be 1 to 90",
                self.cleanup.free_floor_percent
            )));
        }
        parse_bytes(&self.cleanup.state_dir_ceiling)
            .map_err(|e| invalid(format!("cleanup.state_dir_ceiling: {}", e.message)))?;
        let listen: SocketAddr = self.server.listen.parse().map_err(|_| {
            invalid(format!(
                "server.listen {:?} must be `IP:PORT`",
                self.server.listen
            ))
        })?;
        if self.server.tls_cert.is_some() != self.server.tls_key.is_some() {
            return Err(invalid(
                "server.tls_cert and server.tls_key go together".into(),
            ));
        }
        if !listen.ip().is_loopback() && self.server.tls_cert.is_none() {
            return Err(invalid(format!(
                "server.listen {listen} is not loopback, so server.tls_cert and server.tls_key are required"
            )));
        }
        if let Some(url) = &self.server.worker_url {
            let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"];
            if !url.starts_with("https://") && !loopback.iter().any(|l| url.starts_with(l)) {
                return Err(invalid(format!(
                    "server.worker_url {url:?} must be https, so a job's token is not sent in the clear"
                )));
            }
        }
        let cap = self.cap()?;
        for (key, value) in [
            ("max_snapshot", &self.limits.max_snapshot),
            ("max_log_per_job", &self.limits.max_log_per_job),
            ("max_artifacts_per_job", &self.limits.max_artifacts_per_job),
        ] {
            parse_bytes(value).map_err(|e| invalid(format!("limits.{key}: {e}")))?;
        }
        if self.limits.queue_timeout_seconds == 0
            || self.limits.max_execution_timeout_seconds == 0
            || self.limits.max_concurrent_staging == 0
            || self.limits.artifact_upload_timeout_seconds == 0
        {
            return Err(invalid(
                "limits: timeouts and max_concurrent_staging must be at least 1".into(),
            ));
        }
        for (name, image) in &self.images {
            let pinned = image
                .reference
                .split_once("@sha256:")
                .is_some_and(|(repo, digest)| {
                    !repo.is_empty() && crate::snapshot::is_digest(digest)
                });
            if !is_name(name) || !pinned {
                return Err(invalid(format!(
                    "images.{name}: the alias must be lower case and the reference `repository@sha256:<64 hex digits>`, got {:?}",
                    image.reference
                )));
            }
        }
        for (name, profile) in &self.profiles {
            let at = |e: DevqError| invalid(format!("profiles.{name}: {e}"));
            let r = ResourceRequest::parse(&profile.cpu, &profile.memory).map_err(at)?;
            r.check_cap(&cap).map_err(at)?;
            if !is_name(name) || profile.execution_timeout_seconds == 0 {
                return Err(invalid(format!(
                    "profiles.{name}: needs a lower case name and a positive timeout"
                )));
            }
        }
        Ok(())
    }

    /// The per-job resource ceiling.
    pub fn cap(&self) -> Result<ResourceRequest, DevqError> {
        Ok(ResourceRequest {
            nano_cpus: parse_cpu(&self.limits.max_cpu)
                .map_err(|e| invalid(format!("limits.max_cpu: {e}")))?,
            memory_bytes: parse_bytes(&self.limits.max_memory)
                .map_err(|e| invalid(format!("limits.max_memory: {e}")))?,
        })
    }

    /// A profile of this config, else the built-in one.
    pub fn profile(&self, name: &str) -> Result<Profile, DevqError> {
        // The starter profiles of spec section 3.1: name, CPUs, memory, minutes.
        const STARTER_PROFILES: [(&str, &str, &str, u64); 6] = [
            ("lint", "1", "2GiB", 10),
            ("unit-test", "2", "4GiB", 30),
            ("build", "4", "8GiB", 45),
            ("integration", "4", "8GiB", 45),
            ("e2e", "4", "16GiB", 60),
            ("release-build", "8", "16GiB", 90),
        ];
        if let Some(p) = self.profiles.get(name) {
            return Ok(p.clone());
        }
        STARTER_PROFILES
            .iter()
            .find(|p| p.0 == name)
            .map(|&(_, cpu, memory, minutes)| Profile {
                cpu: cpu.into(),
                memory: memory.into(),
                execution_timeout_seconds: minutes * 60,
                image: None,
            })
            .ok_or_else(|| {
                let mut names: Vec<&str> = STARTER_PROFILES.iter().map(|p| p.0).collect();
                names.extend(self.profiles.keys().map(String::as_str));
                names.sort_unstable();
                names.dedup();
                DevqError::new(
                    ErrorCode::UnknownProfile,
                    format!("unknown profile {name:?}; one of: {}", names.join(", ")),
                )
            })
    }

    /// What a client sends: the profile with the flags laid over it, then checked.
    pub fn request(&self, spec: JobSpec) -> Result<JobRequest, DevqError> {
        let profile = spec
            .profile
            .as_deref()
            .map(|n| self.profile(n))
            .transpose()?;
        let pick = |flag: Option<String>, from: Option<&String>, what: &str| {
            flag.or_else(|| from.cloned()).ok_or_else(|| {
                DevqError::new(
                    ErrorCode::InvalidResourceRequest,
                    format!(
                        "no {what}: give --{what}, or a --profile; jobs never run without a limit"
                    ),
                )
            })
        };
        let cpu = pick(spec.cpu, profile.as_ref().map(|p| &p.cpu), "cpu")?;
        let memory = pick(spec.memory, profile.as_ref().map(|p| &p.memory), "memory")?;
        let image = spec
            .image
            .or_else(|| profile.as_ref().and_then(|p| p.image.clone()))
            .unwrap_or_else(|| DEFAULT_IMAGE.into());
        let platform = spec
            .platform
            .or_else(|| self.images.get(&image).map(|i| i.platform))
            .unwrap_or_default();
        let request = JobRequest {
            argv: spec.argv,
            cwd: spec.cwd.unwrap_or_else(|| ".".into()),
            image,
            resources: ResourceRequest::parse(&cpu, &memory)?,
            platform,
            queue_timeout_seconds: spec.queue_timeout_seconds,
            execution_timeout_seconds: spec
                .execution_timeout_seconds
                .or_else(|| profile.as_ref().map(|p| p.execution_timeout_seconds))
                .unwrap_or(DEFAULT_EXECUTION_TIMEOUT_SECONDS),
            pids_limit: DEFAULT_PIDS_LIMIT,
            env: spec.env,
            artifacts: spec.artifacts,
            idempotency_key: spec
                .idempotency_key
                .unwrap_or_else(|| JobId::new().to_string()),
            snapshot: spec.snapshot,
            profile: spec.profile,
            project: spec.project,
            agent: spec.agent,
            priority: spec.priority,
        };
        request.check()?;
        Ok(request)
    }

    pub fn fan_out(&self, spec: JobSpec) -> Result<Vec<JobRequest>, DevqError> {
        let key = spec.idempotency_key.clone();
        let first = self.request(spec)?;
        let family = first.image.clone();
        let mut found: Vec<(String, Platform)> = Vec::new();
        for arch in [Arch::Amd64, Arch::Arm64] {
            let suffixed = format!("{family}-{}", arch.as_str());
            let alias = [suffixed, family.clone()]
                .into_iter()
                .find(|a| self.images.get(a).is_some_and(|i| i.platform.arch == arch));
            if let Some(alias) = alias.filter(|a| !found.iter().any(|(f, _)| f == a)) {
                found.push((alias, Platform { arch }));
            }
        }
        if found.len() < 2 {
            return Ok(vec![first]);
        }
        found
            .into_iter()
            .map(|(image, platform)| {
                let mut request = first.clone();
                request.image = image;
                request.platform = platform;
                request.idempotency_key = match &key {
                    Some(k) => format!("{k}-{}", platform.arch.as_str()),
                    None => JobId::new().to_string(),
                };
                request.check()?;
                Ok(request)
            })
            .collect()
    }

    /// The coordinator's admission check; returns the approved image the alias names.
    pub fn admit(&self, request: &JobRequest) -> Result<&Image, DevqError> {
        request.check()?;
        let image = self.images.get(&request.image).ok_or_else(|| {
            let known: Vec<&str> = self.images.keys().map(String::as_str).collect();
            DevqError::new(
                ErrorCode::UnknownImageAlias,
                format!(
                    "unknown image alias {:?}; this pool approves: {}",
                    request.image,
                    if known.is_empty() {
                        "none (add [images.<alias>])".to_string()
                    } else {
                        known.join(", ")
                    }
                ),
            )
        })?;
        if image.platform != request.platform {
            return Err(DevqError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "image {:?} is built for {}, the job asks for {}: pass --platform {} or use an image built for {}",
                    request.image,
                    image.platform.arch.as_str(),
                    request.platform.arch.as_str(),
                    image.platform.arch.as_str(),
                    request.platform.arch.as_str()
                ),
            ));
        }
        request.resources.check_cap(&self.cap()?)?;
        if request.execution_timeout_seconds > self.limits.max_execution_timeout_seconds {
            return Err(DevqError::new(
                ErrorCode::ResourceCapExceeded,
                format!(
                    "execution timeout {}s is over this pool's limit of {}s",
                    request.execution_timeout_seconds, self.limits.max_execution_timeout_seconds
                ),
            ));
        }
        Ok(image)
    }
}
