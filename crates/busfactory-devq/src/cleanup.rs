use async_trait::async_trait;

pub const DISK_FULL: &str = "disk full";

#[derive(Clone, Debug)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

#[derive(Clone, Debug)]
pub struct ImageInfo {
    pub id: String,
    pub tags: Vec<String>,
    pub digests: Vec<String>,
    pub size: u64,
    pub created: u64,
    pub last_used: Option<u64>,
    pub in_use: bool,
    pub dangling: bool,
}

#[derive(Clone, Debug)]
pub struct Resource {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    pub created_by_pool: bool,
    pub created: u64,
}

pub struct Policy {
    pub approved: Vec<String>,
    pub keep_last: usize,
    pub protected: Vec<String>,
    pub free_floor_percent: u8,
    pub cache_max_age_hours: u32,
}

#[derive(Debug)]
pub struct Removed {
    pub kind: &'static str,
    pub what: String,
    pub bytes: u64,
}

#[derive(Debug, Default)]
pub struct SweepReport {
    pub free_before_percent: u8,
    pub free_after_percent: u8,
    pub removed: Vec<Removed>,
    pub failed: Vec<String>,
    pub freed: u64,
    pub disk_full: bool,
}

impl SweepReport {
    pub fn reason(&self) -> Option<&'static str> {
        None
    }
}

#[derive(Debug, Default)]
pub struct Freed {
    pub bytes: u64,
    pub removed: Vec<String>,
}

#[async_trait]
pub trait NodeDocker: Send + Sync {
    async fn space(&self) -> Result<Space, String>;
    async fn images(&self) -> Result<Vec<ImageInfo>, String>;
    async fn remove_image(&self, id: &str) -> Result<u64, String>;
    async fn prune_build_cache(&self, older_than_hours: u32) -> Result<u64, String>;
    async fn stopped_containers(&self) -> Result<Vec<Resource>, String>;
    async fn unused_volumes(&self) -> Result<Vec<Resource>, String>;
    async fn remove_container(&self, id: &str) -> Result<u64, String>;
    async fn remove_volume(&self, id: &str) -> Result<u64, String>;
    async fn leftovers(&self, service: &str) -> Result<Vec<Resource>, String>;
}

pub async fn trim_images(_node: &dyn NodeDocker, _policy: &Policy) -> Result<SweepReport, String> {
    Ok(SweepReport::default())
}

pub async fn sweep(_node: &dyn NodeDocker, _policy: &Policy) -> Result<SweepReport, String> {
    Ok(SweepReport::default())
}

pub async fn after_task(_node: &dyn NodeDocker, _service: &str) -> Result<Freed, String> {
    Ok(Freed::default())
}

pub fn retention_for_ceiling(_entries: &[(u64, u64)], _ceiling: u64, retention_days: u32) -> u32 {
    retention_days
}
