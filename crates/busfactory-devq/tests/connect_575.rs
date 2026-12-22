use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_devq::connect::{apply, client_config, routes_config, Check, ClientSetup, Files};
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::defaults::{PoolDefaults, SHIPPED};
use busfactory_devq_core::worker::Arch;

fn defaults() -> PoolDefaults {
    PoolDefaults::layered(SHIPPED, None, None).unwrap()
}

fn setup() -> ClientSetup {
    ClientSetup {
        url: "https://higara:8787".into(),
        token_file: PathBuf::from("/home/rom/.config/devq/token"),
        ca_file: Some(PathBuf::from("/home/rom/.config/devq/ca.pem")),
    }
}

#[test]
fn the_client_section_names_the_url_the_token_file_and_the_ca_and_nothing_secret() {
    let out = client_config("", &setup()).unwrap();
    let parsed = DevqConfig::parse(&out).unwrap();
    assert_eq!(parsed.client.url, "https://higara:8787");
    assert_eq!(
        parsed.client.token_file,
        Some(PathBuf::from("/home/rom/.config/devq/token"))
    );
    assert_eq!(
        parsed.client.ca_file,
        Some(PathBuf::from("/home/rom/.config/devq/ca.pem"))
    );
}

#[test]
fn the_client_section_keeps_everything_else_the_user_wrote() {
    let before = "[pool]\nname = \"mine\"\n\n[client]\nworkspace_roots = [\"/work\"]\n";
    let parsed = DevqConfig::parse(&client_config(before, &setup()).unwrap()).unwrap();
    assert_eq!(parsed.pool.name, "mine");
    assert_eq!(parsed.client.workspace_roots, [PathBuf::from("/work")]);
    assert_eq!(parsed.client.url, "https://higara:8787");
}

fn routes(table: &toml::Table) -> Vec<(String, String)> {
    table["tools"]["devq_route"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["match"].as_str().unwrap().to_owned(),
                r["profile"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn the_routes_are_cargo_test_cargo_build_and_playwright_and_docker_stays_local() {
    let out = routes_config("", &defaults()).unwrap();
    let table: toml::Table = out.parse().unwrap();
    let got = routes(&table);
    assert!(got.contains(&("cargo test*".into(), "unit-test".into())));
    assert!(got.contains(&("cargo build*".into(), "build".into())));
    assert!(got.contains(&("npx playwright*".into(), "e2e".into())));
    let local: Vec<&str> = table["tools"]["devq_local"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(local.contains(&"docker *"));
    assert!(local.contains(&"cargo bench*"));
}

#[test]
fn writing_the_routes_twice_changes_nothing_and_keeps_the_users_own_routes() {
    let before = "model = \"x\"\n\n[tools]\nweb = true\n\n[[tools.devq_route]]\nmatch = \"make *\"\nprofile = \"build\"\n\n[[tools.devq_route]]\nmatch = \"cargo test*\"\nprofile = \"lint\"\n";
    let once = routes_config(before, &defaults()).unwrap();
    let twice = routes_config(&once, &defaults()).unwrap();
    assert_eq!(once, twice);
    let table: toml::Table = once.parse().unwrap();
    let got = routes(&table);
    assert!(got.contains(&("make *".into(), "build".into())));
    assert!(got.contains(&("cargo test*".into(), "unit-test".into())));
    assert!(!got.contains(&("cargo test*".into(), "lint".into())));
    assert_eq!(got.iter().filter(|(m, _)| m == "cargo test*").count(), 1);
    assert_eq!(table["model"].as_str(), Some("x"));
    assert_eq!(table["tools"]["web"].as_bool(), Some(true));
}

struct Pool {
    doctor_ok: bool,
    workers: Vec<(&'static str, Arch)>,
    unreachable: Vec<&'static str>,
    probes: Mutex<Vec<(Arch, String)>>,
    rotation: Mutex<usize>,
}

impl Pool {
    fn new(workers: Vec<(&'static str, Arch)>) -> Self {
        Self {
            doctor_ok: true,
            workers,
            unreachable: Vec::new(),
            probes: Mutex::default(),
            rotation: Mutex::default(),
        }
    }
}

#[async_trait]
impl Check for Pool {
    async fn doctor(&self) -> Result<(), String> {
        if self.doctor_ok {
            Ok(())
        } else {
            Err("registry: certificate not trusted".into())
        }
    }

    async fn workers(&self) -> Result<Vec<(String, Arch)>, String> {
        Ok(self
            .workers
            .iter()
            .map(|(n, a)| ((*n).to_owned(), *a))
            .collect())
    }

    async fn probe(&self, arch: Arch, key: &str) -> Result<String, String> {
        self.probes.lock().unwrap().push((arch, key.to_owned()));
        let candidates: Vec<&str> = self
            .workers
            .iter()
            .filter(|(n, a)| *a == arch && !self.unreachable.contains(n))
            .map(|(n, _)| *n)
            .collect();
        if candidates.is_empty() {
            return Err("no worker of that architecture took it".into());
        }
        let mut turn = self.rotation.lock().unwrap();
        *turn += 1;
        Ok(candidates[*turn % candidates.len()].to_owned())
    }
}

fn files(dir: &std::path::Path) -> Files {
    Files {
        devq: dir.join("devq.toml"),
        busfactory: dir.join("config.toml"),
    }
}

#[tokio::test]
async fn a_pool_that_passes_gets_both_files_and_a_table_with_one_row_per_node() {
    let dir = tempfile::tempdir().unwrap();
    let f = files(dir.path());
    let pool = Pool::new(vec![
        ("higara", Arch::Amd64),
        ("mars", Arch::Amd64),
        ("mercury", Arch::Arm64),
    ]);
    let rows = apply(&f, &defaults(), &setup(), &pool).await.unwrap();
    let mut seen: Vec<(String, Arch)> = rows.iter().map(|r| (r.node.clone(), r.arch)).collect();
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        seen,
        [
            ("higara".into(), Arch::Amd64),
            ("mars".into(), Arch::Amd64),
            ("mercury".into(), Arch::Arm64)
        ]
    );
    assert!(rows.iter().all(|r| r.ran));
    assert!(std::fs::read_to_string(&f.devq)
        .unwrap()
        .contains("https://higara:8787"));
    assert!(std::fs::read_to_string(&f.busfactory)
        .unwrap()
        .contains("cargo test*"));
}

#[tokio::test]
async fn every_probe_job_has_its_own_idempotency_key() {
    let dir = tempfile::tempdir().unwrap();
    let pool = Pool::new(vec![("higara", Arch::Amd64), ("mars", Arch::Amd64)]);
    apply(&files(dir.path()), &defaults(), &setup(), &pool)
        .await
        .unwrap();
    let keys: Vec<String> = pool
        .probes
        .lock()
        .unwrap()
        .iter()
        .map(|(_, k)| k.clone())
        .collect();
    let mut unique = keys.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(keys.len(), unique.len());
    assert!(keys.len() >= 2);
}

#[tokio::test]
async fn a_failing_doctor_rolls_the_routes_back_to_what_was_there_and_submits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let f = files(dir.path());
    std::fs::write(&f.busfactory, "model = \"x\"\n").unwrap();
    std::fs::write(&f.devq, "[pool]\nname = \"mine\"\n").unwrap();
    let mut pool = Pool::new(vec![("higara", Arch::Amd64)]);
    pool.doctor_ok = false;
    let failure = apply(&f, &defaults(), &setup(), &pool).await.unwrap_err();
    assert!(failure.why.contains("certificate not trusted"));
    assert!(failure.rolled_back);
    assert_eq!(
        std::fs::read_to_string(&f.busfactory).unwrap(),
        "model = \"x\"\n"
    );
    assert_eq!(
        std::fs::read_to_string(&f.devq).unwrap(),
        "[pool]\nname = \"mine\"\n"
    );
    assert!(pool.probes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn files_that_did_not_exist_do_not_exist_after_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let f = files(dir.path());
    let mut pool = Pool::new(vec![("higara", Arch::Amd64)]);
    pool.doctor_ok = false;
    apply(&f, &defaults(), &setup(), &pool).await.unwrap_err();
    assert!(!f.busfactory.exists());
    assert!(!f.devq.exists());
}

#[tokio::test]
async fn a_node_that_no_probe_reaches_fails_the_check_names_it_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let f = files(dir.path());
    let mut pool = Pool::new(vec![("higara", Arch::Amd64), ("mars", Arch::Amd64)]);
    pool.unreachable = vec!["mars"];
    let failure = apply(&f, &defaults(), &setup(), &pool).await.unwrap_err();
    assert!(failure.why.contains("mars"));
    assert!(failure.rows.iter().any(|r| r.node == "mars" && !r.ran));
    assert!(failure.rows.iter().any(|r| r.node == "higara" && r.ran));
    assert!(!f.busfactory.exists());
}

#[tokio::test]
async fn a_pool_with_no_workers_fails_instead_of_passing_with_an_empty_table() {
    let dir = tempfile::tempdir().unwrap();
    let f = files(dir.path());
    let failure = apply(&f, &defaults(), &setup(), &Pool::new(Vec::new()))
        .await
        .unwrap_err();
    assert!(failure.why.contains("no workers"));
    assert!(!f.busfactory.exists());
}

#[test]
fn the_users_comments_survive_both_writers() {
    let devq = "# my pool\n[pool]\nname = \"mine\" # keep this name\n\n# the client\n[client]\nworkspace_roots = [\"/work\"]\n";
    let out = client_config(devq, &setup()).unwrap();
    for note in ["# my pool", "# keep this name", "# the client"] {
        assert!(out.contains(note), "{note} lost in {out}");
    }
    let busfactory = "# models\nmodel = \"x\"\n\n# tools\n[tools]\nweb = true # on\n\n# mine\n[[tools.devq_route]]\nmatch = \"make *\"\nprofile = \"build\"\n";
    let out = routes_config(busfactory, &defaults()).unwrap();
    for note in ["# models", "# tools", "# on", "# mine"] {
        assert!(out.contains(note), "{note} lost in {out}");
    }
}
