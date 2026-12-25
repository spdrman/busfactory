use std::collections::HashSet;
use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_depot::cleanup::{
    after_task, ceiling_entries, repo_of, retention_for_ceiling, sweep, trim_images, BusDocker,
    ImageInfo, Policy, Resource,
};
use busfactory_depot::cleanup_docker::is_fleet_service;

const GB: u64 = 1_000_000_000;

#[derive(Default)]
struct State {
    images: Vec<ImageInfo>,
    containers: Vec<Resource>,
    volumes: Vec<Resource>,
    leftovers: Vec<Resource>,
    fail: Vec<String>,
    calls: Vec<String>,
}

#[derive(Default)]
struct Bus {
    state: Mutex<State>,
}

#[async_trait]
impl BusDocker for Bus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(self.state.lock().unwrap().images.clone())
    }

    async fn remove_image(&self, id: &str) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("image {id}"));
        if s.fail.iter().any(|f| f == id) {
            return Err("busy".into());
        }
        let at = s
            .images
            .iter()
            .position(|i| i.id == id)
            .ok_or("no such image")?;
        s.images.remove(at);
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(self.state.lock().unwrap().containers.clone())
    }

    async fn remove_container(&self, id: &str) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("container {id}"));
        let at = s
            .containers
            .iter()
            .position(|c| c.id == id)
            .ok_or("no such container")?;
        s.containers.remove(at);
        Ok(())
    }

    async fn remove_volume(&self, id: &str) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("volume {id}"));
        let at = s
            .volumes
            .iter()
            .position(|v| v.id == id)
            .ok_or("no such volume")?;
        s.volumes.remove(at);
        Ok(())
    }

    async fn leftovers(&self, service: &str) -> Result<Vec<Resource>, String> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("leftovers {service}"));
        Ok(std::mem::take(&mut s.leftovers))
    }
}

fn image(id: &str, repo: &str, digest: &str, size: u64, last_used: u64) -> ImageInfo {
    ImageInfo {
        id: id.into(),
        tags: vec![format!("{repo}:latest")],
        digests: vec![format!("{repo}@sha256:{digest}")],
        size,
        created: last_used,
        last_used: Some(last_used),
        in_use: false,
    }
}

fn resource(id: &str, bytes: u64) -> Resource {
    Resource {
        id: id.into(),
        name: id.into(),
        bytes,
        volume: false,
        service: None,
    }
}

fn policy() -> Policy {
    Policy {
        approved: vec!["aaa".into()],
        keep_last: 2,
        fleet_repos: vec!["registry:5000/depot-rust".into()],
    }
}

fn ids(n: &Bus) -> Vec<String> {
    n.state
        .lock()
        .unwrap()
        .images
        .iter()
        .map(|i| i.id.clone())
        .collect()
}

#[tokio::test]
async fn trim_keeps_approved_digests_the_last_used_ones_and_what_a_task_runs() {
    let n = Bus::default();
    {
        let mut s = n.state.lock().unwrap();
        let rust = "registry:5000/depot-rust";
        s.images = vec![
            image("approved", rust, "aaa", 2 * GB, 1),
            image("recent1", rust, "bbb", 2 * GB, 90),
            image("recent2", rust, "ccc", 2 * GB, 80),
            image("old1", rust, "ddd", 2 * GB, 20),
            image("old2", rust, "eee", 2 * GB, 10),
        ];
        let mut running = image("running", rust, "fff", 2 * GB, 5);
        running.in_use = true;
        s.images.push(running);
    }
    let report = trim_images(&n, &policy()).await.unwrap();
    assert_eq!(ids(&n), ["approved", "recent1", "recent2", "running"]);
    assert_eq!(report.freed, 4 * GB);
    assert!(report.removed.iter().all(|r| r.kind == "image"));
}

#[tokio::test]
async fn trim_never_touches_an_image_that_is_not_the_fleets_own_runner_image() {
    let n = Bus::default();
    {
        let mut s = n.state.lock().unwrap();
        let mut dangling = image("dangling", "none", "ggg", GB, 1);
        dangling.tags.clear();
        dangling.digests.clear();
        s.images = vec![
            image("registry", "registry:5000/registry", "r1", GB, 1),
            image("guard", "registry:5000/depot-guard", "g1", GB, 1),
            image("someone-elses", "postgres", "p1", GB, 1),
            dangling,
            image("stale", "registry:5000/depot-rust", "zzz", GB, 1),
        ];
    }
    let mut p = policy();
    p.keep_last = 0;
    trim_images(&n, &p).await.unwrap();
    assert_eq!(ids(&n), ["registry", "guard", "someone-elses", "dangling"]);
}

#[tokio::test]
async fn with_no_shortfall_a_sweep_removes_nothing() {
    let n = Bus::default();
    n.state.lock().unwrap().images = vec![image("old", "registry:5000/depot-rust", "ddd", GB, 1)];
    let report = sweep(&n, &policy(), 0, &|| Some(HashSet::new()))
        .await
        .unwrap();
    assert!(report.removed.is_empty());
    assert!(n.state.lock().unwrap().calls.is_empty());
}

#[tokio::test]
async fn a_sweep_takes_the_oldest_unapproved_images_first_and_stops_once_the_shortfall_is_made_up()
{
    let n = Bus::default();
    {
        let mut s = n.state.lock().unwrap();
        let rust = "registry:5000/depot-rust";
        s.images = vec![
            image("approved", rust, "aaa", 4 * GB, 1),
            image("newer", rust, "bbb", 3 * GB, 50),
            image("older", rust, "ccc", 3 * GB, 10),
            image("oldest", rust, "ddd", 3 * GB, 5),
        ];
        s.containers = vec![resource("c1", GB)];
    }
    let report = sweep(&n, &policy(), 5 * GB, &|| Some(HashSet::new()))
        .await
        .unwrap();
    assert_eq!(ids(&n), ["approved", "newer"]);
    assert_eq!(report.freed, 6 * GB);
    assert_eq!(n.state.lock().unwrap().containers.len(), 1);
}

#[tokio::test]
async fn when_images_are_not_enough_it_goes_on_to_the_fleets_stopped_containers_and_no_further() {
    let n = Bus::default();
    {
        let mut s = n.state.lock().unwrap();
        s.images = vec![image("old", "registry:5000/depot-rust", "ddd", GB, 1)];
        s.containers = vec![resource("c1", 4 * GB), resource("c2", 2 * GB)];
        s.volumes = vec![resource("v1", 5 * GB)];
    }
    let report = sweep(&n, &policy(), 4 * GB, &|| Some(HashSet::new()))
        .await
        .unwrap();
    let kinds: Vec<&str> = report.removed.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, ["image", "container"]);
    let s = n.state.lock().unwrap();
    assert_eq!(s.containers.len(), 1);
    assert_eq!(s.volumes.len(), 1);
    assert!(!s.calls.iter().any(|c| c.starts_with("volume")));
}

#[tokio::test]
async fn a_removal_that_fails_is_reported_and_the_sweep_carries_on() {
    let n = Bus::default();
    {
        let mut s = n.state.lock().unwrap();
        s.images = vec![image("old", "registry:5000/depot-rust", "ddd", GB, 1)];
        s.containers = vec![resource("c1", 12 * GB)];
        s.fail = vec!["old".into()];
    }
    let report = sweep(&n, &policy(), 10 * GB, &|| Some(HashSet::new()))
        .await
        .unwrap();
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].contains("old"));
    assert!(report.removed.iter().any(|r| r.kind == "container"));
}

#[tokio::test]
async fn after_a_task_what_it_left_behind_is_removed_and_the_bytes_are_counted() {
    let n = Bus::default();
    let mut anonymous = resource("anon-volume", 1000);
    anonymous.volume = true;
    n.state.lock().unwrap().leftovers = vec![resource("passenger-container", 3), anonymous.clone()];
    n.state.lock().unwrap().containers = vec![resource("passenger-container", 3)];
    n.state.lock().unwrap().volumes = vec![anonymous];
    let freed = after_task(&n, "depot-local-j1-a1").await.unwrap();
    assert_eq!(freed.bytes, 1003);
    assert_eq!(freed.removed, ["passenger-container", "anon-volume"]);
}

#[tokio::test]
async fn a_task_that_left_nothing_frees_nothing() {
    let n = Bus::default();
    let freed = after_task(&n, "depot-local-j1-a1").await.unwrap();
    assert_eq!(freed.bytes, 0);
    assert!(freed.removed.is_empty());
}

#[test]
fn a_repository_is_the_reference_without_its_tag_or_digest_and_a_registry_port_is_not_a_tag() {
    assert_eq!(
        repo_of("registry:5000/depot-rust@sha256:abc"),
        "registry:5000/depot-rust"
    );
    assert_eq!(
        repo_of("registry:5000/depot-rust:latest"),
        "registry:5000/depot-rust"
    );
    assert_eq!(
        repo_of("registry:5000/depot-rust"),
        "registry:5000/depot-rust"
    );
    assert_eq!(repo_of("postgres:17"), "postgres");
}

#[test]
fn only_a_service_of_this_fleet_makes_a_container_the_fleets() {
    assert!(is_fleet_service("local", Some("depot-local-0194-1")));
    assert!(!is_fleet_service("local", Some("depot-other-0194-1")));
    assert!(!is_fleet_service("local", Some("postgres")));
    assert!(!is_fleet_service("local", None));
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

#[test]
fn luggage_count_toward_the_ceiling_along_with_logs_and_parcels() {
    let day = 86_400_000u64;
    let now = 10 * day;
    let trips = [(9 * day, 10u64)];
    let luggage = [(8 * day, 100u64), (2 * day, 100)];
    let entries = ceiling_entries(&trips, &luggage, now);
    assert_eq!(entries, [(1, 10), (2, 100), (8, 100)]);
    assert_eq!(retention_for_ceiling(&entries, 120, 10), 7);
    assert_eq!(
        retention_for_ceiling(&ceiling_entries(&trips, &[], now), 120, 10),
        10
    );
}

#[tokio::test]
async fn a_stopped_container_whose_service_still_exists_is_left_for_its_logs() {
    let n = Bus::default();
    let mut live = resource("live", GB);
    live.service = Some("depot-lab-j1-1".into());
    let mut gone = resource("gone", GB);
    gone.service = Some("depot-lab-j0-1".into());
    n.state.lock().unwrap().containers = vec![live, gone];
    let services = HashSet::from(["depot-lab-j1-1".to_owned()]);
    let report = sweep(&n, &policy(), 10 * GB, &|| Some(services.clone()))
        .await
        .unwrap();
    assert_eq!(
        report
            .removed
            .iter()
            .map(|r| r.what.as_str())
            .collect::<Vec<_>>(),
        ["gone"]
    );
    assert_eq!(n.state.lock().unwrap().containers.len(), 1);
}

#[test]
fn a_public_image_is_never_a_fleet_repository_but_the_fleets_own_registry_is() {
    let refs = [
        "rust@sha256:aaaa",
        "ubuntu:24.04",
        "registry.local:5000/depot-rust@sha256:bbbb",
        "10.0.0.5:5000/depot-bus:1",
        "localhost:5000/depot-x",
    ];
    assert_eq!(
        busfactory_depot::cleanup::fleet_repos(refs),
        [
            "registry.local:5000/depot-rust",
            "10.0.0.5:5000/depot-bus",
            "localhost:5000/depot-x"
        ]
    );
}
