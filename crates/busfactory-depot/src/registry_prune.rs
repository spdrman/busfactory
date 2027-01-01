use std::collections::BTreeMap;

use async_trait::async_trait;
use busfactory_depot_core::probe::{HostShell, HostSpec};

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
    pub total_bytes: u64,
    pub kept_bytes: u64,
}

impl Plan {
    pub fn freed_bytes(&self) -> u64 {
        self.total_bytes - self.kept_bytes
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
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub plan: Plan,
    pub deleted: usize,
    pub collected: bool,
}

pub fn plan(_repos: &[Repo], _keep: &Keep, _in_use: &[String]) -> Result<Plan, String> {
    Ok(Plan::default())
}

pub async fn in_use_images(
    _shell: &dyn HostShell,
    _host: &HostSpec,
) -> Result<Vec<String>, String> {
    Err("not built".into())
}

pub async fn collect_garbage(
    _shell: &dyn HostShell,
    _host: &HostSpec,
    _container: &str,
) -> Result<(), String> {
    Err("not built".into())
}

pub async fn prune(
    _api: &dyn RegistryApi,
    _shell: &dyn HostShell,
    _host: &HostSpec,
    _keep: &Keep,
    _container: &str,
    _dry_run: bool,
    _collect: bool,
) -> Result<Report, String> {
    Err("not built".into())
}

pub struct HttpRegistry;

impl HttpRegistry {
    pub fn new(_base: &str, _ca_pem: Option<&str>) -> Result<Self, String> {
        Err("not built".into())
    }
}

#[async_trait]
impl RegistryApi for HttpRegistry {
    async fn repos(&self) -> Result<Vec<Repo>, String> {
        Err("not built".into())
    }

    async fn delete(&self, _repo: &str, _digest: &str) -> Result<(), RegistryError> {
        Err(RegistryError::Failed("not built".into()))
    }
}
