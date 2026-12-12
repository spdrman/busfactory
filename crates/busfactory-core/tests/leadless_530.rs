//! #530: an all-attached workflow needs no lead. With nobody leading, `/workflow run` reaches
//! the workflow tool through a synthetic root (no model, no account), the steps go to the attached
//! session, and the report lands on the session log. These run it on the scheduler and on the chain
//! runner against a scripted attached client, with no provider account behind it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::agent::discover::discover;
use busfactory_core::attach::{Attachments, Dispatch, StepState};
use busfactory_core::attach_pool::Shared;
use busfactory_core::config::Hooks;
use busfactory_core::tools::{LeadlessRun, RunWorkflow};
use busfactory_core::workflow::host::{Schedule, SchedulePort, VendorStep};
use busfactory_core::workflow::{HostError, StepOutcome};
use busfactory_core::{
    AgentDef, AgentName, HookRunner, Limits, Msg, Orchestrator, Redactor, Roster, RunId,
};
use indexmap::IndexMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const ATTACHED: &str = r#"name = "att"
description = "two steps, both on the attached session"

[[step]]
id = "find"
agent = "explore"
runtime = "attached"
prompt = "Find {{input}}."

[[step]]
id = "say"
agent = "explore"
runtime = "attached"
prompt = "Say what you found: {{prev.summary}}"
"#;

const MIXED: &str = r#"name = "att"
description = "one step on the attached session, one on busfactory"

[[step]]
id = "find"
agent = "explore"
runtime = "attached"
prompt = "Find {{input}}."

[[step]]
id = "say"
agent = "explore"
prompt = "Say what was found: {{prev.summary}}"
"#;

fn agents() -> IndexMap<AgentName, AgentDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().agents
}

/// The only account is the fake one, so nothing here could start a model run.
struct Port;

#[async_trait::async_trait]
impl SchedulePort for Port {
    fn agents(&self) -> IndexMap<AgentName, AgentDef> {
        agents()
    }
    fn account(&self, _: &AgentName, _: RunId) -> (String, String) {
        ("fake".into(), "fake".into())
    }
    async fn vendor(&self, _: VendorStep, _: &CancellationToken) -> Result<StepOutcome, HostError> {
        Err(HostError::Failed("no vendor CLI in this test".into()))
    }
}

struct Rig {
    tool: Arc<RunWorkflow>,
    /// Whether the scripted client answers the steps it pulls; a test can flip it.
    answering: Arc<AtomicBool>,
    orch: Arc<Orchestrator>,
    rx: mpsc::Receiver<Msg>,
    prompts: Arc<Mutex<Vec<String>>>,
    session: tokio::task::JoinHandle<Attachments>,
    dir: tempfile::TempDir,
}

/// How the scripted client behaves: it answers every step it pulls, or never answers.
#[derive(Clone, Copy, PartialEq)]
enum Client {
    Answers,
    Silent,
    NotAccepted,
}

/// The session loop in miniature: it owns the registry and plays the one attached client.
fn rig(wf: &str, scheduled: bool, limits: Limits, client: Client) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let wfs = dir.path().join(".busfactory/workflows");
    std::fs::create_dir_all(&wfs).unwrap();
    std::fs::write(wfs.join("att.toml"), wf).unwrap();
    let (tx, rx) = mpsc::channel(64);
    let orch = Orchestrator::new(limits, tx.clone());
    orch.set_roster(Roster::of(agents().values()));
    let hooks = Arc::new(HookRunner::new(
        &Hooks::default(),
        vec![],
        dir.path().to_path_buf(),
        "s".into(),
        None,
        None,
    ));
    let pool = Arc::new(Shared::new(8));
    let mut att = Attachments::new(true, false);
    att.set_pool(pool.clone());
    if client != Client::NotAccepted {
        let now = Instant::now();
        let asked = att
            .request_attach("claude-code", None, &[], (None, None, None), &[], None, now)
            .unwrap();
        att.accept(asked["code"].as_str().unwrap(), now).unwrap();
    }
    let (to, mut from) = mpsc::channel::<Dispatch>(8);
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = prompts.clone();
    let answering = Arc::new(AtomicBool::new(client == Client::Answers));
    let answers = answering.clone();
    let session = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(5));
        loop {
            tokio::select! {
                ask = from.recv() => match ask {
                    Some(ask) => {
                        att.handle(ask, Instant::now());
                    }
                    None => break,
                },
                _ = tick.tick() => {}
            }
            let now = Instant::now();
            att.settle(now);
            if answers.load(Ordering::SeqCst) {
                if let Ok(pulled) = att.next_step("claude-code", now) {
                    if let Some(p) = pulled["step"]["prompt"].as_str() {
                        seen.lock().unwrap().push(p.to_owned());
                        let token = pulled["step"]["token"].as_str().unwrap().to_owned();
                        let said = format!("found it in step {}", seen.lock().unwrap().len());
                        att.step_result("claude-code", &token, "done", &said, now)
                            .unwrap();
                    }
                }
            }
        }
        att.settle(Instant::now());
        att
    });
    let schedule = scheduled.then(|| Schedule {
        root: dir.path().join("runs"),
        grants: Mutex::new(None),
        by: "rom".into(),
        redactor: Redactor::new(),
        port: Arc::new(Port),
    });
    let tool = Arc::new(RunWorkflow::new(
        orch.clone(),
        hooks,
        busfactory_core::workflow::dirs(dir.path(), None),
        Some(to),
        schedule,
        scheduled.then_some(pool),
    ));
    Rig {
        tool,
        answering,
        orch,
        rx,
        prompts,
        session,
        dir,
    }
}

/// What the run said on the session log: the report on success, or the error it ended with.
async fn said(rig: &mut Rig) -> Result<String, String> {
    let m = tokio::time::timeout(Duration::from_secs(20), rig.rx.recv())
        .await
        .expect("the run said nothing")
        .expect("the channel closed");
    match m {
        Msg::Said { text } => Ok(text),
        Msg::IoError { context, error } => Err(format!("{context} {error}")),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn an_all_attached_workflow_runs_on_the_scheduler_with_no_lead_and_no_account() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "the login bug", &cancel);
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("found it in step 2"), "{report}");
    assert!(report.contains("completed"), "{report}");
    assert_eq!(
        *rig.prompts.lock().unwrap(),
        [
            "Find the login bug.",
            "Say what you found: found it in step 1"
        ],
        "both steps went to the attached session, in plan order"
    );
    assert!(rig.orch.lead().is_none(), "no lead was started for it");
    let journaled = std::fs::read_dir(rig.dir.path().join("runs"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(
        journaled, 1,
        "the scheduler journaled the run, so it can resume"
    );
    let Rig { tool, session, .. } = rig;
    drop(tool);
    let att = session.await.unwrap();
    assert!(att.steps().iter().all(|s| s.state == StepState::Done));
}

#[tokio::test]
async fn the_chain_runner_hosts_it_too_when_there_is_no_scheduler() {
    let mut rig = rig(ATTACHED, false, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "x", &cancel);
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("found it in step 2"), "{report}");
}

#[tokio::test]
async fn attached_steps_keep_their_cost_and_turn_cap_exemption() {
    // A cap of no runs at all: a model run could not start, an attached step still does.
    let limits = Limits {
        max_concurrent_runs: 0,
        max_runs_per_session: 0,
        ..Limits::default()
    };
    let mut rig = rig(ATTACHED, true, limits, Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "x", &cancel);
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("completed"), "{report}");
}

#[tokio::test]
async fn a_workflow_with_a_busfactory_step_still_needs_a_lead() {
    let mut rig = rig(MIXED, true, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "x", &cancel);
    let why = said(&mut rig).await.unwrap_err();
    assert!(why.contains("needs a lead"), "{why}");
    assert!(why.contains("nothing was started"), "{why}");
    assert!(
        rig.prompts.lock().unwrap().is_empty(),
        "no step was handed over"
    );
}

#[tokio::test]
async fn it_is_refused_and_nothing_starts_when_no_attachment_was_accepted() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::NotAccepted);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "x", &cancel);
    let why = said(&mut rig).await.unwrap_err();
    assert!(why.contains("no attached session"), "{why}");
    assert!(why.contains("nothing was started"), "{why}");
    assert!(
        !rig.dir.path().join("runs").exists()
            || std::fs::read_dir(rig.dir.path().join("runs"))
                .unwrap()
                .count()
                == 0,
        "no run was journaled"
    );
}

#[tokio::test]
async fn a_cancel_ends_the_run_and_cancels_the_step_the_session_holds() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Silent);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        stop.cancel();
    });
    rig.tool.run_without_lead("att", "x", &cancel);
    let said = said(&mut rig).await;
    assert!(
        said.as_ref().is_err_and(|e| e.contains("cancel"))
            || said.as_ref().is_ok_and(|r| r.contains("cancel")),
        "{said:?}"
    );
    let Rig { tool, session, .. } = rig;
    drop(tool);
    let att = session.await.unwrap();
    assert_eq!(
        att.steps().last().unwrap().state,
        StepState::Cancelled,
        "{:?}",
        att.steps()
    );
}

/// Waits until the run is listed in the state, so a test acts on a run that is really under way.
async fn listed_as(rig: &Rig, run: RunId, state: &str) -> LeadlessRun {
    for _ in 0..400 {
        if let Some(r) = rig.tool.leadless_runs().into_iter().find(|r| r.run == run) {
            if r.state == state {
                return r;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("run {run:?} never became {state}: {:?}", rig.tool.leadless_runs());
}

#[tokio::test]
async fn a_cancel_by_run_id_stops_that_run_and_queues_the_interrupt_for_its_step() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Silent);
    let stop = CancellationToken::new();
    let run = rig.tool.run_without_lead("att", "x", &stop);
    listed_as(&rig, run, "running").await;
    assert!(!rig.tool.cancel_run(RunId::new()), "an id nobody holds is not a run");
    assert!(rig.tool.cancel_run(run));
    let ended = said(&mut rig).await.unwrap();
    assert!(ended.contains("cancelled"), "{ended}");
    let gone = listed_as(&rig, run, "cancelled").await;
    assert!(gone.journal.is_some(), "the journal is kept, so it can be resumed");
    assert!(!rig.tool.cancel_run(run), "a finished run is not live any more");
    let Rig { tool, session, .. } = rig;
    drop(tool);
    let att = session.await.unwrap();
    assert_eq!(att.steps().last().unwrap().state, StepState::Cancelled);
}

#[tokio::test]
async fn a_stopped_run_is_resumed_by_its_journal_id_and_carries_on() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Silent);
    let stop = CancellationToken::new();
    let first = rig.tool.run_without_lead("att", "the login bug", &stop);
    listed_as(&rig, first, "running").await;
    rig.tool.cancel_run(first);
    said(&mut rig).await.unwrap();
    let journal = listed_as(&rig, first, "cancelled").await.journal.unwrap();

    rig.answering.store(true, Ordering::SeqCst);
    let second = rig.tool.resume_without_lead(journal, &stop).unwrap();
    assert_ne!(first, second, "a resume is a new handle on the same journal");
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("completed"), "{report}");
    let done = listed_as(&rig, second, "completed").await;
    assert_eq!(done.journal, Some(journal));
    assert_eq!(done.workflow, "att");
    assert!(
        rig.tool.resume_without_lead(uuid::Uuid::now_v7(), &stop).is_err(),
        "a journal that is not there is refused"
    );
}

#[tokio::test]
async fn the_status_lists_the_runs_oldest_first_with_where_each_one_is() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let stop = CancellationToken::new();
    assert!(rig.tool.leadless_runs().is_empty());
    let one = rig.tool.run_without_lead("att", "a", &stop);
    said(&mut rig).await.unwrap();
    let done = listed_as(&rig, one, "completed").await;
    assert_eq!(done.workflow, "att");
    assert!(done.journal.is_some());
    let two = rig.tool.run_without_lead("nothing-by-this-name", "b", &stop);
    said(&mut rig).await.unwrap_err();
    let runs = rig.tool.leadless_runs();
    assert_eq!(runs.iter().map(|r| r.run).collect::<Vec<_>>(), [one, two]);
    assert_eq!(runs[1].state, "failed");
    assert_eq!(runs[1].journal, None);
}
