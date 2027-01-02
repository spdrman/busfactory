//! What a client asks for. [`PassengerRequest::check`] holds every rule that needs no configuration;
//! [`crate::config::DepotConfig::admit`] adds the operator's caps and image aliases.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::bus::{Arch, Platform};
use crate::error::{DepotError, ErrorCode};
use crate::resources::ResourceRequest;

pub const MIN_ESTIMATE_SECONDS: u64 = 5;
pub const MAX_ARGV_BYTES: usize = 64 * 1024;
pub const MAX_PARCEL_PATTERNS: usize = 64;
pub const MAX_ENV_VARS: usize = 64;
pub const MAX_EXTRA_LUGGAGE: usize = 8;
pub const MAX_REQUIRES: usize = 16;
pub const MAX_GPUS: u32 = 8;
pub const DEFAULT_PIDS_LIMIT: u32 = 1024;
pub const MAX_PIDS_LIMIT: u32 = 32_768;

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

impl Priority {
    fn is_normal(&self) -> bool {
        *self == Self::Normal
    }
}

impl std::str::FromStr for Priority {
    type Err = DepotError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "low" => Ok(Self::Low),
            "normal" => Ok(Self::Normal),
            "high" => Ok(Self::High),
            _ => Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("priority {s:?} is not one of low, normal, high"),
            )),
        }
    }
}

/// Files to bring back, as a glob relative to the passenger's working directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParcelPattern {
    pub glob: String,
    /// A passenger whose required pattern matches nothing has not succeeded.
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PassengerRequest {
    /// Executed directly, never through a shell. Ask for one with `["sh", "-lc", "..."]`.
    pub argv: Vec<String>,
    /// Relative to the luggage root.
    #[serde(default = "dot")]
    pub cwd: String,
    /// An operator-approved image alias, never an image reference.
    pub image: String,
    pub resources: ResourceRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve_memory_bytes: Option<u64>,
    #[serde(default)]
    pub platform: Platform,
    /// How long the passenger may wait before it starts. `None` takes the fleet's default.
    #[serde(default)]
    pub queue_timeout_seconds: Option<u64>,
    /// How long the command may run.
    pub execution_timeout_seconds: u64,
    #[serde(default = "pids")]
    pub pids_limit: u32,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub parcels: Vec<ParcelPattern>,
    /// Scoped to the authenticated principal. The same key with different content is a conflict.
    pub idempotency_key: String,
    /// Digest of a staged [`crate::luggage::LuggageManifest`]; `None` runs on the image alone.
    #[serde(default)]
    pub luggage: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_luggage: BTreeMap<String, String>,
    #[serde(default)]
    pub profile: Option<String>,
    /// Labels for filtering only; they grant nothing.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Priority::is_normal")]
    pub priority: Priority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gpus: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retry_on_timeout: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cache_reset: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<Alternative>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Alternative {
    pub image: String,
    pub platform: Platform,
}

pub fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn dot() -> String {
    ".".into()
}

fn pids() -> u32 {
    DEFAULT_PIDS_LIMIT
}

/// A relative path that stays under its root: no `..`, no leading `/`, no backslash or NUL.
pub fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains(['\\', '\0'])
        && path.split('/').all(|part| part != "..")
}

pub const DRIVER_LABEL: &str = "driver:";
pub const CPU_LABEL: &str = "cpu:";
pub const BUS_LABEL: &str = "bus:";

pub fn slug(text: &str) -> String {
    let mut out = String::new();
    let unmarked = text
        .to_ascii_lowercase()
        .replace("(r)", " ")
        .replace("(tm)", " ");
    for c in unmarked.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(out.trim_end_matches('-').len());
    out
}

pub fn placement_labels(
    cpu_model: Option<&str>,
    bus: Option<&str>,
) -> Result<Vec<String>, DepotError> {
    let mut labels = Vec::new();
    for (prefix, flag, value) in [
        (BUS_LABEL, "--bus", bus),
        (CPU_LABEL, "--cpu-model", cpu_model),
    ] {
        let Some(value) = value else { continue };
        let wanted = slug(value);
        if wanted.is_empty() || !is_name(&wanted) {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("{flag} {value:?} needs 1 to 64 letters or digits to match"),
            ));
        }
        labels.push(format!("{prefix}{wanted}"));
    }
    Ok(labels)
}

/// Image aliases, profile names: `[a-z0-9][a-z0-9._-]{0,63}`.
pub fn is_name(s: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

pub fn is_label(s: &str) -> bool {
    is_name(s)
        || [DRIVER_LABEL, CPU_LABEL, BUS_LABEL]
            .iter()
            .any(|prefix| s.strip_prefix(prefix).is_some_and(is_name))
}

pub fn pr_key(repo: &str, pr: u64) -> String {
    use sha2::{Digest, Sha256};
    let lower = repo.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or_default();
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let readable: String = name
        .chars()
        .map(|c| {
            if alnum(c) || "._-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .skip_while(|c| !alnum(*c))
        .take(28)
        .collect();
    let readable = if readable.is_empty() {
        "repo".to_string()
    } else {
        readable
    };
    let short: String = Sha256::digest(lower.as_bytes())
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{readable}-pr-{pr}-{short}")
}

pub fn branch_key(repo_id: &str, branch: &str) -> String {
    use sha2::{Digest, Sha256};
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let readable: String = branch
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if alnum(c) || "._-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .skip_while(|c| !alnum(*c))
        .take(40)
        .collect();
    let readable = if readable.is_empty() {
        "branch".to_string()
    } else {
        readable
    };
    let short: String = Sha256::digest(format!("{repo_id}\0{branch}").as_bytes())
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{readable}-br-{short}")
}

pub fn is_env_name(name: &str) -> bool {
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && !name.starts_with("DEPOT_")
}

impl PassengerRequest {
    pub fn seat_reservation(&self) -> ResourceRequest {
        ResourceRequest {
            nano_cpus: self.resources.nano_cpus,
            memory_bytes: self
                .reserve_memory_bytes
                .unwrap_or(self.resources.memory_bytes),
        }
    }

    fn check_cache_key(&self) -> Result<(), DepotError> {
        let invalid = |m: String| Err(DepotError::new(ErrorCode::InvalidArgument, m));
        if let Some(key) = &self.cache_key {
            if !is_name(key) {
                return invalid(format!(
                    "cache key {key:?} is not a plain name (lower case letters, digits, `.`, `_`, `-`, up to 64)"
                ));
            }
        }
        if self.cache_reset && self.cache_key.is_none() {
            return invalid("a cache reset needs a cache key".into());
        }
        if let Some(repo) = &self.repo {
            let slug = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            };
            if self.pr.is_none() {
                return invalid("a repository goes with a pull request number".into());
            }
            if !repo
                .split_once('/')
                .is_some_and(|(o, n)| slug(o) && slug(n))
            {
                return invalid(format!("repository {repo:?} is not owner/name"));
            }
        }
        if let Some(n) = self.pr {
            if n == 0 {
                return invalid("the pull request number starts at 1".into());
            }
            let Some(repo) = &self.repo else {
                return invalid(format!(
                    "pr {n} needs its repository too: repo OWNER/NAME (--repo)"
                ));
            };
            let want = pr_key(repo, n);
            if self.cache_key.as_deref() != Some(want.as_str()) {
                return invalid(format!(
                    "pr {n} of {repo} keeps its cache under the key {want}, not {:?}",
                    self.cache_key
                ));
            }
        }
        Ok(())
    }

    pub fn arches(&self) -> Vec<Arch> {
        if self.alternatives.is_empty() {
            return vec![self.platform.arch];
        }
        self.alternatives.iter().map(|a| a.platform.arch).collect()
    }

    pub fn arms(&self) -> Vec<PassengerRequest> {
        if self.alternatives.is_empty() {
            return vec![self.clone()];
        }
        self.alternatives
            .iter()
            .map(|alt| PassengerRequest {
                image: alt.image.clone(),
                platform: alt.platform,
                alternatives: Vec::new(),
                ..self.clone()
            })
            .collect()
    }

    pub fn check(&self) -> Result<(), DepotError> {
        let argv = |m: String| Err(DepotError::new(ErrorCode::InvalidArgv, m));
        let invalid = |m: String| Err(DepotError::new(ErrorCode::InvalidArgument, m));
        if self.argv.first().is_none_or(String::is_empty) {
            return argv("no command: give it after `--`, e.g. `-- cargo test`".into());
        }
        if self.argv.iter().any(|a| a.contains('\0')) {
            return argv("an argument holds a NUL byte".into());
        }
        if self.argv.iter().map(|a| a.len() + 1).sum::<usize>() > MAX_ARGV_BYTES {
            return argv(format!("the command line is over {MAX_ARGV_BYTES} bytes"));
        }
        if !is_safe_relative(&self.cwd) {
            return Err(DepotError::new(
                ErrorCode::InvalidCwd,
                format!(
                    "cwd {:?} must be a relative path inside the workspace, without `..`",
                    self.cwd
                ),
            ));
        }
        if !is_name(&self.image) {
            return Err(DepotError::new(
                ErrorCode::UnknownImageAlias,
                format!("{:?} is not an image alias (lower case letters, digits, `.`, `_`, `-`); image references are not accepted", self.image),
            ));
        }
        if !self.alternatives.is_empty() {
            let arches = self.arches();
            let distinct = arches
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            let chosen = self
                .alternatives
                .iter()
                .any(|a| a.image == self.image && a.platform == self.platform);
            if self.alternatives.len() < 2
                || distinct != arches.len()
                || !chosen
                || self.alternatives.iter().any(|a| !is_name(&a.image))
            {
                return invalid("alternatives need two or more image aliases of different architectures, one of them the passenger's own image and platform".into());
            }
        }
        self.resources.check()?;
        if self.execution_timeout_seconds == 0 {
            return invalid("the execution timeout must be at least 1 second".into());
        }
        if self.queue_timeout_seconds == Some(0) {
            return invalid("the queue timeout must be at least 1 second".into());
        }
        if self.pids_limit == 0 || self.pids_limit > MAX_PIDS_LIMIT {
            return invalid(format!(
                "the PID limit must be between 1 and {MAX_PIDS_LIMIT}"
            ));
        }
        if self.env.len() > MAX_ENV_VARS {
            return invalid(format!("at most {MAX_ENV_VARS} environment variables"));
        }
        for (k, v) in &self.env {
            if !is_env_name(k) || v.contains('\0') {
                return invalid(format!("environment variable {k:?} is not allowed (letters, digits and `_`; `DEPOT_` is reserved)"));
            }
        }
        if self.gpus > MAX_GPUS {
            return invalid(format!(
                "gpus {} is over the limit of {MAX_GPUS}",
                self.gpus
            ));
        }
        if self.requires.len() > MAX_REQUIRES {
            return invalid(format!("at most {MAX_REQUIRES} required labels"));
        }
        if let Some(label) = self.requires.iter().find(|l| !is_label(l)) {
            return invalid(format!(
                "required label {label:?} is not a plain name (lower case letters, digits, `.`, `_`, `-`), or driver:, cpu: or bus: and a name"
            ));
        }
        if self.parcels.len() > MAX_PARCEL_PATTERNS {
            return invalid(format!("at most {MAX_PARCEL_PATTERNS} parcel patterns"));
        }
        if let Some(a) = self.parcels.iter().find(|a| !is_safe_relative(&a.glob)) {
            return invalid(format!(
                "parcel pattern {:?} must be relative and without `..`",
                a.glob
            ));
        }
        let key = &self.idempotency_key;
        if key.is_empty() || key.len() > 128 || !key.chars().all(|c| c.is_ascii_graphic()) {
            return invalid(
                "the idempotency key is 1 to 128 printable ASCII characters without spaces".into(),
            );
        }
        if self.extra_luggage.len() > MAX_EXTRA_LUGGAGE {
            return invalid(format!("at most {MAX_EXTRA_LUGGAGE} extra luggage"));
        }
        for (name, digest) in &self.extra_luggage {
            if !is_env_name(name) || self.env.contains_key(name) {
                return invalid(format!(
                    "extra luggage {name:?} must be a variable name that the passenger env does not set (letters, digits and `_`; `DEPOT_` is reserved)"
                ));
            }
            if !crate::luggage::is_digest(digest) {
                return Err(DepotError::new(
                    ErrorCode::LuggageInvalid,
                    format!("{digest:?} is not a sha256 digest"),
                ));
            }
        }
        if let Some(d) = &self.luggage {
            if !crate::luggage::is_digest(d) {
                return Err(DepotError::new(
                    ErrorCode::LuggageInvalid,
                    format!("{d:?} is not a sha256 digest"),
                ));
            }
        }
        self.check_cache_key()?;
        if let Some(class) = &self.class {
            if !is_name(class) {
                return invalid(format!(
                    "class {class:?} is not a plain name (lower case letters, digits, `.`, `_`, `-`, up to 64)"
                ));
            }
        }
        if let Some(submitter) = &self.submitter {
            if !is_name(submitter) {
                return invalid(format!(
                    "submitter {submitter:?} is not a plain name (lower case letters, digits, `.`, `_`, `-`, up to 64)"
                ));
            }
        }
        if let Some(estimate) = self.estimate_seconds {
            if estimate < MIN_ESTIMATE_SECONDS {
                return invalid(format!(
                    "estimate_seconds {estimate} is below the least, at least {MIN_ESTIMATE_SECONDS} s"
                ));
            }
            if estimate > self.execution_timeout_seconds {
                return invalid(format!(
                    "estimate_seconds {estimate} is above the execution timeout of {} s",
                    self.execution_timeout_seconds
                ));
            }
        }
        if let Some(group) = &self.group {
            if !is_name(group) {
                return invalid(format!(
                    "group {group:?} is not a plain name (lower case letters, digits, `.`, `_`, `-`, up to 64)"
                ));
            }
        }
        if let Some(queue) = &self.queue {
            if !is_name(queue) {
                return invalid(format!(
                    "queue {queue:?} is not a plain name (lower case letters, digits, `.`, `_`, `-`, up to 64)"
                ));
            }
        }
        Ok(())
    }

    pub fn similarity_key(&self) -> String {
        match (&self.class, &self.profile) {
            (Some(class), profile) => format!("{:?}", ("class", class, profile, &self.image)),
            (None, Some(profile)) => format!(
                "{:?}",
                (
                    "profile",
                    profile,
                    &self.image,
                    self.argv.iter().take(2).collect::<Vec<_>>()
                )
            ),
            (None, None) => format!(
                "{:?}",
                (
                    "plain",
                    &self.image,
                    self.resources.nano_cpus,
                    self.resources.memory_bytes
                )
            ),
        }
    }
}

pub const GIT_REPO_HEADER: &str = "x-busfactory-repo";

pub fn is_git_repo(name: &str) -> bool {
    name.len() <= 100
        && name.split('/').count() <= 2
        && name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

pub fn repo_from_remote(url: &str) -> Option<String> {
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => url.split_once(':')?.1,
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.rsplit('/');
    let name = parts.next()?;
    let owner = parts.next()?;
    let repo = format!("{owner}/{name}");
    is_git_repo(&repo).then_some(repo)
}

pub fn git_repo_of(root: &std::path::Path) -> Option<String> {
    let remote = std::process::Command::new("git")
        .args(["config", "--get", "remote.origin.url"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    remote.as_deref().and_then(repo_from_remote).or_else(|| {
        root.file_name()?
            .to_str()
            .filter(|name| is_git_repo(name))
            .map(str::to_owned)
    })
}
