use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_devq::cleanup::{
    after_task, retention_for_ceiling, sweep, trim_images, ImageInfo, NodeDocker, Policy, Resource, Space, DISK_FULL,
};

const GB: u64 = 1_000_000_000;

#[derive(Default)]
struct State {
    free: u64,
    images: Vec<ImageInfo>,
    cache: u64,
    containers: Vec<Resource>,
    volumes: Vec<Resource>,
    leftovers: Vec<Resource>,
    fail: Vec<String>,
    calls: Vec<String>,
}

struct Node {
    state: Mutex<State>,
    total: u64,
}

fn node(free: u64) -> Node {
    Node { state: Mutex::new(State { free, ..State::default() }), total: 100 * GB }
}

#[async_trait]
impl NodeDocker for Node {
    async fn space(&self) -> Result<Space, String> {
        Ok(Space { free: self.state.lock().unwrap().free, total: self.total })
    }

    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(self.state.lock().unwrap().images.clone())
    }

    async fn remove_image(&self, id: &str) -> Result<u64, String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("image {id}"));
        if s.fail.iter().any(|f| f == id) {
            return Err("busy".into());
        }
        let at = s.images.iter().position(|i| i.id == id).ok_or("no such image")?;
        let gone = s.images.remove(at);
        s.free += gone.size;
        Ok(gone.size)
    }

    async fn prune_build_cache(&self, older_than_hours: u32) -> Result<u64, String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("cache {older_than_hours}"));
        let freed = std::mem::take(&mut s.cache);
        s.free += freed;
        Ok(freed)
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(self.state.lock().unwrap().containers.clone())
    }

    async fn unused_volumes(&self) -> Result<Vec<Resource>, String> {
        Ok(self.state.lock().unwrap().volumes.clone())
    }

    async fn remove_container(&self, id: &str) -> Result<u64, String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("container {id}"));
        let at = s.containers.iter().position(|c| c.id == id).ok_or("no such container")?;
        let gone = s.containers.remove(at);
        s.free += gone.bytes;
        Ok(gone.bytes)
    }

    async fn remove_volume(&self, id: &str) -> Result<u64, String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("volume {id}"));
        let at = s.volumes.iter().position(|v| v.id == id).ok_or("no such volume")?;
        let gone = s.volumes.remove(at);
        s.free += gone.bytes;
        Ok(gone.bytes)
    }

    async fn leftovers(&self, service: &str) -> Result<Vec<Resource>, String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("leftovers {service}"));
        Ok(std::mem::take(&mut s.leftovers))
    }
}

fn image(id: &str, tag: &str, digest: &str, size: u64, last_used: u64) -> ImageInfo {
    ImageInfo {
        id: id.into(),
        tags: vec![tag.into()],
        digests: vec![format!("registry:5000/{tag}@sha256:{digest}")],
        size,
        created: last_used,
        last_used: Some(last_used),
        in_use: false,
        dangling: false,
    }
}

fn resource(id: &str, bytes: u64) -> Resource {
    Resource { id: id.into(), name: id.into(), bytes, created_by_pool: true, created: 0, volume: false }
}

fn policy() -> Policy {
    Policy {
        approved: vec!["aaa".into()],
        keep_last: 2,
        protected: vec!["registry:5000/devq-guard".into(), "registry".into()],
        free_floor_percent: 20,
        cache_max_age_hours: 72,
    }
}

#[tokio::test]
async fn trim_keeps_approved_digests_the_last_used_ones_and_what_a_task_runs() {
    let n = node(50 * GB);
    {
        let mut s = n.state.lock().unwrap();
        s.images = vec![
            image("approved", "rust", "aaa", 2 * GB, 1),
            image("recent1", "rust", "bbb", 2 * GB, 90),
            image("recent2", "rust", "ccc", 2 * GB, 80),
            image("old1", "rust", "ddd", 2 * GB, 20),
            image("old2", "rust", "eee", 2 * GB, 10),
        ];
        let mut running = image("running", "rust", "fff", 2 * GB, 5);
        running.in_use = true;
        s.images.push(running);
    }
    let report = trim_images(&n, &policy()).await.unwrap();
    let left: Vec<String> = n.state.lock().unwrap().images.iter().map(|i| i.id.clone()).collect();
    assert_eq!(left, ["approved", "recent1", "recent2", "running"]);
    assert_eq!(report.freed, 4 * GB);
    assert_eq!(report.removed.len(), 2);
    assert!(report.removed.iter().all(|r| r.kind == "image"));
}

#[tokio::test]
async fn trim_never_touches_the_pools_own_images() {
    let n = node(50 * GB);
    {
        let mut s = n.state.lock().unwrap();
        s.images = vec![
            image("registry", "registry", "r1", GB, 1),
            image("guard", "devq-guard", "g1", GB, 1),
            image("stale", "rust", "zzz", GB, 1),
        ];
        s.images[0].tags = vec!["registry:5000/registry".into()];
        s.images[1].tags = vec!["registry:5000/devq-guard".into()];
    }
    let mut p = policy();
    p.keep_last = 0;
    trim_images(&n, &p).await.unwrap();
    let left: Vec<String> = n.state.lock().unwrap().images.iter().map(|i| i.id.clone()).collect();
    assert_eq!(left, ["registry", "guard"]);
}

#[tokio::test]
async fn trim_removes_old_dangling_layers_and_prunes_build_cache_by_age() {
    let n = node(50 * GB);
    {
        let mut s = n.state.lock().unwrap();
        let mut dangling = image("dangling", "none", "ggg", GB, 1);
        dangling.dangling = true;
        dangling.tags.clear();
        s.images = vec![dangling];
        s.cache = 3 * GB;
    }
    let report = trim_images(&n, &policy()).await.unwrap();
    assert!(n.state.lock().unwrap().calls.contains(&"cache 72".to_owned()));
    assert_eq!(report.freed, 4 * GB);
    assert!(report.removed.iter().any(|r| r.kind == "build cache"));
}

#[tokio::test]
async fn above_the_floor_a_sweep_removes_nothing() {
    let n = node(30 * GB);
    n.state.lock().unwrap().images = vec![image("old", "rust", "ddd", GB, 1)];
    let report = sweep(&n, &policy()).await.unwrap();
    assert!(report.removed.is_empty());
    assert!(!report.disk_full);
    assert_eq!(report.free_before_percent, 30);
    assert!(n.state.lock().unwrap().calls.is_empty());
}

#[tokio::test]
async fn below_the_floor_it_prunes_in_order_and_stops_as_soon_as_there_is_room() {
    let n = node(10 * GB);
    {
        let mut s = n.state.lock().unwrap();
        s.images = vec![image("old", "rust", "ddd", 4 * GB, 1)];
        s.cache = 3 * GB;
        s.containers = vec![resource("c1", 4 * GB), resource("c2", 2 * GB)];
        s.volumes = vec![resource("v1", 5 * GB)];
    }
    let report = sweep(&n, &policy()).await.unwrap();
    let kinds: Vec<&str> = report.removed.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, ["image", "build cache", "container"]);
    assert!(!report.disk_full);
    assert_eq!(report.free_before_percent, 10);
    assert!(report.free_after_percent >= 20);
    assert_eq!(n.state.lock().unwrap().volumes.len(), 1);
    assert_eq!(n.state.lock().unwrap().containers.len(), 1);
}

#[tokio::test]
async fn it_never_removes_a_container_or_volume_the_pool_did_not_create() {
    let n = node(5 * GB);
    {
        let mut s = n.state.lock().unwrap();
        let mut theirs = resource("theirs", 10 * GB);
        theirs.created_by_pool = false;
        s.containers = vec![theirs.clone(), resource("ours", GB)];
        s.volumes = vec![theirs];
    }
    let report = sweep(&n, &policy()).await.unwrap();
    assert!(report.disk_full);
    let s = n.state.lock().unwrap();
    assert!(s.containers.iter().any(|c| c.id == "theirs"));
    assert!(s.volumes.iter().any(|v| v.id == "theirs"));
    assert!(!s.containers.iter().any(|c| c.id == "ours"));
}

#[tokio::test]
async fn when_pruning_is_not_enough_the_node_is_marked_disk_full() {
    let n = node(2 * GB);
    n.state.lock().unwrap().cache = GB;
    let report = sweep(&n, &policy()).await.unwrap();
    assert!(report.disk_full);
    assert_eq!(report.reason(), Some(DISK_FULL));
    assert!(report.free_after_percent < 20);
}

#[tokio::test]
async fn a_removal_that_fails_is_logged_and_the_sweep_carries_on() {
    let n = node(10 * GB);
    {
        let mut s = n.state.lock().unwrap();
        s.images = vec![image("old", "rust", "ddd", GB, 1)];
        s.containers = vec![resource("c1", 12 * GB)];
    }
    n.state.lock().unwrap().fail = vec!["old".into()];
    let report = sweep(&n, &policy()).await.unwrap();
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].contains("old"));
    assert!(report.removed.iter().any(|r| r.kind == "container"));
    assert!(!report.disk_full);
}

#[tokio::test]
async fn after_a_task_what_it_left_behind_is_removed_and_the_bytes_are_counted() {
    let n = node(50 * GB);
    let mut anonymous = resource("anon-volume", 1000);
    anonymous.volume = true;
    n.state.lock().unwrap().leftovers = vec![resource("job-container", 3), anonymous.clone()];
    n.state.lock().unwrap().containers = vec![resource("job-container", 3)];
    n.state.lock().unwrap().volumes = vec![anonymous];
    let freed = after_task(&n, "devq-local-j1-a1").await.unwrap();
    assert_eq!(freed.bytes, 1003);
    assert_eq!(freed.removed, ["job-container", "anon-volume"]);
    assert!(n.state.lock().unwrap().calls.iter().any(|c| c == "leftovers devq-local-j1-a1"));
}

#[tokio::test]
async fn a_task_that_left_nothing_frees_nothing_and_says_so() {
    let n = node(50 * GB);
    let freed = after_task(&n, "devq-local-j1-a1").await.unwrap();
    assert_eq!(freed.bytes, 0);
    assert!(freed.removed.is_empty());
}

#[test]
fn the_state_dir_ceiling_shortens_retention_just_enough() {
    let entries = [(1u64, 10u64), (2, 10), (3, 10), (5, 10), (7, 10)];
    assert_eq!(retention_for_ceiling(&entries, 1000, 7), 7);
    assert_eq!(retention_for_ceiling(&entries, 40, 7), 6);
    assert_eq!(retention_for_ceiling(&entries, 30, 7), 4);
    assert_eq!(retention_for_ceiling(&entries, 5, 7), 0);
    assert_eq!(retention_for_ceiling(&[], 0, 7), 7);
}
