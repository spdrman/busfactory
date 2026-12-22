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
    pub volume: bool,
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
        self.disk_full.then_some(DISK_FULL)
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

fn percent(space: &Space) -> u8 {
    if space.total == 0 {
        return 100;
    }
    u8::try_from(space.free.min(space.total) * 100 / space.total).unwrap_or(100)
}

fn tag_matches(tag: &str, protected: &str) -> bool {
    tag == protected
        || tag.strip_prefix(protected).is_some_and(|rest| rest.starts_with(':') || rest.starts_with('/'))
}

fn keeps(image: &ImageInfo, policy: &Policy) -> bool {
    image.in_use
        || image.tags.iter().any(|tag| policy.protected.iter().any(|p| tag_matches(tag, p)))
        || image.digests.iter().any(|d| policy.approved.iter().any(|a| d.contains(a.as_str())))
}

fn removable_images(images: &[ImageInfo], keep_last: usize, policy: &Policy) -> Vec<ImageInfo> {
    let mut candidates: Vec<&ImageInfo> = images.iter().filter(|i| !keeps(i, policy)).collect();
    let (dangling, mut named): (Vec<&ImageInfo>, Vec<&ImageInfo>) = candidates.drain(..).partition(|i| i.dangling);
    named.sort_by_key(|i| std::cmp::Reverse(i.last_used.unwrap_or(i.created)));
    dangling.into_iter().chain(named.into_iter().skip(keep_last)).cloned().collect()
}

async fn drop_images(node: &dyn NodeDocker, doomed: &[ImageInfo], report: &mut SweepReport) {
    for image in doomed {
        match node.remove_image(&image.id).await {
            Ok(bytes) => {
                report.freed += bytes;
                report.removed.push(Removed { kind: "image", what: image.tags.first().cloned().unwrap_or_else(|| image.id.clone()), bytes });
            }
            Err(why) => report.failed.push(format!("image {}: {why}", image.id)),
        }
    }
}

async fn drop_cache(node: &dyn NodeDocker, older_than_hours: u32, report: &mut SweepReport) {
    match node.prune_build_cache(older_than_hours).await {
        Ok(0) => {}
        Ok(bytes) => {
            report.freed += bytes;
            report.removed.push(Removed { kind: "build cache", what: format!("older than {older_than_hours} h"), bytes });
        }
        Err(why) => report.failed.push(format!("build cache: {why}")),
    }
}

pub struct Janitor {
    pub nodes: std::collections::BTreeMap<String, std::sync::Arc<dyn NodeDocker>>,
    pub policy: Policy,
}

pub async fn trim_images(node: &dyn NodeDocker, policy: &Policy) -> Result<SweepReport, String> {
    let mut report = SweepReport { free_before_percent: percent(&node.space().await?), ..SweepReport::default() };
    let doomed = removable_images(&node.images().await?, policy.keep_last, policy);
    drop_images(node, &doomed, &mut report).await;
    drop_cache(node, policy.cache_max_age_hours, &mut report).await;
    report.free_after_percent = percent(&node.space().await?);
    Ok(report)
}

pub async fn sweep(node: &dyn NodeDocker, policy: &Policy) -> Result<SweepReport, String> {
    let mut report = SweepReport { free_before_percent: percent(&node.space().await?), ..SweepReport::default() };
    report.free_after_percent = report.free_before_percent;
    let floor = policy.free_floor_percent;
    if report.free_before_percent >= floor {
        return Ok(report);
    }

    let doomed = removable_images(&node.images().await?, 0, policy);
    drop_images(node, &doomed, &mut report).await;
    let mut now = percent(&node.space().await?);

    if now < floor {
        drop_cache(node, 0, &mut report).await;
        now = percent(&node.space().await?);
    }

    for container in node.stopped_containers().await?.into_iter().filter(|c| c.created_by_pool) {
        if now >= floor {
            break;
        }
        match node.remove_container(&container.id).await {
            Ok(bytes) => {
                report.freed += bytes;
                report.removed.push(Removed { kind: "container", what: container.name.clone(), bytes });
            }
            Err(why) => report.failed.push(format!("container {}: {why}", container.id)),
        }
        now = percent(&node.space().await?);
    }

    for volume in node.unused_volumes().await?.into_iter().filter(|v| v.created_by_pool) {
        if now >= floor {
            break;
        }
        match node.remove_volume(&volume.id).await {
            Ok(bytes) => {
                report.freed += bytes;
                report.removed.push(Removed { kind: "volume", what: volume.name.clone(), bytes });
            }
            Err(why) => report.failed.push(format!("volume {}: {why}", volume.id)),
        }
        now = percent(&node.space().await?);
    }

    report.free_after_percent = now;
    report.disk_full = now < floor;
    Ok(report)
}

pub async fn after_task(node: &dyn NodeDocker, service: &str) -> Result<Freed, String> {
    let mut freed = Freed::default();
    for left in node.leftovers(service).await? {
        let bytes = if left.volume { node.remove_volume(&left.id).await } else { node.remove_container(&left.id).await }
            .map_err(|why| format!("{}: {why}", left.name))?;
        freed.bytes += bytes;
        freed.removed.push(left.id);
    }
    let still = node.leftovers(service).await?;
    if still.is_empty() {
        Ok(freed)
    } else {
        Err(format!("{} of {service} is still there after the clean-up", still.len()))
    }
}

pub fn retention_for_ceiling(entries: &[(u64, u64)], ceiling: u64, retention_days: u32) -> u32 {
    (0..=retention_days)
        .rev()
        .find(|days| entries.iter().filter(|(age, _)| *age <= u64::from(*days)).map(|(_, bytes)| bytes).sum::<u64>() <= ceiling)
        .unwrap_or(0)
}
