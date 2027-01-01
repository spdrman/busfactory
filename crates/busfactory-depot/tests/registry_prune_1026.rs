use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::bootstrap::{plan as bootstrap_plan, Bootstrap, Material};
use busfactory_depot::cli::DepotCli;
use busfactory_depot::registry_prune::{
    inspect_container, keep_for, plan, prune, recreate_command, remember, remembered, HttpRegistry,
    Keep, Manifest, Plan, RegistryApi, RegistryError, Repo,
};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::probe::{HostShell, HostSpec};
use clap::Parser;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const REGISTRY: &str = "registry.local:5000";

fn dg(n: u8) -> String {
    format!("sha256:{}", format!("{n:02x}").repeat(32))
}

fn manifest(n: u8, tags: &[&str], created: u64, blobs: &[(u8, u64)]) -> Manifest {
    Manifest {
        digest: dg(n),
        tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        created,
        children: Vec::new(),
        blobs: blobs.iter().map(|(b, size)| (dg(*b), *size)).collect(),
    }
}

fn repo(name: &str, manifests: Vec<Manifest>) -> Repo {
    Repo {
        name: name.into(),
        manifests,
    }
}

fn keep(approved: &[u8], keep_last: usize) -> Keep {
    Keep {
        approved: approved
            .iter()
            .map(|n| format!("{REGISTRY}/depot-rust@{}", dg(*n)))
            .collect(),
        keep_last,
        registry: REGISTRY.into(),
        guards: None,
    }
}

fn dropped(repos: &[Repo], keep: &Keep, in_use: &[String]) -> Vec<String> {
    let mut digests: Vec<String> = plan(repos, keep, in_use)
        .unwrap()
        .drop
        .into_iter()
        .map(|d| d.digest)
        .collect();
    digests.sort();
    digests
}

fn host() -> HostSpec {
    HostSpec {
        name: "higara".into(),
        ssh: None,
        address: None,
    }
}

#[test]
fn the_registry_is_started_with_deletes_switched_on_1026() {
    let dir = tempfile::tempdir().unwrap();
    let bootstrap = Bootstrap {
        manager: host(),
        name: "higara".into(),
        address: "192.168.0.10".into(),
        scratch: "/volume2/workspace/depot".into(),
        fleet: "home".into(),
        coordinator_image: "registry.local:5000/busfactory@sha256:aaaa".into(),
        registry_image: "registry:3".into(),
    };
    let material = Material::ensure(dir.path(), "higara", "192.168.0.10").unwrap();
    let steps = bootstrap_plan(&bootstrap, &material);
    let registry = steps.iter().find(|s| s.name == "registry").unwrap();
    assert!(
        registry
            .command
            .contains("-e REGISTRY_STORAGE_DELETE_ENABLED=true"),
        "{}",
        registry.command
    );
}

#[test]
fn deploy_md_starts_registry_3_with_deletes_on_1029() {
    let deploy = include_str!("../../../docs/depot/DEPLOY.md");
    let step =
        &deploy[deploy.find("## 4. Registry").unwrap()..deploy.find("## 5. Coordinator").unwrap()];
    assert!(step.contains("registry:3"), "{step}");
    assert!(!step.contains("  registry:2"), "{step}");
    assert!(step.contains("REGISTRY_STORAGE_DELETE_ENABLED=true"));
}

#[test]
fn an_approved_digest_survives_even_when_it_is_older_than_the_newest_ones_1026() {
    let repos = [repo(
        "depot-rust",
        vec![
            manifest(1, &["old"], 10, &[(11, 100)]),
            manifest(2, &["mid"], 20, &[(12, 100)]),
            manifest(3, &["new"], 30, &[(13, 100)]),
            manifest(4, &["newer"], 40, &[(14, 100)]),
        ],
    )];
    assert_eq!(dropped(&repos, &keep(&[1], 1), &[]), vec![dg(2), dg(3)]);
}

#[test]
fn a_digest_a_running_passenger_uses_survives_1026() {
    let repos = [repo(
        "depot-rust",
        vec![
            manifest(1, &["approved"], 10, &[(11, 100)]),
            manifest(2, &["running"], 20, &[(12, 100)]),
            manifest(3, &["new"], 30, &[(13, 100)]),
            manifest(4, &["newer"], 40, &[(14, 100)]),
        ],
    )];
    let in_use = [format!("{REGISTRY}/depot-rust@{}", dg(2))];
    assert_eq!(dropped(&repos, &keep(&[1], 1), &in_use), vec![dg(3)]);
}

#[test]
fn an_image_a_passenger_runs_by_tag_keeps_the_manifest_the_tag_points_at_1026() {
    let repos = [repo(
        "depot-rust",
        vec![
            manifest(1, &["approved"], 10, &[(11, 100)]),
            manifest(2, &["1"], 20, &[(12, 100)]),
            manifest(3, &["new"], 30, &[(13, 100)]),
            manifest(4, &["newer"], 40, &[(14, 100)]),
        ],
    )];
    let in_use = [format!("{REGISTRY}/depot-rust:1")];
    assert_eq!(dropped(&repos, &keep(&[1], 1), &in_use), vec![dg(3)]);
}

#[test]
fn every_repo_keeps_its_newest_few_and_trial_repos_lose_the_rest_1026() {
    let repos = [
        repo(
            "depot-rust",
            vec![
                manifest(1, &["a"], 10, &[(11, 100)]),
                manifest(2, &["b"], 20, &[(12, 100)]),
            ],
        ),
        repo(
            "publish-trial-3",
            vec![
                manifest(3, &["t1"], 10, &[(13, 100)]),
                manifest(4, &["t2"], 20, &[(14, 100)]),
                manifest(5, &["t3"], 30, &[(15, 100)]),
            ],
        ),
        repo("devq-pw", vec![manifest(6, &["x"], 5, &[(16, 100)])]),
    ];
    let planned = plan(&repos, &keep(&[1], 2), &[]).unwrap();
    let mut gone: Vec<(String, String)> = planned
        .drop
        .iter()
        .map(|d| (d.repo.clone(), d.digest.clone()))
        .collect();
    gone.sort();
    assert_eq!(gone, vec![("publish-trial-3".to_owned(), dg(3))]);
}

#[test]
fn a_kept_index_keeps_the_manifests_it_lists_1026() {
    let mut index = manifest(9, &["multi"], 50, &[(19, 10)]);
    index.children = vec![dg(7), dg(8)];
    let repos = [repo(
        "depot-rust",
        vec![
            manifest(1, &["approved"], 10, &[(11, 100)]),
            index,
            manifest(2, &["stale"], 20, &[(12, 100)]),
        ],
    )];
    assert_eq!(dropped(&repos, &keep(&[1], 1), &[]), vec![dg(2)]);
}

#[test]
fn bytes_freed_count_only_blobs_no_kept_manifest_shares_1026() {
    let repos = [repo(
        "depot-rust",
        vec![
            manifest(1, &["keep"], 30, &[(11, 100), (12, 1000)]),
            manifest(2, &["drop"], 20, &[(11, 100), (13, 5000)]),
        ],
    )];
    let planned = plan(&repos, &keep(&[1], 1), &[]).unwrap();
    assert_eq!(planned.drop.len(), 1);
    assert_eq!(planned.total_bytes, 6100);
    assert_eq!(planned.kept_bytes, 1100);
    assert_eq!(planned.freed_bytes(), 5000);
}

#[test]
fn nothing_is_dropped_when_the_config_approves_nothing_1026() {
    let repos = [repo(
        "depot-rust",
        vec![manifest(1, &["a"], 10, &[(11, 100)])],
    )];
    let refused = plan(&repos, &keep(&[], 1), &[]);
    assert!(refused.unwrap_err().contains("approve"));
}

#[test]
fn an_approved_digest_no_tag_lists_is_reported_as_one_the_collection_would_delete_1029() {
    let repos = [repo(
        "depot-rust",
        vec![
            manifest(2, &["v1"], 20, &[(12, 100)]),
            manifest(3, &["v2"], 30, &[(13, 100)]),
        ],
    )];
    let planned = plan(&repos, &keep(&[1], 2), &[]).unwrap();
    let unpinned: Vec<(String, String)> = planned
        .unpinned
        .iter()
        .map(|u| (u.repo.clone(), u.digest.clone()))
        .collect();
    assert_eq!(unpinned, vec![("depot-rust".to_owned(), dg(1))]);
}

#[test]
fn a_digest_in_use_by_a_service_whose_tag_moved_is_unpinned_and_the_tag_of_a_container_is_kept_1029(
) {
    let repos = [repo(
        "depot-rust",
        vec![
            manifest(3, &["stale"], 10, &[(13, 100)]),
            manifest(4, &["new"], 40, &[(14, 100)]),
            manifest(5, &["newer"], 50, &[(15, 100)]),
        ],
    )];
    let in_use = [
        format!("{REGISTRY}/depot-rust:old@{}", dg(2)),
        format!("{REGISTRY}/depot-rust:stale"),
        "alpine:3.20".to_owned(),
        format!("other.host:5000/thing@{}", dg(9)),
    ];
    let planned = plan(&repos, &keep(&[5], 1), &in_use).unwrap();
    assert_eq!(planned.drop.len(), 1);
    assert_eq!(planned.drop[0].digest, dg(4));
    let unpinned: Vec<String> = planned.unpinned.iter().map(|u| u.digest.clone()).collect();
    assert_eq!(unpinned, vec![dg(2)]);
}

#[test]
fn an_approved_digest_is_pinned_whatever_the_host_of_its_reference_is_spelled_1029() {
    let repos = [repo(
        "depot-rust",
        vec![manifest(2, &["v1"], 20, &[(12, 100)])],
    )];
    let mut spelled = keep(&[], 2);
    spelled.approved = vec![format!("127.0.0.1:5055/depot-rust@{}", dg(1))];
    spelled.registry = "localhost:5055".into();
    let planned = plan(&repos, &spelled, &[]).unwrap();
    let unpinned: Vec<String> = planned.unpinned.iter().map(|u| u.digest.clone()).collect();
    assert_eq!(unpinned, vec![dg(1)]);
}

#[test]
fn an_approved_digest_that_is_the_child_of_an_index_keeps_the_index_and_needs_no_pin_1029() {
    let mut index = manifest(9, &["multi"], 5, &[(19, 10)]);
    index.children = vec![dg(7), dg(8)];
    let repos = [repo(
        "depot-rust",
        vec![
            index,
            manifest(3, &["new"], 30, &[(13, 100)]),
            manifest(4, &["newer"], 40, &[(14, 100)]),
        ],
    )];
    let planned = plan(&repos, &keep(&[7], 1), &[]).unwrap();
    let gone: Vec<String> = planned.drop.iter().map(|d| d.digest.clone()).collect();
    assert_eq!(gone, vec![dg(3)]);
    assert!(planned.unpinned.is_empty());
}

#[test]
fn a_guard_image_in_the_setup_toml_beside_the_config_is_kept_and_a_broken_one_refuses_1029() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "").unwrap();
    let guard = format!("{REGISTRY}/depot-guard@{}", dg(7));
    std::fs::write(
        dir.path().join("setup.toml"),
        format!(
            "address = \"192.168.0.10\"\ncoordinator_image = \"{REGISTRY}/busfactory@{}\"\nbuild_root = \"/srv\"\n[guard_images]\namd64 = \"{guard}\"\n",
            dg(6)
        ),
    )
    .unwrap();
    let config = DepotConfig {
        source: Some(file),
        ..DepotConfig::default()
    };
    let kept = keep_for(&config, &BTreeMap::new(), None).unwrap();
    assert!(kept.approved.contains(&guard), "{:?}", kept.approved);
    assert_eq!(kept.guards, Some(1));
    std::fs::write(dir.path().join("setup.toml"), "address = [").unwrap();
    let refused = keep_for(&config, &BTreeMap::new(), None).unwrap_err();
    assert!(refused.contains("setup.toml"), "{refused}");
}

#[test]
fn a_summary_is_remembered_for_an_hour_and_not_after_1029() {
    let dir = tempfile::tempdir().unwrap();
    let summary = Plan {
        total_bytes: 900,
        kept_bytes: 400,
        ..Plan::default()
    };
    assert!(remembered(dir.path(), 3600).is_none());
    remember(dir.path(), &summary);
    assert_eq!(remembered(dir.path(), 3600), Some(summary));
    std::fs::write(
        dir.path().join("registry-summary.json"),
        r#"{"at":1,"total":900,"kept":400}"#,
    )
    .unwrap();
    assert!(remembered(dir.path(), 3600).is_none());
}

struct Shell {
    runs: Mutex<Vec<String>>,
    answers: Vec<(String, String)>,
    fail_on: Vec<&'static str>,
}

impl Shell {
    fn new(extra: &[(&str, &str)]) -> Self {
        let mut answers: Vec<(String, String)> = extra
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        answers.extend([
            ("docker info".to_owned(), "true\n".to_owned()),
            (
                "docker inspect depot-registry".to_owned(),
                container_json("registry:3"),
            ),
            ("docker service ls -q".to_owned(), "svc1\n".to_owned()),
            (
                "docker service inspect".to_owned(),
                format!("{REGISTRY}/depot-rust@{}\n", dg(2)),
            ),
            (
                "docker service ps".to_owned(),
                "Running 5 minutes ago\n".to_owned(),
            ),
            (
                "garbage-collect".to_owned(),
                "stop=0 gc=0 start=0 running=true\n".to_owned(),
            ),
        ]);
        Self {
            runs: Mutex::new(Vec::new()),
            answers,
            fail_on: Vec::new(),
        }
    }

    fn failing(mut self, command: &'static str) -> Self {
        self.fail_on.push(command);
        self
    }

    fn ran(&self) -> Vec<String> {
        self.runs.lock().unwrap().clone()
    }
}

#[async_trait]
impl HostShell for Shell {
    async fn run(&self, _host: &HostSpec, command: &str) -> Result<String, String> {
        self.runs.lock().unwrap().push(command.to_owned());
        if self.fail_on.iter().any(|f| command.contains(f)) {
            return Err("boom".into());
        }
        Ok(self
            .answers
            .iter()
            .find(|(c, _)| command.contains(c.as_str()))
            .map_or("", |(_, a)| a)
            .to_owned())
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

fn container_json(image: &str) -> String {
    format!(
        r#"[{{"Name":"/depot-registry","Config":{{"Image":"{image}","Env":["PATH=/bin","REGISTRY_HTTP_TLS_CERTIFICATE=/certs/server.crt"],"Cmd":["serve","/etc/distribution/config.yml"]}},"Mounts":[{{"Type":"volume","Name":"devq-registry","Destination":"/var/lib/registry","RW":true}},{{"Type":"bind","Source":"/etc/depot/tls","Destination":"/certs","RW":false}}],"HostConfig":{{"PortBindings":{{"5000/tcp":[{{"HostIp":"","HostPort":"5000"}}]}},"RestartPolicy":{{"Name":"unless-stopped"}}}}}}]"#
    )
}

struct Api {
    repos: Vec<Repo>,
    deleted: Mutex<Vec<(String, String)>>,
    pinned: Mutex<Vec<(String, String)>>,
    deletes_off: bool,
    pin_fails: bool,
}

#[async_trait]
impl RegistryApi for Api {
    async fn repos(&self) -> Result<Vec<Repo>, String> {
        Ok(self.repos.clone())
    }

    async fn delete(&self, repo: &str, digest: &str) -> Result<(), RegistryError> {
        if self.deletes_off {
            return Err(RegistryError::DeletesOff);
        }
        self.deleted
            .lock()
            .unwrap()
            .push((repo.to_owned(), digest.to_owned()));
        Ok(())
    }

    async fn pin(&self, repo: &str, digest: &str) -> Result<(), String> {
        if self.pin_fails {
            return Err("gone".into());
        }
        self.pinned
            .lock()
            .unwrap()
            .push((repo.to_owned(), digest.to_owned()));
        Ok(())
    }
}

fn api() -> Api {
    Api {
        repos: vec![repo(
            "depot-rust",
            vec![
                manifest(1, &["approved"], 10, &[(11, 100)]),
                manifest(2, &["running"], 20, &[(12, 100)]),
                manifest(3, &["stale"], 30, &[(13, 100)]),
                manifest(4, &["new"], 40, &[(14, 100)]),
            ],
        )],
        deleted: Mutex::new(Vec::new()),
        pinned: Mutex::new(Vec::new()),
        deletes_off: false,
        pin_fails: false,
    }
}

async fn run_prune(
    api: &Api,
    shell: &Shell,
    dry_run: bool,
    collect: bool,
) -> Result<busfactory_depot::registry_prune::Report, String> {
    prune(
        api,
        shell,
        &host(),
        &keep(&[1], 1),
        "depot-registry",
        dry_run,
        collect,
    )
    .await
}

fn deleted(api: &Api) -> usize {
    api.deleted.lock().unwrap().len()
}

#[tokio::test]
async fn a_dry_run_deletes_nothing_pins_nothing_and_touches_no_container_1026() {
    let shell = Shell::new(&[]);
    let api = api();
    let report = run_prune(&api, &shell, true, true).await.unwrap();
    assert_eq!(report.plan.drop.len(), 1);
    assert_eq!(report.deleted, 0);
    assert!(!report.collected);
    assert_eq!(deleted(&api), 0);
    assert!(api.pinned.lock().unwrap().is_empty());
    assert!(shell.ran().iter().all(|c| !c.contains("garbage-collect")));
}

#[tokio::test]
async fn a_prune_deletes_then_stops_collects_and_starts_the_registry_in_one_script_1026() {
    let shell = Shell::new(&[]);
    let api = api();
    let report = run_prune(&api, &shell, false, true).await.unwrap();
    assert_eq!(report.deleted, 1);
    assert!(report.collected);
    assert_eq!(
        *api.deleted.lock().unwrap(),
        vec![("depot-rust".to_owned(), dg(3))]
    );
    let ran = shell.ran();
    let scripts: Vec<&String> = ran
        .iter()
        .filter(|c| c.contains("garbage-collect"))
        .collect();
    assert_eq!(scripts.len(), 1);
    let script = scripts[0];
    let at = |needle: &str| {
        script
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} in {script}"))
    };
    assert!(
        at("docker stop depot-registry")
            < at("garbage-collect --delete-untagged /etc/distribution/config.yml")
    );
    assert!(at("garbage-collect") < at("docker start depot-registry"));
    assert!(script.contains("--volumes-from depot-registry"));
    assert!(script.contains("registry:3"));
    assert!(script.contains("trap '' INT TERM HUP"), "{script}");
}

#[tokio::test]
async fn nothing_deleted_means_no_collection_and_no_collection_is_asked_for_with_no_collect_1029() {
    let shell = Shell::new(&[]);
    let mut empty = api();
    empty.repos = vec![repo(
        "depot-rust",
        vec![manifest(1, &["approved"], 10, &[(11, 100)])],
    )];
    let report = run_prune(&empty, &shell, false, true).await.unwrap();
    assert_eq!(report.deleted, 0);
    assert!(!report.collected);
    let shell = Shell::new(&[]);
    let api = api();
    let report = run_prune(&api, &shell, false, false).await.unwrap();
    assert_eq!(report.deleted, 1);
    assert!(shell
        .ran()
        .iter()
        .all(|c| !c.contains("docker stop") && !c.contains("garbage-collect")));
}

#[tokio::test]
async fn an_unpinned_approved_digest_is_tagged_before_anything_is_deleted_or_collected_1029() {
    let shell = Shell::new(&[]);
    let mut moved = api();
    moved.repos = vec![repo(
        "depot-rust",
        vec![
            manifest(2, &["v1"], 20, &[(12, 100)]),
            manifest(3, &["v2"], 30, &[(13, 100)]),
            manifest(4, &["v3"], 40, &[(14, 100)]),
        ],
    )];
    let report = run_prune(&moved, &shell, false, true).await.unwrap();
    assert_eq!(
        *moved.pinned.lock().unwrap(),
        vec![("depot-rust".to_owned(), dg(1))]
    );
    assert_eq!(report.pinned, 1);
    assert!(report.collected);
}

#[tokio::test]
async fn an_unpinned_digest_that_cannot_be_pinned_stops_the_prune_and_is_named_1029() {
    let shell = Shell::new(&[]);
    let mut moved = api();
    moved.pin_fails = true;
    moved.repos = vec![repo(
        "depot-rust",
        vec![
            manifest(2, &["v1"], 20, &[(12, 100)]),
            manifest(3, &["v2"], 30, &[(13, 100)]),
        ],
    )];
    let err = run_prune(&moved, &shell, false, true).await.unwrap_err();
    assert!(err.contains(&dg(1)), "{err}");
    assert_eq!(deleted(&moved), 0);
    assert!(shell.ran().iter().all(|c| !c.contains("garbage-collect")));
}

#[tokio::test]
async fn a_failing_service_query_is_an_error_and_nothing_is_deleted_1029() {
    let shell = Shell::new(&[]).failing("docker service ls");
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(err.contains("service"), "{err}");
    assert_eq!(deleted(&api), 0);
}

#[tokio::test]
async fn a_host_that_is_not_the_swarm_manager_deletes_nothing_1029() {
    let shell = Shell::new(&[("docker info", "false\n")]);
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(err.contains("manager"), "{err}");
    assert_eq!(deleted(&api), 0);
}

#[tokio::test]
async fn no_registry_container_on_this_host_deletes_nothing_1029() {
    let shell = Shell::new(&[]).failing("docker inspect depot-registry");
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(err.contains("depot-registry"), "{err}");
    assert_eq!(deleted(&api), 0);
}

#[tokio::test]
async fn registry_2_is_never_collected_with_delete_untagged_1029() {
    let shell = Shell::new(&[(
        "docker inspect depot-registry",
        &container_json("registry:2"),
    )]);
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(
        err.contains("registry:3") && err.contains("--no-collect"),
        "{err}"
    );
    assert_eq!(deleted(&api), 0);
    assert!(shell.ran().iter().all(|c| !c.contains("garbage-collect")));
    let report = run_prune(&api, &shell, false, false).await.unwrap();
    assert_eq!(report.deleted, 1);
}

#[tokio::test]
async fn starting_passengers_hold_the_collection_back_before_anything_changes_1029() {
    let shell = Shell::new(&[(
        "docker service ps",
        "Preparing 2 seconds ago\nRunning 1 minute ago\n",
    )]);
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(err.contains("starting"), "{err}");
    assert_eq!(deleted(&api), 0);
}

#[tokio::test]
async fn the_services_and_the_containers_both_count_as_in_use_1029() {
    let shell = Shell::new(&[("docker ps", &format!("{REGISTRY}/depot-rust:stale\n"))]);
    let api = api();
    let report = run_prune(&api, &shell, true, true).await.unwrap();
    assert!(report.plan.drop.is_empty(), "{:?}", report.plan.drop);
}

#[tokio::test]
async fn a_stop_that_fails_is_reported_and_the_start_is_still_in_the_script_1029() {
    let shell = Shell::new(&[(
        "garbage-collect",
        "stop=1 gc=skipped start=0 running=true\n",
    )]);
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(err.contains("stop"), "{err}");
    let ran = shell.ran();
    let script = ran.iter().find(|c| c.contains("garbage-collect")).unwrap();
    assert!(
        script.find("docker start depot-registry").unwrap()
            > script.find("docker stop depot-registry").unwrap()
    );
}

#[tokio::test]
async fn a_start_that_fails_names_the_docker_start_to_run_1029() {
    let shell = Shell::new(&[("garbage-collect", "stop=0 gc=0 start=1 running=false\n")]);
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(err.contains("docker start depot-registry"), "{err}");
}

#[tokio::test]
async fn a_failed_collection_still_reports_the_registry_started_again_1026() {
    let shell = Shell::new(&[(
        "garbage-collect",
        "stop=0 gc=1 start=0 running=true\nboom\n",
    )]);
    let api = api();
    let err = run_prune(&api, &shell, false, true).await.unwrap_err();
    assert!(
        err.contains("boom") && err.contains("started again"),
        "{err}"
    );
}

#[tokio::test]
async fn nothing_is_deleted_when_the_config_approves_nothing_1026_prune() {
    let shell = Shell::new(&[]);
    let api = api();
    let err = prune(
        &api,
        &shell,
        &host(),
        &keep(&[], 1),
        "depot-registry",
        false,
        true,
    )
    .await
    .unwrap_err();
    assert!(err.contains("approve"), "{err}");
    assert_eq!(deleted(&api), 0);
}

#[tokio::test]
async fn the_recreate_command_comes_from_the_running_container_and_the_405_message_prints_it_1029()
{
    let shell = Shell::new(&[]);
    let found = inspect_container(&shell, &host(), "depot-registry")
        .await
        .unwrap();
    let command = recreate_command(&found).unwrap();
    for part in [
        "docker rm -f depot-registry",
        "--name depot-registry",
        "--restart unless-stopped",
        "-p 5000:5000",
        "-v devq-registry:/var/lib/registry",
        "-v /etc/depot/tls:/certs:ro",
        "-e REGISTRY_HTTP_TLS_CERTIFICATE=/certs/server.crt",
        "-e REGISTRY_STORAGE_DELETE_ENABLED=true",
        "registry:3",
    ] {
        assert!(command.contains(part), "{part} in {command}");
    }
    assert!(!command.contains("PATH="), "{command}");
    let mut off = api();
    off.deletes_off = true;
    let err = run_prune(&off, &shell, false, true).await.unwrap_err();
    assert!(err.contains("-v devq-registry:/var/lib/registry"), "{err}");
}

#[tokio::test]
async fn a_registry_with_no_volume_is_never_told_to_be_recreated_1029() {
    let bare = container_json("registry:3").replace(
        r#"{"Type":"volume","Name":"devq-registry","Destination":"/var/lib/registry","RW":true},"#,
        "",
    );
    let shell = Shell::new(&[("docker inspect depot-registry", &bare)]);
    let found = inspect_container(&shell, &host(), "depot-registry")
        .await
        .unwrap();
    assert!(recreate_command(&found).is_err());
}

type Routes = BTreeMap<String, (u16, Vec<(String, String)>, String)>;

async fn fake_registry(routes: Routes) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut received = Vec::new();
            let mut buffer = vec![0u8; 8192];
            let head_end = loop {
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                if n == 0 {
                    break None;
                }
                received.extend_from_slice(&buffer[..n]);
                if let Some(at) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(at + 4);
                }
            };
            let Some(head_end) = head_end else { continue };
            let head = String::from_utf8_lossy(&received[..head_end]).to_string();
            let wanted: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            while received.len() < head_end + wanted {
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buffer[..n]);
            }
            let mut line = head.lines().next().unwrap_or("").split(' ');
            let key = format!(
                "{} {}",
                line.next().unwrap_or(""),
                line.next().unwrap_or("")
            );
            log.lock().unwrap().push(key.clone());
            let (status, headers, body) =
                routes
                    .get(&key)
                    .cloned()
                    .unwrap_or((404, Vec::new(), String::new()));
            let mut reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (name, value) in headers {
                reply.push_str(&format!("{name}: {value}\r\n"));
            }
            reply.push_str("\r\n");
            reply.push_str(&body);
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    (base, seen)
}

fn served(body: &str, digest: &str) -> (u16, Vec<(String, String)>, String) {
    (
        200,
        vec![
            ("Docker-Content-Digest".into(), digest.into()),
            (
                "Content-Type".into(),
                "application/vnd.oci.image.manifest.v1+json".into(),
            ),
        ],
        body.into(),
    )
}

fn plain(status: u16, body: &str) -> (u16, Vec<(String, String)>, String) {
    (status, Vec::new(), body.into())
}

fn image_manifest(config: u8, layer: u8, size: u64) -> String {
    format!(
        r#"{{"schemaVersion":2,"config":{{"digest":"{}","size":10}},"layers":[{{"digest":"{}","size":{size}}}]}}"#,
        dg(config),
        dg(layer)
    )
}

#[tokio::test]
async fn the_http_registry_lists_repos_with_tags_sizes_and_creation_times_and_deletes_1026() {
    let mut routes = Routes::new();
    routes.insert(
        "GET /v2/_catalog?n=1000".into(),
        plain(200, r#"{"repositories":["depot-rust","trial"]}"#),
    );
    routes.insert(
        "GET /v2/depot-rust/tags/list".into(),
        plain(200, r#"{"name":"depot-rust","tags":["1","latest"]}"#),
    );
    routes.insert(
        "GET /v2/trial/tags/list".into(),
        plain(200, r#"{"name":"trial","tags":null}"#),
    );
    for tag in ["1", "latest"] {
        routes.insert(
            format!("GET /v2/depot-rust/manifests/{tag}"),
            served(&image_manifest(21, 22, 500), &dg(30)),
        );
    }
    routes.insert(
        format!("GET /v2/depot-rust/blobs/{}", dg(21)),
        plain(200, r#"{"created":"2026-12-30T01:03:04.5Z"}"#),
    );
    routes.insert(
        format!("DELETE /v2/depot-rust/manifests/{}", dg(30)),
        plain(202, ""),
    );
    routes.insert(
        format!("DELETE /v2/trial/manifests/{}", dg(31)),
        plain(405, r#"{"errors":[{"code":"UNSUPPORTED"}]}"#),
    );
    let (base, seen) = fake_registry(routes).await;
    let registry = HttpRegistry::new(&base, None).unwrap();
    let repos = registry.repos().await.unwrap();
    assert_eq!(repos.len(), 2);
    let rust = repos.iter().find(|r| r.name == "depot-rust").unwrap();
    assert_eq!(rust.manifests.len(), 1);
    let only = &rust.manifests[0];
    assert_eq!(only.digest, dg(30));
    let mut tags = only.tags.clone();
    tags.sort();
    assert_eq!(tags, vec!["1", "latest"]);
    assert_eq!(only.created, 1_798_592_584);
    assert_eq!(only.blobs.get(&dg(22)), Some(&500));
    assert!(repos
        .iter()
        .find(|r| r.name == "trial")
        .unwrap()
        .manifests
        .is_empty());
    registry.delete("depot-rust", &dg(30)).await.unwrap();
    assert_eq!(
        registry.delete("trial", &dg(31)).await.unwrap_err(),
        RegistryError::DeletesOff
    );
    assert!(seen
        .lock()
        .unwrap()
        .contains(&format!("DELETE /v2/depot-rust/manifests/{}", dg(30))));
}

#[tokio::test]
async fn an_index_lists_its_children_takes_its_time_from_the_platforms_and_the_catalog_is_paged_1029(
) {
    let mut routes = Routes::new();
    routes.insert(
        "GET /v2/_catalog?n=1000".into(),
        (
            200,
            vec![(
                "Link".into(),
                r#"</v2/_catalog?last=aaa&n=1000>; rel="next""#.into(),
            )],
            r#"{"repositories":["aaa"]}"#.into(),
        ),
    );
    routes.insert(
        "GET /v2/_catalog?last=aaa&n=1000".into(),
        plain(200, r#"{"repositories":["multi"]}"#),
    );
    routes.insert(
        "GET /v2/aaa/tags/list".into(),
        plain(200, r#"{"name":"aaa","tags":null}"#),
    );
    routes.insert(
        "GET /v2/multi/tags/list".into(),
        plain(200, r#"{"name":"multi","tags":["m"]}"#),
    );
    let index = format!(
        r#"{{"schemaVersion":2,"manifests":[{{"digest":"{}","platform":{{"architecture":"amd64","os":"linux"}}}},{{"digest":"{}","platform":{{"architecture":"unknown","os":"unknown"}},"annotations":{{"vnd.docker.reference.type":"attestation-manifest"}}}}]}}"#,
        dg(41),
        dg(42)
    );
    routes.insert("GET /v2/multi/manifests/m".into(), served(&index, &dg(40)));
    routes.insert(
        format!("GET /v2/multi/manifests/{}", dg(41)),
        served(&image_manifest(51, 52, 300), &dg(41)),
    );
    routes.insert(
        format!("GET /v2/multi/manifests/{}", dg(42)),
        served(&image_manifest(53, 54, 7), &dg(42)),
    );
    routes.insert(
        format!("GET /v2/multi/blobs/{}", dg(51)),
        plain(200, r#"{"created":"2026-12-30T01:03:04Z"}"#),
    );
    routes.insert(format!("GET /v2/multi/blobs/{}", dg(53)), plain(200, "{}"));
    let (base, seen) = fake_registry(routes).await;
    let registry = HttpRegistry::new(&base, None).unwrap();
    let repos = registry.repos().await.unwrap();
    let names: Vec<&str> = repos.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["aaa", "multi"]);
    let index = &repos[1].manifests[0];
    assert_eq!(index.digest, dg(40));
    assert_eq!(index.children, vec![dg(41), dg(42)]);
    assert_eq!(index.created, 1_798_592_584);
    assert_eq!(index.blobs.get(&dg(52)), Some(&300));
    assert_eq!(index.blobs.get(&dg(54)), Some(&7));
    assert!(seen
        .lock()
        .unwrap()
        .contains(&"GET /v2/_catalog?last=aaa&n=1000".to_owned()));
}

#[tokio::test]
async fn pinning_tags_the_manifest_under_a_keep_name_with_its_own_content_type_1029() {
    let mut routes = Routes::new();
    let body = image_manifest(51, 52, 300);
    routes.insert(
        format!("GET /v2/depot-rust/manifests/{}", dg(0x41)),
        served(&body, &dg(0x41)),
    );
    routes.insert(
        "PUT /v2/depot-rust/manifests/keep-414141414141".into(),
        plain(201, ""),
    );
    let (base, seen) = fake_registry(routes).await;
    let registry = HttpRegistry::new(&base, None).unwrap();
    registry.pin("depot-rust", &dg(0x41)).await.unwrap();
    assert!(seen
        .lock()
        .unwrap()
        .contains(&"PUT /v2/depot-rust/manifests/keep-414141414141".to_owned()));
    let gone = registry.pin("depot-rust", &dg(0x42)).await.unwrap_err();
    assert!(gone.contains(&dg(0x42)), "{gone}");
}

#[test]
fn the_keep_count_is_a_config_knob_and_the_registry_prune_command_parses_1026() {
    let config = DepotConfig::parse("[cleanup]\nregistry_keep_last = 2\n").unwrap();
    let knob = serde_json::to_value(&config.cleanup).unwrap();
    assert_eq!(knob["registry_keep_last"], 2);
    let default = serde_json::to_value(&DepotConfig::default().cleanup).unwrap();
    assert_eq!(default["registry_keep_last"], 3);
    for args in [
        vec!["registry", "prune"],
        vec!["registry", "prune", "--dry-run"],
        vec!["registry", "prune", "--keep-last", "5", "--no-collect"],
        vec!["registry", "prune", "--container", "registry"],
    ] {
        let parsed = DepotCli::try_parse_from(std::iter::once("depot").chain(args.iter().copied()));
        assert!(parsed.is_ok(), "{args:?}");
    }
}
