use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_depot::setup::{apply, plan, scrub, Executor, PlannedStep};
use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::defaults::{FleetDefaults, SHIPPED};
use busfactory_depot_core::probe::{Daemon, HostReport, Runtime, SwarmRole};

const TOKEN: &str = "SWMTKN-1-0123456789abcdef";

fn report(name: &str, arch: Arch, swarm: SwarmRole) -> HostReport {
    HostReport {
        name: name.into(),
        reachable: true,
        problem: None,
        arch: Some(arch),
        cpus: Some(4),
        memory_bytes: Some(8 << 30),
        docker_version: Some("29.0.2".into()),
        docker_supported: Some(true),
        docker_root_dir: Some("/var/lib/docker".into()),
        daemon: Some(Daemon::Rootful),
        runtime: Some(Runtime::Native),
        swarm: Some(swarm),
        ports: Vec::new(),
        spec: None,
    }
}

fn fleet() -> Vec<HostReport> {
    vec![
        report("higara", Arch::Amd64, SwarmRole::Manager),
        report("mars", Arch::Amd64, SwarmRole::Inactive),
        report("mercury", Arch::Arm64, SwarmRole::Inactive),
    ]
}

fn defaults() -> FleetDefaults {
    FleetDefaults::layered(SHIPPED, Some("benchmark_hosts = [\"mercury\"]\n"), None).unwrap()
}

fn ids(steps: &[PlannedStep]) -> Vec<&str> {
    steps.iter().map(|s| s.id.as_str()).collect()
}

#[test]
fn a_clean_probe_needs_no_answer_and_every_decision_comes_from_the_defaults() {
    let plan = plan(&fleet(), &defaults()).unwrap();
    assert_eq!(plan.manager, "higara");
    let got = ids(&plan.steps);
    let at = |id: &str| {
        got.iter()
            .position(|s| *s == id)
            .unwrap_or_else(|| panic!("no {id} in {got:?}"))
    };
    assert_eq!(got.iter().filter(|s| s.starts_with("trust:")).count(), 3);
    assert_eq!(got.iter().filter(|s| s.starts_with("join:")).count(), 3);
    assert!(at("bootstrap:higara") < at("trust:higara"));
    assert!(at("trust:mercury") < at("join:higara"));
    assert!(at("join:mercury") < at("image:rust-arm64"));
    for alias in [
        "rust-amd64",
        "rust-arm64",
        "playwright-amd64",
        "playwright-arm64",
    ] {
        assert!(
            at(&format!("image:{alias}")) < at("hook:mercury"),
            "{alias}"
        );
    }
    assert!(at("hook:mercury") < at("connect:higara"));
    assert_eq!(got.last().copied(), Some("connect:higara"));
    assert!(!got.contains(&"hook:mars"));
}

#[test]
fn the_plan_says_what_each_step_changes_on_which_host() {
    let plan = plan(&fleet(), &defaults()).unwrap();
    for step in &plan.steps {
        assert!(!step.summary.is_empty(), "{}", step.id);
        assert!(fleet().iter().any(|h| h.name == step.host), "{}", step.id);
    }
}

#[test]
fn a_host_that_cannot_be_reached_or_runs_old_docker_becomes_a_question_and_nothing_is_planned() {
    let mut hosts = fleet();
    hosts[1].reachable = false;
    hosts[1].problem = Some("ssh: Connection refused".into());
    hosts[2].docker_supported = Some(false);
    hosts[2].docker_version = Some("24.0.1".into());
    let questions = plan(&hosts, &defaults()).unwrap_err();
    let named: Vec<&str> = questions.iter().map(|q| q.host.as_str()).collect();
    assert_eq!(named, ["mars", "mercury"]);
    assert!(questions[0].problem.contains("Connection refused"));
    assert!(questions[1].problem.contains("24.0.1"));
}

#[test]
fn an_architecture_with_no_host_to_build_on_is_a_question_about_that_image() {
    let hosts = vec![
        report("higara", Arch::Amd64, SwarmRole::Manager),
        report("mars", Arch::Amd64, SwarmRole::Inactive),
    ];
    let questions = plan(&hosts, &defaults()).unwrap_err();
    assert!(
        questions.iter().any(|q| q.problem.contains("arm64")),
        "{questions:?}"
    );
}

#[test]
fn two_managers_are_a_question_and_no_manager_picks_the_first_host() {
    let mut hosts = fleet();
    hosts[1].swarm = Some(SwarmRole::Manager);
    assert!(plan(&hosts, &defaults()).is_err());
    let mut hosts = fleet();
    hosts[0].swarm = Some(SwarmRole::Inactive);
    assert_eq!(plan(&hosts, &defaults()).unwrap().manager, "higara");
}

struct Runner {
    fail_on: Mutex<Option<String>>,
    ran: Mutex<Vec<String>>,
}

#[async_trait]
impl Executor for Runner {
    async fn execute(&self, step: &PlannedStep) -> Result<(), String> {
        if self.fail_on.lock().unwrap().as_deref() == Some(step.id.as_str()) {
            return Err(format!("join failed with token {TOKEN}"));
        }
        self.ran.lock().unwrap().push(step.id.clone());
        Ok(())
    }

    fn secrets(&self) -> Vec<String> {
        vec![TOKEN.to_owned(), "hunter2".to_owned()]
    }
}

fn runner(fail_on: Option<&str>) -> Runner {
    Runner {
        fail_on: Mutex::new(fail_on.map(str::to_owned)),
        ran: Mutex::default(),
    }
}

#[tokio::test]
async fn apply_runs_every_step_in_plan_order_and_records_them() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("setup.json");
    let plan = plan(&fleet(), &defaults()).unwrap();
    let run = runner(None);
    let done = apply(&plan, &state, &run).await.unwrap();
    assert_eq!(*run.ran.lock().unwrap(), ids(&plan.steps));
    assert_eq!(done.done, ids(&plan.steps));
    assert!(done.skipped.is_empty());
    assert!(state.exists());
}

#[tokio::test]
async fn a_failure_stops_at_that_step_and_a_retry_resumes_after_the_last_good_one() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("setup.json");
    let plan = plan(&fleet(), &defaults()).unwrap();

    let first = runner(Some("join:mars"));
    let stopped = apply(&plan, &state, &first).await.unwrap_err();
    assert_eq!(stopped.step, "join:mars");
    let before: Vec<String> = first.ran.lock().unwrap().clone();
    assert_eq!(before.last().map(String::as_str), Some("join:higara"));
    assert_eq!(stopped.done, before);

    let second = runner(None);
    let done = apply(&plan, &state, &second).await.unwrap();
    assert_eq!(done.skipped, before);
    assert!(!second
        .ran
        .lock()
        .unwrap()
        .iter()
        .any(|id| before.contains(id)));
    assert_eq!(
        second.ran.lock().unwrap().first().map(String::as_str),
        Some("join:mars")
    );
    assert_eq!(done.done.len(), plan.steps.len());
}

#[tokio::test]
async fn a_plan_for_different_hosts_does_not_inherit_what_the_old_one_finished() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("setup.json");
    apply(&plan(&fleet(), &defaults()).unwrap(), &state, &runner(None))
        .await
        .unwrap();

    let mut hosts = fleet();
    hosts.truncate(2);
    hosts.push(report("jupiter", Arch::Arm64, SwarmRole::Inactive));
    let second = plan(&hosts, &defaults()).unwrap();
    let run = runner(None);
    let done = apply(&second, &state, &run).await.unwrap();
    assert!(done.skipped.is_empty());
    assert_eq!(run.ran.lock().unwrap().len(), second.steps.len());
}

#[tokio::test]
async fn no_secret_reaches_the_failure_or_the_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("setup.json");
    let plan = plan(&fleet(), &defaults()).unwrap();
    let stopped = apply(&plan, &state, &runner(Some("join:mars")))
        .await
        .unwrap_err();
    assert!(!stopped.why.contains(TOKEN), "{}", stopped.why);
    assert!(stopped.why.contains("join failed"));
    let saved = std::fs::read_to_string(&state).unwrap();
    assert!(!saved.contains(TOKEN));
    assert!(!saved.contains("hunter2"));
}

#[test]
fn scrub_removes_listed_secrets_and_anything_shaped_like_a_swarm_token() {
    let text = format!("failed: {TOKEN} and hunter2 and SWMTKN-1-zzzz-yyyy and fine");
    let clean = scrub(&text, &["hunter2".to_owned()]);
    assert!(!clean.contains("hunter2"));
    assert!(!clean.contains("SWMTKN"));
    assert!(clean.contains("fine"));
    assert_eq!(scrub("nothing here", &[]), "nothing here");
    assert_eq!(scrub("keep", &[String::new()]), "keep");
}

#[tokio::test]
async fn an_unreadable_state_file_starts_over_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let state: &Path = &dir.path().join("setup.json");
    std::fs::write(state, "not json").unwrap();
    let run = runner(None);
    let plan = plan(&fleet(), &defaults()).unwrap();
    apply(&plan, state, &run).await.unwrap();
    assert_eq!(run.ran.lock().unwrap().len(), plan.steps.len());
}
