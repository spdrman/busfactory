//! #427: `workflow run`'s host. The scheduler decides, the journal records, the host runs what it is
//! told and stops where a person is needed. Steps and the vendor CLI are stand-ins here.

use std::path::Path;
use std::sync::{Arc, Mutex};

use busfactory_core::agent::discover::discover;
use busfactory_core::workflow::host::{
    run, saved, Grants, Schedule, SchedulePort, Scheduled, VendorStep,
};
use busfactory_core::workflow::sched::RunState;
use busfactory_core::workflow::{
    Ending, GateCall, GateVerdict, HostError, StepHost, StepOutcome, Workflow,
};
use busfactory_core::{AgentDef, AgentName, Redactor, RunId, RunStatus};
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// What ran, as (who, prompt). `fail` is how many gate calls block.
#[derive(Default)]
struct World {
    ran: Mutex<Vec<(String, String)>>,
    fail: Mutex<u32>,
}

impl World {
    fn done(&self, who: &str, prompt: String) -> StepOutcome {
        let mut ran = self.ran.lock().unwrap();
        ran.push((who.to_owned(), prompt.clone()));
        let mut summary = format!("{{\"from\": \"{who}\", \"n\": {}}}", ran.len());
        // A step told to echo or to fail says what it was given, the way a model might.
        let status = if prompt.starts_with("fail ") {
            summary = prompt;
            RunStatus::Failed
        } else {
            if prompt.starts_with("echo ") {
                summary = prompt;
            }
            RunStatus::Completed
        };
        StepOutcome {
            status,
            wrapped: summary.clone(),
            summary,
            error: None,
        }
    }

    fn who(&self) -> Vec<String> {
        self.ran
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.0.clone())
            .collect()
    }
}

#[async_trait::async_trait]
impl StepHost for World {
    async fn run(
        &self,
        agent: &AgentName,
        _model: Option<&str>,
        prompt: String,
    ) -> Result<StepOutcome, HostError> {
        Ok(self.done(agent.as_str(), prompt))
    }

    async fn gate(&self, _: &str, _: &GateCall<'_>) -> Result<GateVerdict, HostError> {
        let mut left = self.fail.lock().unwrap();
        if *left == 0 {
            return Ok(GateVerdict::Pass);
        }
        *left -= 1;
        Ok(GateVerdict::Block("not yet".into()))
    }
}

struct Port(Arc<World>);

fn agents() -> IndexMap<AgentName, AgentDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().agents
}

#[async_trait::async_trait]
impl SchedulePort for Port {
    fn agents(&self) -> IndexMap<AgentName, AgentDef> {
        agents()
    }

    /// `search` runs under another provider than everyone else.
    fn account(&self, agent: &AgentName, _: RunId) -> (String, String) {
        if agent.as_str() == "search" {
            ("openai".into(), "other".into())
        } else {
            ("anthropic".into(), "main".into())
        }
    }

    async fn vendor(
        &self,
        step: VendorStep,
        _: &CancellationToken,
    ) -> Result<StepOutcome, HostError> {
        Ok(self.0.done(step.runtime.as_str(), step.prompt))
    }
}

fn schedule(root: &Path, world: &Arc<World>) -> Schedule {
    Schedule {
        root: root.to_owned(),
        grants: Mutex::new(Some(Grants {
            workflow: "t".into(),
            ..Grants::default()
        })),
        by: "rom".into(),
        redactor: Redactor::new(),
        port: Arc::new(Port(world.clone())),
    }
}

/// A person's yes on the command line, and the run it is for.
fn granting(root: &Path, world: &Arc<World>, resume: Option<Uuid>, approve: &str) -> Schedule {
    let mut s = schedule(root, world);
    s.grants = Mutex::new(Some(Grants {
        workflow: "t".into(),
        approve: vec![approve.into()],
        resume,
        ..Grants::default()
    }));
    s
}

async fn drive(text: &str, schedule: &Schedule, world: &World) -> Result<Scheduled, String> {
    let wf = Workflow::parse("t", text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    run(
        &wf,
        text,
        "the task",
        schedule,
        world,
        RunId::new(),
        &CancellationToken::new(),
        schedule.take(&wf.name, true),
    )
    .await
}

fn stopped(done: &Scheduled) -> &str {
    match &done.report.ending {
        Ending::Stopped { reason, .. } => reason,
        other => panic!("not stopped: {other:?}"),
    }
}

const RETRY: &str = r#"
[[step]]
agent = "explore"
prompt = "look at {{input}}"

[[step]]
agent = "general"
prompt = "do: {{prev.summary}}"
gate = "check"
on_fail = "retry:1"
"#;

#[tokio::test]
async fn a_chain_runs_through_the_journal_and_keeps_its_retry_over_a_step_with_a_shell() {
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    *world.fail.lock().unwrap() = 1;
    let done = drive(RETRY, &schedule(root.path(), &world), &world)
        .await
        .unwrap();
    assert_eq!(done.state, RunState::Completed, "{:?}", done.report);
    assert_eq!(world.who(), ["explore", "general", "explore", "general"]);
    let ran = world.ran.lock().unwrap();
    assert_eq!(ran[0].1, "look at the task");
    assert!(ran[2]
        .1
        .contains("The previous attempt did not pass: gate blocked: not yet"));
    assert!(
        ran[3].1.contains("do: {\"from\": \"explore\", \"n\": 3}"),
        "{}",
        ran[3].1
    );
    // Pinned plan, journal and input are on disk under the run id.
    let dir = root.path().join(done.run_id.to_string());
    assert!(dir.join("plan.json").is_file());
    assert!(std::fs::read_dir(&dir).unwrap().any(|e| e
        .unwrap()
        .path()
        .extension()
        .is_some_and(|x| x == "jsonl")));
    assert_eq!(
        saved(root.path(), done.run_id).unwrap(),
        ("t".into(), "the task".into())
    );
}

#[tokio::test]
async fn a_gate_that_keeps_blocking_stops_after_its_retries() {
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    *world.fail.lock().unwrap() = 9;
    let done = drive(RETRY, &schedule(root.path(), &world), &world)
        .await
        .unwrap();
    assert_eq!(done.state, RunState::Failed);
    assert_eq!(world.who().len(), 4);
    assert_eq!(stopped(&done), "gate blocked: not yet");
}

/// Two steps of one agent get keys with a `#` (`general#2`), which the chain's own edges name.
#[tokio::test]
async fn a_chain_with_the_same_agent_twice_runs_every_step_and_retries_it() {
    let text = "[[step]]\nagent = \"general\"\nprompt = \"fix {{input}}\"\n\n\
                [[step]]\nagent = \"general\"\nprompt = \"verify\"\ngate = \"check\"\non_fail = \"retry:1\"\n";
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    *world.fail.lock().unwrap() = 1;
    let done = drive(text, &schedule(root.path(), &world), &world)
        .await
        .unwrap();
    assert_eq!(done.state, RunState::Completed, "{:?}", done.report);
    assert_eq!(world.who().len(), 4);
}

/// The amendment to #288's rule (D-427): a declared retry reruns over a step with side effects,
/// and every approval in the steps it reruns is asked again.
#[tokio::test]
async fn a_chains_own_retry_asks_again_for_the_approvals_in_the_steps_it_reruns() {
    let text = format!("{RETRY}\n[approvals]\nrequired_for = [\"shell\"]\n");
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    *world.fail.lock().unwrap() = 1;
    let first = drive(
        &text,
        &granting(root.path(), &world, None, "general"),
        &world,
    )
    .await
    .unwrap();
    assert_eq!(first.state, RunState::WaitingApproval, "{:?}", first.report);
    assert_eq!(world.who(), ["explore", "general", "explore"]);
    assert!(
        stopped(&first).contains("approval:shell"),
        "{}",
        stopped(&first)
    );
}

const HELD: &str = r#"
[[step]]
id = "a"
agent = "explore"
prompt = "look at {{input}}"

[[step]]
id = "b"
agent = "general"
prompt = "build {{prev.summary}}"

[[route]]
from = "a"
to = "b"

[approvals]
required_for = ["shell"]
"#;

#[tokio::test]
async fn an_approval_stops_the_run_until_a_person_resumes_it_with_a_yes() {
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let first = drive(HELD, &schedule(root.path(), &world), &world)
        .await
        .unwrap();
    assert_eq!(first.state, RunState::WaitingApproval);
    assert_eq!(world.who(), ["explore"], "the held step did not start");
    let why = stopped(&first);
    assert!(why.contains("approval:shell"), "{why}");
    assert!(
        why.contains(&format!(
            "busfactory workflow resume {} --approve b",
            first.run_id
        )),
        "{why}"
    );

    let again = granting(root.path(), &world, Some(first.run_id), "b");
    let done = drive(HELD, &again, &world).await.unwrap();
    assert_eq!(done.state, RunState::Completed, "{:?}", done.report);
    assert_eq!(done.run_id, first.run_id);
    assert_eq!(
        world.who(),
        ["explore", "general"],
        "the finished step did not run again"
    );
    assert!(world.ran.lock().unwrap()[1]
        .1
        .contains("build {\"from\": \"explore\""));
}

#[tokio::test]
async fn a_resume_of_a_changed_workflow_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let first = drive(HELD, &schedule(root.path(), &world), &world)
        .await
        .unwrap();
    let again = granting(root.path(), &world, Some(first.run_id), "b");
    let changed = HELD.replace("build ", "break ");
    let why = drive(&changed, &again, &world).await.unwrap_err();
    assert!(why.contains("changed since it was planned"), "{why}");
    assert_eq!(world.who(), ["explore"]);
}

const CROSS: &str = r#"
[[step]]
agent = "explore"
prompt = "look at {{input}}"

[[step]]
agent = "search"
prompt = "check {{prev.summary}}"
"#;

#[tokio::test]
async fn data_that_moves_to_another_provider_waits_for_consent_and_is_recorded() {
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let first = drive(CROSS, &schedule(root.path(), &world), &world)
        .await
        .unwrap();
    assert_eq!(first.state, RunState::WaitingApproval);
    assert_eq!(world.who(), ["explore"]);
    let why = stopped(&first);
    assert!(why.contains("handoff:explore->search"), "{why}");
    assert!(
        why.contains("move from step explore"),
        "the preview is shown: {why}"
    );

    let again = granting(root.path(), &world, Some(first.run_id), "search");
    let done = drive(CROSS, &again, &world).await.unwrap();
    assert_eq!(done.state, RunState::Completed, "{:?}", done.report);
    let dir = root.path().join(done.run_id.to_string());
    let record = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("handoff-")
        })
        .expect("a consent record");
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(record).unwrap()).unwrap();
    assert_eq!(record["consent"]["state"], "granted");
    assert_eq!(record["consent"]["by"], "rom");
    assert_eq!(record["transfer"]["context"]["to"]["provider"], "openai");
}

#[tokio::test]
async fn a_vendor_step_goes_to_the_extension_host_after_consent() {
    let text = "[[step]]\nid = \"a\"\nagent = \"explore\"\nprompt = \"look\"\n\n\
                [[step]]\nid = \"v\"\nagent = \"explore\"\nruntime = \"cli.codex\"\nprompt = \"review {{prev.summary}}\"\n";
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let s = granting(root.path(), &world, None, "v");
    let done = drive(text, &s, &world).await.unwrap();
    assert_eq!(done.state, RunState::Completed, "{:?}", done.report);
    assert_eq!(world.who(), ["explore", "cli.codex"]);
}

#[tokio::test]
async fn a_route_that_is_not_taken_skips_its_step() {
    let text = "[[step]]\nid = \"a\"\nagent = \"explore\"\nprompt = \"look\"\n\n\
                [[step]]\nid = \"b\"\nagent = \"explore\"\nprompt = \"only on failure\"\n\n\
                [[route]]\nfrom = \"a\"\nto = \"b\"\nwhen = \"a.failed\"\n";
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let done = drive(text, &schedule(root.path(), &world), &world)
        .await
        .unwrap();
    assert_eq!(done.state, RunState::Completed);
    assert_eq!(world.who(), ["explore"]);
}

#[tokio::test]
async fn what_has_no_host_starts_nothing() {
    let text = "[[step]]\nagent = \"explore\"\nruntime = \"openrouter\"\nprompt = \"look\"\n";
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let why = drive(text, &schedule(root.path(), &world), &world)
        .await
        .unwrap_err();
    assert!(
        why.contains("openrouter") && why.contains("nothing was started"),
        "{why}"
    );
    assert!(world.who().is_empty());
    assert!(saved(root.path(), Uuid::now_v7()).is_err());
}

#[tokio::test]
async fn a_run_nobody_named_on_the_command_line_gets_no_approval_and_no_vendor_cli() {
    let text =
        "[[step]]\nid = \"v\"\nagent = \"explore\"\nruntime = \"cli.codex\"\nprompt = \"review\"\n";
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let mut s = schedule(root.path(), &world);
    s.grants = Mutex::new(None);
    let done = drive(text, &s, &world).await.unwrap();
    assert!(
        stopped(&done).contains("busfactory workflow run"),
        "{}",
        stopped(&done)
    );
    assert!(world.who().is_empty());
    // The grants are used up by the first run of the named workflow.
    let s = granting(root.path(), &world, None, "b");
    let first = drive(HELD, &s, &world).await.unwrap();
    assert_eq!(first.state, RunState::Completed);
    let second = drive(HELD, &s, &world).await.unwrap();
    assert_eq!(second.state, RunState::WaitingApproval);
}

#[tokio::test]
async fn a_key_in_the_task_or_in_a_step_is_not_written_into_the_run_directory() {
    const KEY: &str = "sk-ant-api03-Zq8wLm2Xv5Rt7Yb1Nc4Hd6Gf9Jk3P";
    const TEXT: &str = r#"
[[step]]
agent = "explore"
prompt = "echo {{input}}"

[[step]]
agent = "general"
prompt = "fail {{input}}"
"#;
    let root = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let wf = Workflow::parse("t", TEXT).unwrap();
    let done = run(
        &wf,
        TEXT,
        &format!("use {KEY}"),
        &schedule(root.path(), &world),
        &*world,
        RunId::new(),
        &CancellationToken::new(),
        Grants::default(),
    )
    .await
    .unwrap();
    // The steps still get what the person typed.
    assert!(world.ran.lock().unwrap()[0].1.contains(KEY));
    let mut leaked = Vec::new();
    for file in std::fs::read_dir(root.path().join(done.run_id.to_string())).unwrap() {
        let path = file.unwrap().path();
        if String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains(KEY) {
            leaked.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    leaked.sort();
    assert!(leaked.is_empty(), "the key is on disk in {leaked:?}");
}
