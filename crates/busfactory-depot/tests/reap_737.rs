#[path = "common/docker_api.rs"]
#[allow(dead_code)]
mod docker_api;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{Exited, ImageInfo, Janitor, NodeDocker, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, ReapMode};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{JobRequest, ResourceRequest};

const GIB: u64 = 1 << 30;
const BASE_MS: u64 = 864_000_000;
const MINUTE_MS: u64 = 60_000;
const SETTLED_MS: u64 = 31 * MINUTE_MS;
const NOW_MS: u64 = BASE_MS + SETTLED_MS;
const NO_SUCH_ATTEMPT: &str = "00000000-0000-4000-8000-000000000000";

type Hook = Box<dyn Fn() + Send>;

#[derive(Default)]
struct Node {
    hang: AtomicBool,
    on_remove: Mutex<Option<Hook>>,
    found: Mutex<Vec<Exited>>,
    asked: AtomicUsize,
    removed: Mutex<Vec<String>>,
    refuse: AtomicBool,
}

#[async_trait]
impl NodeDocker for Node {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(Vec::new())
    }

    async fn remove_image(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn remove_container(&self, id: &str) -> Result<(), String> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err("refused".into());
        }
        self.removed.lock().unwrap().push(id.to_owned());
        if let Some(hook) = self.on_remove.lock().unwrap().as_ref() {
            hook();
        }
        self.found.lock().unwrap().retain(|c| c.id != id);
        Ok(())
    }

    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }

    async fn exited(&self) -> Result<Vec<Exited>, String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(self.found.lock().unwrap().clone())
    }
}

impl Node {
    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn removed(&self) -> Vec<String> {
        self.removed.lock().unwrap().clone()
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Arc<Coordinator>,
    node: Arc<Node>,
    jobs: AtomicUsize,
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn config(dir: &tempfile::TempDir, mode: ReapMode) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.cleanup.reap = mode;
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config
}

fn build(mode: ReapMode, engine: Option<String>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(BASE_MS));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_worker(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 * GIB,
        },
    );
    let mut config = config(&dir, mode);
    let by_engine = engine.is_some();
    if let Some(url) = engine {
        config.pool.node_engines.insert("w1".into(), url);
    }
    let coordinator = Coordinator::open(config, None, backend.clone(), clock.clone()).unwrap();
    let node = Arc::new(Node::default());
    if !by_engine {
        let mut nodes: BTreeMap<String, Arc<dyn NodeDocker>> = BTreeMap::new();
        nodes.insert("w1".into(), node.clone());
        coordinator.set_janitor(Janitor {
            nodes,
            policy: Policy {
                approved: Vec::new(),
                keep_last: 3,
                pool_repos: Vec::new(),
            },
        });
    }
    Rig {
        _dir: dir,
        clock,
        backend,
        coordinator,
        node,
        jobs: AtomicUsize::new(0),
    }
}

fn rig(mode: ReapMode) -> Rig {
    build(mode, None)
}

struct Attempt {
    id: String,
    service: String,
}

impl Rig {
    async fn tick(&self) {
        self.coordinator.reconcile().await.unwrap();
        self.coordinator.reconcile().await.unwrap();
    }

    async fn submit(&self) -> (busfactory_depot_core::JobId, Attempt) {
        let n = self.jobs.fetch_add(1, Ordering::SeqCst);
        let request: JobRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"], "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
            "execution_timeout_seconds": 600, "idempotency_key": format!("k{n}"),
        }))
        .unwrap();
        let job = self.coordinator.submit(&alice(), &request).unwrap().job_id;
        self.tick().await;
        let id = self
            .coordinator
            .status(&alice(), job)
            .unwrap()
            .attempt
            .id
            .to_string();
        (
            job,
            Attempt {
                id,
                service: service_name("local", job, 1),
            },
        )
    }

    async fn finished_attempt(&self) -> Attempt {
        let (_, attempt) = self.submit().await;
        self.backend.finish(&attempt.service, 0);
        self.tick().await;
        assert!(
            !self.backend.has_service(&attempt.service),
            "the finished job's service is still there"
        );
        self.clock.advance(SETTLED_MS);
        attempt
    }

    async fn running_attempt(&self) -> Attempt {
        let attempt = self.submit().await.1;
        self.clock.advance(SETTLED_MS);
        attempt
    }

    async fn finished_attempt_whose_service_stays(&self) -> Attempt {
        let (_, attempt) = self.submit().await;
        self.backend.stick_removal(&attempt.service);
        self.backend.finish(&attempt.service, 0);
        self.tick().await;
        assert!(
            self.backend.has_service(&attempt.service),
            "the service went although its removal was stuck"
        );
        self.clock.advance(SETTLED_MS);
        attempt
    }

    fn reload_cleanup(&self, settings: &str) {
        let path = self._dir.path().join("config.toml");
        std::fs::write(&path, format!("[cleanup]\n{settings}\n")).unwrap();
        self.coordinator.set_config_path(Some(path));
        self.coordinator.reload("operator").unwrap();
        let mut nodes: BTreeMap<String, Arc<dyn NodeDocker>> = BTreeMap::new();
        nodes.insert("w1".into(), self.node.clone());
        self.coordinator.set_janitor(Janitor {
            nodes,
            policy: Policy {
                approved: Vec::new(),
                keep_last: 3,
                pool_repos: Vec::new(),
            },
        });
    }

    fn leave(&self, container: Exited) {
        self.node.found.lock().unwrap().push(container);
    }

    async fn reap(&self) {
        self.coordinator.reap_pass().await;
    }

    async fn reapable(&self) -> Vec<busfactory_depot_core::api::Reapable> {
        self.coordinator.workers().await.reapable
    }

    fn reaped_entries(&self) -> Vec<busfactory_depot::audit::Entry> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "reaped")
            .collect()
    }
}

fn labels(attempt: &Attempt) -> BTreeMap<String, String> {
    [
        ("depot.managed", "true"),
        ("depot.pool", "local"),
        ("depot.attempt", attempt.id.as_str()),
        ("depot.service", attempt.service.as_str()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

fn old(attempt: &Attempt) -> Exited {
    Exited {
        id: "c-old".into(),
        name: format!("{}.1.abc", attempt.service),
        bytes: 4096,
        created_ms: NOW_MS - 31 * MINUTE_MS,
        labels: labels(attempt),
    }
}

async fn nothing_is_touched(rig: &Rig) {
    assert!(rig.node.asked() > 0, "the pass never asked the node");
    assert!(
        rig.node.removed().is_empty(),
        "removed {:?}",
        rig.node.removed()
    );
    assert!(rig.reapable().await.is_empty());
    assert!(rig.reaped_entries().is_empty());
}

#[test]
fn reaping_is_report_only_by_default_and_waits_half_an_hour() {
    let cleanup = DepotConfig::default().cleanup;
    assert_eq!(cleanup.reap, ReapMode::Report);
    assert_eq!(cleanup.reap_min_age_minutes, 30);
}

#[test]
fn the_three_modes_parse_and_anything_else_is_refused() {
    for (text, mode) in [
        ("off", ReapMode::Off),
        ("report", ReapMode::Report),
        ("on", ReapMode::On),
    ] {
        let parsed = DepotConfig::parse(&format!(
            "[cleanup]\nreap = \"{text}\"\nreap_min_age_minutes = 5\n"
        ))
        .unwrap();
        assert_eq!(parsed.cleanup.reap, mode);
        assert_eq!(parsed.cleanup.reap_min_age_minutes, 5);
    }
    for bad in ["\"sometimes\"", "true", "\"ON\""] {
        assert!(
            DepotConfig::parse(&format!("[cleanup]\nreap = {bad}\n")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_reload_applies_a_changed_reap_mode_without_a_restart() {
    let running = DepotConfig::default();
    let mut edited = running.clone();
    edited.cleanup.reap = ReapMode::On;
    let reloaded = running.reloaded(edited);
    assert_eq!(reloaded.config.cleanup.reap, ReapMode::On);
    assert!(
        reloaded.changed.iter().any(|key| key == "cleanup.reap"),
        "{:?}",
        reloaded.changed
    );
    assert!(
        reloaded.restart_needed.is_empty(),
        "{:?}",
        reloaded.restart_needed
    );
}

#[tokio::test]
async fn in_report_mode_a_labelled_finished_old_container_is_listed_and_left_alone() {
    let rig = rig(ReapMode::Report);
    let attempt = rig.finished_attempt().await;
    rig.leave(old(&attempt));
    rig.reap().await;
    let listed = rig.reapable().await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].node, "w1");
    assert_eq!(listed[0].id, "c-old");
    assert_eq!(listed[0].attempt, attempt.id);
    assert_eq!(listed[0].bytes, 4096);
    assert!(rig.node.removed().is_empty());
    assert!(rig.reaped_entries().is_empty());
}

#[tokio::test]
async fn in_on_mode_the_same_container_is_removed_and_audited_with_node_name_attempt_and_bytes() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let container = old(&attempt);
    rig.leave(container.clone());
    rig.reap().await;
    assert_eq!(rig.node.removed(), ["c-old"]);
    let entries = rig.reaped_entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].detail["node"], "w1");
    assert_eq!(entries[0].detail["name"], container.name);
    assert_eq!(entries[0].detail["attempt"], attempt.id);
    assert_eq!(entries[0].detail["bytes"], 4096);
    assert!(rig.reapable().await.is_empty());
}

#[tokio::test]
async fn in_off_mode_the_node_is_not_even_asked() {
    let rig = rig(ReapMode::Off);
    let attempt = rig.finished_attempt().await;
    rig.leave(old(&attempt));
    rig.reap().await;
    assert_eq!(rig.node.asked(), 0);
    assert!(rig.node.removed().is_empty());
    assert!(rig.reapable().await.is_empty());
}

#[tokio::test]
async fn a_container_with_no_labels_is_never_touched_whatever_its_name() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let mut container = old(&attempt);
    container.labels.clear();
    container.name = format!("{}.1.abc", attempt.service);
    rig.leave(container);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn a_container_missing_either_ownership_label_is_never_touched() {
    for missing in ["depot.managed", "depot.pool"] {
        let rig = rig(ReapMode::On);
        let attempt = rig.finished_attempt().await;
        let mut container = old(&attempt);
        container.labels.remove(missing);
        rig.leave(container);
        rig.reap().await;
        nothing_is_touched(&rig).await;
    }
}

#[tokio::test]
async fn a_container_marked_managed_false_is_never_touched() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let mut container = old(&attempt);
    container
        .labels
        .insert("depot.managed".into(), "false".into());
    rig.leave(container);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn another_pools_container_is_never_touched_even_with_a_journalled_attempt_id() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let mut container = old(&attempt);
    container
        .labels
        .insert("depot.pool".into(), "somebody-else".into());
    rig.leave(container);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn a_container_younger_than_the_minimum_age_is_never_touched() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let mut container = old(&attempt);
    container.created_ms = NOW_MS - 29 * MINUTE_MS;
    rig.leave(container);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn the_minimum_age_is_the_configured_one() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let mut container = old(&attempt);
    container.created_ms = NOW_MS - 31 * MINUTE_MS;
    rig.leave(container);
    rig.reload_cleanup("reap = \"on\"\nreap_min_age_minutes = 60");
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn a_container_whose_service_is_still_in_swarm_is_never_touched() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt_whose_service_stays().await;
    rig.leave(old(&attempt));
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn a_container_naming_no_service_is_never_touched() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let mut container = old(&attempt);
    container.labels.remove("depot.service");
    rig.leave(container);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn an_attempt_the_journal_does_not_know_is_never_touched() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let mut container = old(&attempt);
    container
        .labels
        .insert("depot.attempt".into(), NO_SUCH_ATTEMPT.into());
    rig.leave(container);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn an_attempt_label_that_is_not_an_attempt_id_or_is_missing_is_never_touched() {
    for label in [Some("not-an-attempt"), Some(""), None] {
        let rig = rig(ReapMode::On);
        let attempt = rig.finished_attempt().await;
        let mut container = old(&attempt);
        match label {
            Some(value) => container
                .labels
                .insert("depot.attempt".into(), value.into()),
            None => container.labels.remove("depot.attempt"),
        };
        rig.leave(container);
        rig.reap().await;
        nothing_is_touched(&rig).await;
    }
}

#[tokio::test]
async fn an_attempt_that_has_not_finished_is_never_touched() {
    let rig = rig(ReapMode::On);
    let attempt = rig.running_attempt().await;
    rig.leave(Exited {
        created_ms: NOW_MS - 31 * MINUTE_MS,
        ..old(&attempt)
    });
    rig.clock.advance(MINUTE_MS);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn only_the_container_that_meets_every_condition_goes_when_several_sit_on_a_node() {
    let rig = rig(ReapMode::On);
    let finished = rig.finished_attempt().await;
    let running = rig.running_attempt().await;
    rig.leave(Exited {
        id: "c-running".into(),
        ..old(&running)
    });
    rig.leave(Exited {
        id: "c-unlabelled".into(),
        labels: BTreeMap::new(),
        ..old(&finished)
    });
    rig.leave(old(&finished));
    rig.reap().await;
    assert_eq!(rig.node.removed(), ["c-old"]);
    assert_eq!(rig.reaped_entries().len(), 1);
}

#[tokio::test]
async fn a_node_that_refuses_keeps_the_container_listed_and_writes_no_reaped_entry() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    rig.leave(old(&attempt));
    rig.node.refuse.store(true, Ordering::SeqCst);
    rig.reap().await;
    assert!(rig.reaped_entries().is_empty());
    assert_eq!(rig.reapable().await.len(), 1);
}

#[tokio::test]
async fn a_second_pass_inside_five_minutes_does_not_ask_the_node_again() {
    let rig = rig(ReapMode::Report);
    rig.reap().await;
    rig.reap().await;
    assert_eq!(rig.node.asked(), 1);
    rig.clock.advance(5 * MINUTE_MS + 1);
    rig.reap().await;
    assert_eq!(rig.node.asked(), 2);
}

#[tokio::test]
async fn switching_report_to_on_by_reload_starts_removing_on_the_next_pass() {
    let rig = rig(ReapMode::Report);
    let attempt = rig.finished_attempt().await;
    rig.leave(old(&attempt));
    rig.reap().await;
    assert!(rig.node.removed().is_empty());
    rig.reload_cleanup("reap = \"on\"");
    rig.clock.advance(5 * MINUTE_MS + 1);
    rig.reap().await;
    assert_eq!(rig.node.removed(), ["c-old"]);
}

fn engine_container(
    id: &str,
    state: &str,
    labels: &BTreeMap<String, String>,
    age_minutes: u64,
) -> serde_json::Value {
    serde_json::json!({
        "Id": id,
        "Names": [format!("/{id}-name")],
        "Labels": labels,
        "Created": NOW_MS / 1000 - age_minutes * 60,
        "State": state,
        "SizeRw": 4096,
    })
}

async fn engine_rig(
    mode: ReapMode,
    containers: impl FnOnce(&Attempt) -> Vec<serde_json::Value>,
) -> (Rig, docker_api::Shared) {
    let engine: docker_api::Shared = Arc::new(Mutex::new(docker_api::Api::default()));
    let url = docker_api::serve(engine.clone()).await;
    let rig = build(mode, Some(url));
    let attempt = rig.finished_attempt().await;
    engine.lock().unwrap().containers = containers(&attempt);
    (rig, engine)
}

fn mixed(attempt: &Attempt) -> Vec<serde_json::Value> {
    let mut other_pool = labels(attempt);
    other_pool.insert("depot.pool".into(), "somebody-else".into());
    vec![
        engine_container("c-old", "exited", &labels(attempt), 31),
        engine_container("c-running", "running", &labels(attempt), 31),
        engine_container("c-young", "exited", &labels(attempt), 5),
        engine_container("c-plain", "exited", &BTreeMap::new(), 31),
        engine_container("c-other", "exited", &other_pool, 31),
    ]
}

#[tokio::test]
async fn a_node_known_only_through_node_engines_is_reported_without_removing_anything() {
    let (rig, engine) = engine_rig(ReapMode::Report, mixed).await;
    rig.reap().await;
    let listed = rig.reapable().await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(
        (listed[0].node.as_str(), listed[0].id.as_str()),
        ("w1", "c-old")
    );
    assert!(engine.lock().unwrap().removed_containers.is_empty());
}

#[tokio::test]
async fn a_node_known_only_through_node_engines_has_just_the_safe_container_removed_without_force()
{
    let (rig, engine) = engine_rig(ReapMode::On, mixed).await;
    rig.reap().await;
    let removed = engine.lock().unwrap().removed_containers.clone();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert!(
        removed[0].starts_with("c-old?") && removed[0].contains("force=false"),
        "{removed:?}"
    );
    assert!(engine.lock().unwrap().removed_volumes.is_empty());
    assert!(engine
        .lock()
        .unwrap()
        .calls
        .iter()
        .all(|call| !call.starts_with("DELETE /volumes")));
    assert_eq!(rig.reaped_entries().len(), 1);
}

#[tokio::test]
async fn a_long_job_waits_the_minimum_age_from_its_end_not_from_its_start() {
    let rig = rig(ReapMode::On);
    let (_, attempt) = rig.submit().await;
    rig.backend.finish(&attempt.service, 0);
    rig.tick().await;
    rig.leave(Exited {
        created_ms: BASE_MS - 120 * MINUTE_MS,
        ..old(&attempt)
    });
    rig.clock.advance(29 * MINUTE_MS);
    rig.reap().await;
    nothing_is_touched(&rig).await;
    rig.clock.advance(5 * MINUTE_MS + 1);
    rig.reap().await;
    assert_eq!(rig.node.removed(), ["c-old"]);
}

#[tokio::test]
async fn a_container_naming_a_service_that_is_not_its_attempts_is_never_touched() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt_whose_service_stays().await;
    let mut container = old(&attempt);
    container
        .labels
        .insert("depot.service".into(), "depot-local-long-gone-a1".into());
    rig.leave(container);
    rig.reap().await;
    nothing_is_touched(&rig).await;
}

#[tokio::test]
async fn a_container_whose_creation_time_the_engine_does_not_say_is_never_touched() {
    let (rig, engine) = engine_rig(ReapMode::On, |attempt| {
        let mut container = engine_container("c-undated", "exited", &labels(attempt), 31);
        container.as_object_mut().unwrap().remove("Created");
        vec![container]
    })
    .await;
    rig.reap().await;
    assert!(engine.lock().unwrap().removed_containers.is_empty());
    assert!(rig.reapable().await.is_empty());
}

#[tokio::test]
async fn switching_reap_off_stops_a_pass_that_is_already_removing() {
    let rig = rig(ReapMode::On);
    let attempt = rig.finished_attempt().await;
    let path = rig._dir.path().join("config.toml");
    std::fs::write(&path, "[cleanup]\nreap = \"off\"\n").unwrap();
    rig.coordinator.set_config_path(Some(path));
    let coordinator = rig.coordinator.clone();
    *rig.node.on_remove.lock().unwrap() = Some(Box::new(move || {
        coordinator.reload("operator").unwrap();
    }));
    rig.leave(old(&attempt));
    rig.leave(Exited {
        id: "c-second".into(),
        ..old(&attempt)
    });
    rig.reap().await;
    *rig.node.on_remove.lock().unwrap() = None;
    assert_eq!(rig.node.removed(), ["c-old"]);
}

#[tokio::test]
async fn a_node_that_does_not_answer_holds_up_no_job() {
    let rig = rig(ReapMode::Report);
    rig.node.hang.store(true, Ordering::SeqCst);
    let coordinator = rig.coordinator.clone();
    let running = tokio::spawn(async move { coordinator.run().await });
    let asked = async {
        while rig.node.asked() == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), asked)
        .await
        .expect("the running coordinator asks the node");
    let pass = rig.coordinator.reconcile();
    tokio::time::timeout(std::time::Duration::from_secs(10), pass)
        .await
        .expect("a pass goes on while the node hangs")
        .unwrap();
    running.abort();
}
