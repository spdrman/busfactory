use std::collections::HashSet;

use async_trait::async_trait;

#[derive(Clone, Debug)]
pub struct ImageInfo {
    pub id: String,
    pub tags: Vec<String>,
    pub digests: Vec<String>,
    pub size: u64,
    pub created: u64,
    pub last_used: Option<u64>,
    pub in_use: bool,
}

#[derive(Clone, Debug)]
pub struct Exited {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    pub created_ms: u64,
    pub labels: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Resource {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    pub volume: bool,
    pub service: Option<String>,
}

pub struct Policy {
    pub approved: Vec<String>,
    pub keep_last: usize,
    pub fleet_repos: Vec<String>,
}

#[derive(Debug)]
pub struct Removed {
    pub kind: &'static str,
    pub what: String,
    pub bytes: u64,
}

#[derive(Debug, Default)]
pub struct SweepReport {
    pub removed: Vec<Removed>,
    pub failed: Vec<String>,
    pub freed: u64,
}

#[derive(Debug, Default)]
pub struct Freed {
    pub bytes: u64,
    pub removed: Vec<String>,
}

#[async_trait]
pub trait BusDocker: Send + Sync {
    async fn images(&self) -> Result<Vec<ImageInfo>, String>;
    async fn remove_image(&self, id: &str) -> Result<(), String>;
    async fn stopped_containers(&self) -> Result<Vec<Resource>, String>;
    async fn remove_container(&self, id: &str) -> Result<(), String>;
    async fn remove_volume(&self, id: &str) -> Result<(), String>;
    async fn leftovers(&self, service: &str) -> Result<Vec<Resource>, String>;
    async fn keep_volumes(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
    async fn exited(&self) -> Result<Vec<Exited>, String> {
        Ok(Vec::new())
    }
    async fn read_drives(&self, image: &str, devices: &[String]) -> Result<String, String> {
        Err(format!(
            "this engine cannot read {} drives with {image}",
            devices.len()
        ))
    }
}

pub fn fleet_repos<'a>(references: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    references
        .into_iter()
        .filter(|reference| {
            reference
                .split_once('/')
                .is_some_and(|(host, _)| host.contains(['.', ':']) || host == "localhost")
        })
        .map(|reference| repo_of(reference).to_owned())
        .collect()
}

pub fn repo_of(reference: &str) -> &str {
    let name = reference.split('@').next().unwrap_or(reference);
    match name.rfind(':') {
        Some(at) if !name[at..].contains('/') => &name[..at],
        _ => name,
    }
}

fn in_fleet(image: &ImageInfo, policy: &Policy) -> bool {
    image.tags.iter().chain(&image.digests).any(|reference| {
        policy
            .fleet_repos
            .iter()
            .any(|repo| repo_of(reference) == repo)
    })
}

fn keeps(image: &ImageInfo, policy: &Policy) -> bool {
    image.in_use
        || image
            .digests
            .iter()
            .any(|d| policy.approved.iter().any(|a| d.contains(a.as_str())))
}

fn removable_images(images: &[ImageInfo], keep_last: usize, policy: &Policy) -> Vec<ImageInfo> {
    let mut candidates: Vec<&ImageInfo> = images
        .iter()
        .filter(|i| in_fleet(i, policy) && !keeps(i, policy))
        .collect();
    candidates.sort_by_key(|i| std::cmp::Reverse(i.last_used.unwrap_or(i.created)));
    candidates
        .into_iter()
        .skip(keep_last)
        .rev()
        .cloned()
        .collect()
}

async fn drop_images(
    bus: &dyn BusDocker,
    doomed: &[ImageInfo],
    enough: u64,
    report: &mut SweepReport,
) {
    for image in doomed {
        if report.freed >= enough {
            break;
        }
        match bus.remove_image(&image.id).await {
            Ok(()) => {
                report.freed += image.size;
                report.removed.push(Removed {
                    kind: "image",
                    what: image
                        .tags
                        .first()
                        .cloned()
                        .unwrap_or_else(|| image.id.clone()),
                    bytes: image.size,
                });
            }
            Err(why) => report.failed.push(format!("image {}: {why}", image.id)),
        }
    }
}

pub struct Janitor {
    pub buses: std::collections::BTreeMap<String, std::sync::Arc<dyn BusDocker>>,
    pub policy: Policy,
}

pub async fn trim_images(bus: &dyn BusDocker, policy: &Policy) -> Result<SweepReport, String> {
    let mut report = SweepReport::default();
    let doomed = removable_images(&bus.images().await?, policy.keep_last, policy);
    drop_images(bus, &doomed, u64::MAX, &mut report).await;
    Ok(report)
}

pub async fn sweep(
    bus: &dyn BusDocker,
    policy: &Policy,
    shortfall: u64,
    live: &(dyn Fn() -> Option<HashSet<String>> + Sync),
) -> Result<SweepReport, String> {
    let mut report = SweepReport::default();
    if shortfall == 0 {
        return Ok(report);
    }
    let doomed = removable_images(&bus.images().await?, 0, policy);
    drop_images(bus, &doomed, shortfall, &mut report).await;
    drop_stopped(bus, live, shortfall, &mut report).await?;
    Ok(report)
}

pub async fn reap_stopped(
    bus: &dyn BusDocker,
    live: &(dyn Fn() -> Option<HashSet<String>> + Sync),
) -> Result<SweepReport, String> {
    let mut report = SweepReport::default();
    drop_stopped(bus, live, u64::MAX, &mut report).await?;
    Ok(report)
}

async fn drop_stopped(
    bus: &dyn BusDocker,
    live: &(dyn Fn() -> Option<HashSet<String>> + Sync),
    enough: u64,
    report: &mut SweepReport,
) -> Result<(), String> {
    for container in bus.stopped_containers().await? {
        if report.freed >= enough {
            break;
        }
        let Some(riding) = live() else {
            break;
        };
        if container
            .service
            .as_ref()
            .is_some_and(|service| riding.contains(service))
        {
            continue;
        }
        match bus.remove_container(&container.id).await {
            Ok(()) => {
                report.freed += container.bytes;
                report.removed.push(Removed {
                    kind: "container",
                    what: container.name.clone(),
                    bytes: container.bytes,
                });
            }
            Err(why) => report
                .failed
                .push(format!("container {}: {why}", container.id)),
        }
    }
    Ok(())
}

pub async fn after_task(bus: &dyn BusDocker, service: &str) -> Result<Freed, String> {
    let mut freed = Freed::default();
    for left in bus.leftovers(service).await? {
        if left.volume {
            bus.remove_volume(&left.id).await
        } else {
            bus.remove_container(&left.id).await
        }
        .map_err(|why| format!("{}: {why}", left.name))?;
        freed.bytes += left.bytes;
        freed.removed.push(left.id);
    }
    let still = bus.leftovers(service).await?;
    if still.is_empty() {
        Ok(freed)
    } else {
        Err(format!(
            "{} of {service} is still there after the clean-up",
            still.len()
        ))
    }
}

pub fn ceiling_entries(
    trips: &[(u64, u64)],
    luggage: &[(u64, u64)],
    now_ms: u64,
) -> Vec<(u64, u64)> {
    trips
        .iter()
        .chain(luggage)
        .map(|(at_ms, bytes)| (now_ms.saturating_sub(*at_ms) / 86_400_000, *bytes))
        .collect()
}

pub fn retention_for_ceiling(entries: &[(u64, u64)], ceiling: u64, retention_days: u32) -> u32 {
    (0..=retention_days)
        .rev()
        .find(|days| {
            entries
                .iter()
                .filter(|(age, _)| *age <= u64::from(*days))
                .map(|(_, bytes)| bytes)
                .sum::<u64>()
                <= ceiling
        })
        .unwrap_or(0)
}
