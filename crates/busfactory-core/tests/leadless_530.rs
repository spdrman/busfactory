//! #530: an all-attached workflow needs no lead. With nobody leading, `/workflow run` reaches
//! the workflow tool through a synthetic root (no model, no account), the steps go to the attached
//! session, and the report lands on the session log. These run it on the scheduler and on the chain
//! runner against a scripted attached client, with no provider account behind it.

use std::sync::atomic::{AtomicUsize, Ordering};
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
    /// How many steps the session has been asked to hold.
    asked: Arc<AtomicUsize>,
    /// How many of those the session has seen cancelled.
    cancelled: Arc<AtomicUsize>,
    states: Arc<Mutex<String>>,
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
    /// Pulls the step it is handed and never answers it.
    Holds,
}

/// The session loop in miniature: it owns the registry and plays the one attached client.
fn rig(wf: &str, scheduled: bool, limits: Limits, client: Client) -> Rig {
    rig_in(tempfile::tempdir().unwrap(), wf, scheduled, limits, client)
}

/// The same, in a project directory that already exists (a second session on the same journals).
fn rig_in(
    dir: tempfile::TempDir,
    wf: &str,
    scheduled: bool,
    limits: Limits,
    client: Client,
) -> Rig {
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
            .request_attach(
                "claude-code",
                None,
                &[],
                (None, None, None, None),
                &[],
                None,
                now,
            )
            .unwrap();
        att.accept(asked["code"].as_str().unwrap(), now).unwrap();
    }
    let (to, mut from) = mpsc::channel::<Dispatch>(8);
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = prompts.clone();
    let answers = client == Client::Answers;
    let holds = client == Client::Holds;
    let mut held_one = false;
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    let cancelled = Arc::new(AtomicUsize::new(0));
    let stopped = cancelled.clone();
    let states: Arc<Mutex<String>> = Arc::default();
    let said_states = states.clone();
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
            *said_states.lock().unwrap() = format!(
                "{:?}",
                att.steps().iter().map(|s| s.state).collect::<Vec<_>>()
            );
            counted.store(att.steps().len(), Ordering::SeqCst);
            stopped.store(
                att.steps()
                    .iter()
                    .filter(|s| s.state == StepState::Cancelled)
                    .count(),
                Ordering::SeqCst,
            );
            if (answers || holds) && !held_one {
                if let Ok(pulled) = att.next_step("claude-code", now) {
                    if let Some(p) = pulled["step"]["prompt"].as_str() {
                        seen.lock().unwrap().push(p.to_owned());
                        let token = pulled["step"]["token"].as_str().unwrap().to_owned();
                        if holds {
                            held_one = true;
                            continue;
                        }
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
        asked,
        cancelled,
        states,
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
    panic!(
        "run {run:?} never became {state}: {:?}",
        rig.tool.leadless_runs()
    );
}

#[tokio::test]
async fn a_cancel_by_run_id_stops_that_run_and_queues_the_interrupt_for_its_step() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Holds);
    let stop = CancellationToken::new();
    let run = rig.tool.run_without_lead("att", "x", &stop);
    listed_as(&rig, run, "running").await;
    pulled(&rig).await;
    assert!(
        !rig.tool.cancel_run(RunId::new()),
        "an id nobody holds is not a run"
    );
    assert!(rig.tool.cancel_run(run));
    let ended = said(&mut rig).await.unwrap();
    assert!(ended.contains("cancelled"), "{ended}");
    let gone = listed_as(&rig, run, "cancelled").await;
    assert!(
        gone.journal.is_some(),
        "the journal is kept, so it can be resumed"
    );
    assert!(
        !rig.tool.cancel_run(run),
        "a finished run is not live any more"
    );
    interrupted(&rig).await;
}

#[tokio::test]
async fn a_run_whose_session_went_down_is_resumed_by_its_journal_id_and_carries_on() {
    // The first session dies with its step in flight: its runtime is dropped, so the journal is left
    // as it was.
    let dir = std::thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = rt.block_on(async {
            let rig = rig(ATTACHED, true, Limits::default(), Client::Silent);
            let stop = CancellationToken::new();
            let run = rig.tool.run_without_lead("att", "the login bug", &stop);
            listed_as(&rig, run, "running").await;
            held(&rig).await;
            rig.dir
        });
        drop(rt);
        dir
    })
    .join()
    .unwrap();
    let journal: uuid::Uuid = std::fs::read_dir(dir.path().join("runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .parse()
        .unwrap();

    let mut rig = rig_in(dir, ATTACHED, true, Limits::default(), Client::Answers);
    let stop = CancellationToken::new();
    let run = rig
        .tool
        .resume_without_lead(journal, &[("find".into(), false)], &stop)
        .unwrap();
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("completed"), "{report}");
    let done = listed_as(&rig, run, "completed").await;
    assert_eq!(
        done.journal,
        Some(journal),
        "it carried on the same journal"
    );
    assert_eq!(done.workflow, "att");
    assert_eq!(
        rig.prompts.lock().unwrap().len(),
        2,
        "the step that was in flight ran again (it did not apply) and the next one followed"
    );
    assert!(
        rig.tool
            .resume_without_lead(uuid::Uuid::now_v7(), &[], &stop)
            .is_err(),
        "a journal that is not there is refused"
    );
}

#[tokio::test]
async fn a_cancelled_run_is_not_carried_on() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Silent);
    let stop = CancellationToken::new();
    let run = rig.tool.run_without_lead("att", "x", &stop);
    listed_as(&rig, run, "running").await;
    held(&rig).await;
    rig.tool.cancel_run(run);
    said(&mut rig).await.unwrap();
    let journal = listed_as(&rig, run, "cancelled").await.journal.unwrap();
    let why = rig
        .tool
        .resume_without_lead(journal, &[], &stop)
        .unwrap_err();
    assert!(why.contains("cancelled"), "{why}");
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
    let two = rig
        .tool
        .run_without_lead("nothing-by-this-name", "b", &stop);
    said(&mut rig).await.unwrap_err();
    let runs = rig.tool.leadless_runs();
    assert_eq!(runs.iter().map(|r| r.run).collect::<Vec<_>>(), [one, two]);
    assert_eq!(runs[1].state, "failed");
    assert_eq!(runs[1].journal, None);
}

/// Waits until the session holds a step, so a cancel has one to interrupt.
async fn held(rig: &Rig) {
    for _ in 0..400 {
        if rig.asked.load(Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the session was never asked for a step");
}

/// Waits until the session has cancelled the step, so a resume does not find it still in flight.
async fn interrupted(rig: &Rig) {
    for _ in 0..400 {
        if rig.cancelled.load(Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the session never cancelled the step: {} asked {} prompts {:?}",
        rig.states.lock().unwrap(),
        rig.asked.load(Ordering::SeqCst),
        rig.prompts.lock().unwrap()
    );
}

/// Waits until the client has pulled its step, so a cancel finds it in flight.
async fn pulled(rig: &Rig) {
    for _ in 0..400 {
        if !rig.prompts.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the client never pulled the step");
}

/// A session that went down with its step in flight, in `dir`; the journal it left behind.
fn went_down(dir: tempfile::TempDir) -> (tempfile::TempDir, uuid::Uuid) {
    let before: Vec<_> = std::fs::read_dir(dir.path().join("runs"))
        .map(|d| d.map(|e| e.unwrap().file_name()).collect())
        .unwrap_or_default();
    let dir = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = rt.block_on(async {
            let rig = rig_in(dir, ATTACHED, true, Limits::default(), Client::Silent);
            let stop = CancellationToken::new();
            let run = rig.tool.run_without_lead("att", "the login bug", &stop);
            listed_as(&rig, run, "running").await;
            held(&rig).await;
            rig.dir
        });
        drop(rt);
        dir
    })
    .join()
    .unwrap();
    let journal = std::fs::read_dir(dir.path().join("runs"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .find(|n| !before.contains(n))
        .unwrap()
        .to_string_lossy()
        .parse()
        .unwrap();
    (dir, journal)
}

#[tokio::test]
async fn j538_a_plain_start_leaves_a_resume_grant_for_its_own_journal_alone() {
    let (dir, journal) = std::thread::spawn(|| went_down(tempfile::tempdir().unwrap()))
        .join()
        .unwrap();
    let mut rig = rig_in(dir, ATTACHED, true, Limits::default(), Client::Answers);
    let stop = CancellationToken::new();
    // A plain start goes first and so reaches the scheduler first; the resume grant is in place
    // before either one has run.
    let plain = rig.tool.run_without_lead("att", "a fresh task", &stop);
    let resumed = rig
        .tool
        .resume_without_lead(journal, &[("find".into(), false)], &stop)
        .unwrap();
    said(&mut rig).await.unwrap();
    said(&mut rig).await.unwrap();
    let plain = listed_as(&rig, plain, "completed").await;
    let resumed = listed_as(&rig, resumed, "completed").await;
    assert_ne!(
        plain.journal,
        Some(journal),
        "the plain start took the resume grant and carried on a journal it was never asked to"
    );
    assert_eq!(
        resumed.journal,
        Some(journal),
        "the resume still carried on its own journal"
    );
}

#[tokio::test]
async fn j538_two_resumes_at_once_each_carry_on_their_own_journal() {
    let (dir, first) = std::thread::spawn(|| went_down(tempfile::tempdir().unwrap()))
        .join()
        .unwrap();
    let (dir, second) = std::thread::spawn(move || went_down(dir)).join().unwrap();
    let mut rig = rig_in(dir, ATTACHED, true, Limits::default(), Client::Answers);
    let stop = CancellationToken::new();
    let a = rig
        .tool
        .resume_without_lead(first, &[("find".into(), false)], &stop)
        .unwrap();
    let b = rig
        .tool
        .resume_without_lead(second, &[("find".into(), false)], &stop)
        .unwrap();
    said(&mut rig).await.unwrap();
    said(&mut rig).await.unwrap();
    assert_eq!(listed_as(&rig, a, "completed").await.journal, Some(first));
    assert_eq!(listed_as(&rig, b, "completed").await.journal, Some(second));
}
