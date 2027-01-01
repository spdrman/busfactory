use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_depot::bootstrap::{plan as bootstrap_plan, Bootstrap, Material};
use busfactory_depot::cli::DepotCli;
use busfactory_depot::registry_prune::{
    collect_garbage, in_use_images, plan, prune, HttpRegistry, Keep, Manifest, RegistryApi,
    RegistryError, Repo,
};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::probe::{HostShell, HostSpec};
use clap::Parser;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
            .map(|n| format!("registry.local:5000/depot-rust@{}", dg(*n)))
            .collect(),
        keep_last,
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
        registry_image: "registry:2".into(),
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
    let in_use = [format!("registry.local:5000/depot-rust@{}", dg(2))];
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
    let in_use = ["registry.local:5000/depot-rust:1".to_owned()];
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
            manifest(7, &["amd64"], 5, &[(17, 100)]),
            manifest(8, &["arm64"], 6, &[(18, 100)]),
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
        vec![
            manifest(1, &["a"], 10, &[(11, 100)]),
            manifest(2, &["b"], 20, &[(12, 100)]),
        ],
    )];
    let refused = plan(&repos, &keep(&[], 1), &[]);
    assert!(refused.unwrap_err().contains("approve"));
}

struct Shell {
    runs: Mutex<Vec<String>>,
    answers: Vec<(&'static str, &'static str)>,
    fail_on: Option<&'static str>,
}

impl Shell {
    fn new(answers: &[(&'static str, &'static str)]) -> Self {
        Self {
            runs: Mutex::new(Vec::new()),
            answers: answers.to_vec(),
            fail_on: None,
        }
    }

    fn ran(&self) -> Vec<String> {
        self.runs.lock().unwrap().clone()
    }
}

#[async_trait]
impl HostShell for Shell {
    async fn run(&self, _host: &HostSpec, command: &str) -> Result<String, String> {
        self.runs.lock().unwrap().push(command.to_owned());
        if self.fail_on.is_some_and(|f| command.contains(f)) {
            return Err("boom".into());
        }
        Ok(self
            .answers
            .iter()
            .find(|(c, _)| command.contains(c))
            .map_or("", |(_, a)| a)
            .to_owned())
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

const REGISTRY_FACTS: (&str, &str) = (
    "docker inspect -f '{{.Config.Image}}",
    "registry:2 /etc/docker/registry/config.yml\n",
);

struct Api {
    repos: Vec<Repo>,
    deleted: Mutex<Vec<(String, String)>>,
    deletes_off: bool,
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
}

fn api(deletes_off: bool) -> Api {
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
        deletes_off,
    }
}

fn running_two() -> String {
    format!("registry.local:5000/depot-rust@{}\n", dg(2))
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

#[tokio::test]
async fn the_images_services_and_containers_run_are_what_is_in_use_1026() {
    let shell = Shell::new(&[
        ("docker service", leak(running_two())),
        ("docker ps", "registry:2\n"),
    ]);
    let mut images = in_use_images(&shell, &host()).await.unwrap();
    images.sort();
    assert_eq!(
        images,
        vec![
            format!("registry.local:5000/depot-rust@{}", dg(2)),
            "registry:2".to_owned()
        ]
    );
}

#[tokio::test]
async fn a_dry_run_deletes_nothing_and_touches_no_container_1026() {
    let shell = Shell::new(&[("docker service", leak(running_two()))]);
    let api = api(false);
    let report = prune(
        &api,
        &shell,
        &host(),
        &keep(&[1], 1),
        "depot-registry",
        true,
        true,
    )
    .await
    .unwrap();
    assert_eq!(report.plan.drop.len(), 1);
    assert_eq!(report.deleted, 0);
    assert!(!report.collected);
    assert!(api.deleted.lock().unwrap().is_empty());
    assert!(shell
        .ran()
        .iter()
        .all(|c| !c.contains("stop") && !c.contains("garbage-collect")));
}

#[tokio::test]
async fn a_prune_deletes_the_dropped_manifests_then_stops_collects_and_starts_the_registry_1026() {
    let shell = Shell::new(&[
        ("docker service", leak(running_two())),
        REGISTRY_FACTS,
        ("{{.State.Running}}", "true\n"),
    ]);
    let api = api(false);
    let report = prune(
        &api,
        &shell,
        &host(),
        &keep(&[1], 1),
        "depot-registry",
        false,
        true,
    )
    .await
    .unwrap();
    assert_eq!(report.deleted, 1);
    assert!(report.collected);
    assert_eq!(
        *api.deleted.lock().unwrap(),
        vec![("depot-rust".to_owned(), dg(3))]
    );
    let ran = shell.ran();
    let at = |needle: &str| ran.iter().position(|c| c.contains(needle)).unwrap();
    assert!(
        at("docker stop depot-registry")
            < at("garbage-collect --delete-untagged /etc/docker/registry/config.yml")
    );
    assert!(at("garbage-collect") < at("docker start depot-registry"));
    assert!(ran[at("garbage-collect")].contains("--volumes-from depot-registry"));
}

#[tokio::test]
async fn a_registry_that_refuses_deletes_is_told_how_to_enable_them_and_never_stopped_1026() {
    let shell = Shell::new(&[("docker service", leak(running_two())), REGISTRY_FACTS]);
    let err = prune(
        &api(true),
        &shell,
        &host(),
        &keep(&[1], 1),
        "depot-registry",
        false,
        true,
    )
    .await
    .unwrap_err();
    assert!(err.contains("REGISTRY_STORAGE_DELETE_ENABLED"), "{err}");
    assert!(shell.ran().iter().all(|c| !c.contains("docker stop")));
}

#[tokio::test]
async fn the_registry_is_started_again_when_the_collection_fails_1026() {
    let mut shell = Shell::new(&[REGISTRY_FACTS, ("{{.State.Running}}", "true\n")]);
    shell.fail_on = Some("garbage-collect");
    let err = collect_garbage(&shell, &host(), "depot-registry")
        .await
        .unwrap_err();
    assert!(err.contains("boom"), "{err}");
    let ran = shell.ran();
    let stop = ran.iter().position(|c| c.contains("docker stop")).unwrap();
    let start = ran.iter().position(|c| c.contains("docker start")).unwrap();
    assert!(stop < start);
}

#[tokio::test]
async fn nothing_is_deleted_when_the_config_approves_nothing_1026_prune() {
    let shell = Shell::new(&[]);
    let api = api(false);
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
    assert!(api.deleted.lock().unwrap().is_empty());
}

type Routes = BTreeMap<String, (u16, Vec<(String, String)>, String)>;

async fn fake_registry(routes: Routes) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = vec![0u8; 8192];
            let n = stream.read(&mut buffer).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buffer[..n]).to_string();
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
        vec![("Docker-Content-Digest".into(), digest.into())],
        body.into(),
    )
}

fn plain(status: u16, body: &str) -> (u16, Vec<(String, String)>, String) {
    (status, Vec::new(), body.into())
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
    let manifest = format!(
        r#"{{"schemaVersion":2,"config":{{"digest":"{}","size":10}},"layers":[{{"digest":"{}","size":500}}]}}"#,
        dg(21),
        dg(22)
    );
    for tag in ["1", "latest"] {
        routes.insert(
            format!("GET /v2/depot-rust/manifests/{tag}"),
            served(&manifest, &dg(30)),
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
