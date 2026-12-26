//! #530: an all-attached route needs no lead. With nobody leading, `/route run` reaches
//! the route tool through a synthetic root (no model, no account), the stops go to the attached
//! session, and the report lands on the session log. These run it on the route scheduler and on the chain
//! runner against a scripted attached client, with no provider account behind it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::attach::{Attachments, Dispatch, StopState};
use busfactory_core::attach_pool::Shared;
use busfactory_core::config::Hooks;
use busfactory_core::driver::discover::discover;
use busfactory_core::route::host::{RoutePort, RouteSchedule, VendorStop};
use busfactory_core::route::{HostError, StopOutcome};
use busfactory_core::tools::{LeadlessJourney, RunRoute};
use busfactory_core::{
    DriverDef, DriverName, HookRunner, Limits, Msg, Orchestrator, Redactor, Roster, ShiftId,
};
use indexmap::IndexMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const ATTACHED: &str = r#"name = "att"
description = "two stops, both on the attached session"

[[stop]]
id = "find"
driver = "explore"
runtime = "attached"
prompt = "Find {{input}}."

[[stop]]
id = "say"
driver = "explore"
runtime = "attached"
prompt = "Say what you found: {{prev.summary}}"
"#;

const MIXED: &str = r#"name = "att"
description = "one stop on the attached session, one on busfactory"

[[stop]]
id = "find"
driver = "explore"
runtime = "attached"
prompt = "Find {{input}}."

[[stop]]
id = "say"
driver = "explore"
prompt = "Say what was found: {{prev.summary}}"
"#;

fn drivers() -> IndexMap<DriverName, DriverDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().drivers
}

/// The only account is the fake one, so nothing here could start a model journey.
struct Port;

#[async_trait::async_trait]
impl RoutePort for Port {
    fn drivers(&self) -> IndexMap<DriverName, DriverDef> {
        drivers()
    }
    fn account(&self, _: &DriverName, _: ShiftId) -> (String, String) {
        ("fake".into(), "fake".into())
    }
    async fn vendor(&self, _: VendorStop, _: &CancellationToken) -> Result<StopOutcome, HostError> {
        Err(HostError::Failed("no vendor CLI in this test".into()))
    }
}

struct Rig {
    tool: Arc<RunRoute>,
    /// How many stops the session has been asked to hold.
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

/// How the scripted client behaves: it answers every stop it pulls, or never answers.
#[derive(Clone, Copy, PartialEq)]
enum Client {
    Answers,
    Silent,
    NotAccepted,
    /// Pulls the stop it is handed and never answers it.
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
    let wfs = dir.path().join(".busfactory/routes");
    std::fs::create_dir_all(&wfs).unwrap();
    std::fs::write(wfs.join("att.toml"), wf).unwrap();
    let (tx, rx) = mpsc::channel(64);
    let orch = Orchestrator::new(limits, tx.clone());
    orch.set_roster(Roster::of(drivers().values()));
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
                att.stops().iter().map(|s| s.state).collect::<Vec<_>>()
            );
            counted.store(att.stops().len(), Ordering::SeqCst);
            stopped.store(
                att.stops()
                    .iter()
                    .filter(|s| s.state == StopState::Cancelled)
                    .count(),
                Ordering::SeqCst,
            );
            if (answers || holds) && !held_one {
                if let Ok(pulled) = att.next_stop("claude-code", now) {
                    if let Some(p) = pulled["stop"]["prompt"].as_str() {
                        seen.lock().unwrap().push(p.to_owned());
                        let token = pulled["stop"]["token"].as_str().unwrap().to_owned();
                        if holds {
                            held_one = true;
                            continue;
                        }
                        let said = format!("found it in stop {}", seen.lock().unwrap().len());
                        att.stop_result("claude-code", &token, "done", &said, now)
                            .unwrap();
                    }
                }
            }
        }
        att.settle(Instant::now());
        att
    });
    let schedule = scheduled.then(|| RouteSchedule {
        root: dir.path().join("runs"),
        grants: Mutex::new(None),
        by: "rom".into(),
        redactor: Redactor::new(),
        port: Arc::new(Port),
    });
    let tool = Arc::new(RunRoute::new(
        orch.clone(),
        hooks,
        busfactory_core::route::dirs(dir.path(), None),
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

/// What the journey said on the session log: the report on success, or the error it ended with.
async fn said(rig: &mut Rig) -> Result<String, String> {
    let m = tokio::time::timeout(Duration::from_secs(20), rig.rx.recv())
        .await
        .expect("the journey said nothing")
        .expect("the channel closed");
    match m {
        Msg::Said { text } => Ok(text),
        Msg::IoError { context, error } => Err(format!("{context} {error}")),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn an_all_attached_route_runs_on_the_route_scheduler_with_no_lead_and_no_account() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "the login bug", &cancel);
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("found it in stop 2"), "{report}");
    assert!(report.contains("completed"), "{report}");
    assert_eq!(
        *rig.prompts.lock().unwrap(),
        [
            "Find the login bug.",
            "Say what you found: found it in stop 1"
        ],
        "both stops went to the attached session, in plan order"
    );
    assert!(rig.orch.lead().is_none(), "no lead was started for it");
    let journaled = std::fs::read_dir(rig.dir.path().join("runs"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(
        journaled, 1,
        "the route_scheduler journaled the journey, so it can resume"
    );
    let Rig { tool, session, .. } = rig;
    drop(tool);
    let att = session.await.unwrap();
    assert!(att.stops().iter().all(|s| s.state == StopState::Done));
}

#[tokio::test]
async fn the_chain_runner_hosts_it_too_when_there_is_no_route_scheduler() {
    let mut rig = rig(ATTACHED, false, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "x", &cancel);
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("found it in stop 2"), "{report}");
}

#[tokio::test]
async fn attached_stops_keep_their_cost_and_turn_cap_exemption() {
    // A cap of no shifts at all: a model shift could not start, an attached stop still does.
    let limits = Limits {
        max_concurrent_shifts: 0,
        max_shifts_per_session: 0,
        ..Limits::default()
    };
    let mut rig = rig(ATTACHED, true, limits, Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "x", &cancel);
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("completed"), "{report}");
}

#[tokio::test]
async fn a_route_with_a_busfactory_stop_still_needs_a_lead() {
    let mut rig = rig(MIXED, true, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool.run_without_lead("att", "x", &cancel);
    let why = said(&mut rig).await.unwrap_err();
    assert!(why.contains("needs a lead"), "{why}");
    assert!(why.contains("nothing was started"), "{why}");
    assert!(
        rig.prompts.lock().unwrap().is_empty(),
        "no stop was handed over"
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
        "no journey was journaled"
    );
}

#[tokio::test]
async fn a_cancel_ends_the_journey_and_cancels_the_stop_the_session_holds() {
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
        att.stops().last().unwrap().state,
        StopState::Cancelled,
        "{:?}",
        att.stops()
    );
}

/// Waits until the journey is listed in the state, so a test acts on a journey that is really under way.
async fn listed_as(rig: &Rig, journey: ShiftId, state: &str) -> LeadlessJourney {
    for _ in 0..400 {
        if let Some(r) = rig
            .tool
            .leadless_journeys()
            .into_iter()
            .find(|r| r.journey == journey)
        {
            if r.state == state {
                return r;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "journey {journey:?} never became {state}: {:?}",
        rig.tool.leadless_journeys()
    );
}

#[tokio::test]
async fn a_cancel_by_journey_id_stops_that_journey_and_queues_the_interrupt_for_its_stop() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Holds);
    let stop = CancellationToken::new();
    let journey = rig.tool.run_without_lead("att", "x", &stop);
    listed_as(&rig, journey, "running").await;
    pulled(&rig).await;
    assert!(
        !rig.tool.cancel_journey(ShiftId::new()),
        "an id nobody holds is not a shift"
    );
    assert!(rig.tool.cancel_journey(journey));
    let ended = said(&mut rig).await.unwrap();
    assert!(ended.contains("cancelled"), "{ended}");
    let gone = listed_as(&rig, journey, "cancelled").await;
    assert!(
        gone.journal.is_some(),
        "the journal is kept, so it can be resumed"
    );
    assert!(
        !rig.tool.cancel_journey(journey),
        "a finished shift is not live any more"
    );
    interrupted(&rig).await;
}

#[tokio::test]
async fn a_journey_whose_session_went_down_is_resumed_by_its_journal_id_and_carries_on() {
    // The first session dies with its stop in flight: its runtime is dropped, so the journal is left
    // as it was.
    let dir = std::thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = rt.block_on(async {
            let rig = rig(ATTACHED, true, Limits::default(), Client::Silent);
            let stop = CancellationToken::new();
            let journey = rig.tool.run_without_lead("att", "the login bug", &stop);
            listed_as(&rig, journey, "running").await;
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
    let journey = rig
        .tool
        .resume_without_lead(journal, &[("find".into(), false)], &stop, None)
        .unwrap();
    let report = said(&mut rig).await.unwrap();
    assert!(report.contains("completed"), "{report}");
    let done = listed_as(&rig, journey, "completed").await;
    assert_eq!(
        done.journal,
        Some(journal),
        "it carried on the same journal"
    );
    assert_eq!(done.route, "att");
    assert_eq!(
        rig.prompts.lock().unwrap().len(),
        2,
        "the stop that was in flight ran again (it did not apply) and the next one followed"
    );
    assert!(
        rig.tool
            .resume_without_lead(uuid::Uuid::now_v7(), &[], &stop, None)
            .is_err(),
        "a journal that is not there is refused"
    );
}

#[tokio::test]
async fn a_cancelled_journey_is_not_carried_on() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Silent);
    let stop = CancellationToken::new();
    let journey = rig.tool.run_without_lead("att", "x", &stop);
    listed_as(&rig, journey, "running").await;
    held(&rig).await;
    rig.tool.cancel_journey(journey);
    said(&mut rig).await.unwrap();
    let journal = listed_as(&rig, journey, "cancelled").await.journal.unwrap();
    let why = rig
        .tool
        .resume_without_lead(journal, &[], &stop, None)
        .unwrap_err();
    assert!(why.contains("cancelled"), "{why}");
}

#[tokio::test]
async fn the_status_lists_the_journeys_oldest_first_with_where_each_one_is() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let stop = CancellationToken::new();
    assert!(rig.tool.leadless_journeys().is_empty());
    let one = rig.tool.run_without_lead("att", "a", &stop);
    said(&mut rig).await.unwrap();
    let done = listed_as(&rig, one, "completed").await;
    assert_eq!(done.route, "att");
    assert!(done.journal.is_some());
    let two = rig
        .tool
        .run_without_lead("nothing-by-this-name", "b", &stop);
    said(&mut rig).await.unwrap_err();
    let journeys = rig.tool.leadless_journeys();
    assert_eq!(
        journeys.iter().map(|r| r.journey).collect::<Vec<_>>(),
        [one, two]
    );
    assert_eq!(journeys[1].state, "failed");
    assert_eq!(journeys[1].journal, None);
}

/// Waits until the session holds a stop, so a cancel has one to interrupt.
async fn held(rig: &Rig) {
    for _ in 0..400 {
        if rig.asked.load(Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the session was never asked for a stop");
}

/// Waits until the session has cancelled the stop, so a resume does not find it still in flight.
async fn interrupted(rig: &Rig) {
    for _ in 0..400 {
        if rig.cancelled.load(Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the session never cancelled the stop: {} asked {} prompts {:?}",
        rig.states.lock().unwrap(),
        rig.asked.load(Ordering::SeqCst),
        rig.prompts.lock().unwrap()
    );
}

/// Waits until the client has pulled its stop, so a cancel finds it in flight.
async fn pulled(rig: &Rig) {
    for _ in 0..400 {
        if !rig.prompts.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the client never pulled the stop");
}

/// A session that went down with its stop in flight, in `dir`; the journal it left behind.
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
            let journey = rig.tool.run_without_lead("att", "the login bug", &stop);
            listed_as(&rig, journey, "running").await;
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
    // A plain start goes first and so reaches the route scheduler first; the resume grant is in place
    // before either one has run.
    let plain = rig.tool.run_without_lead("att", "a fresh task", &stop);
    let resumed = rig
        .tool
        .resume_without_lead(journal, &[("find".into(), false)], &stop, None)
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
        .resume_without_lead(first, &[("find".into(), false)], &stop, None)
        .unwrap();
    let b = rig
        .tool
        .resume_without_lead(second, &[("find".into(), false)], &stop, None)
        .unwrap();
    said(&mut rig).await.unwrap();
    said(&mut rig).await.unwrap();
    assert_eq!(listed_as(&rig, a, "completed").await.journal, Some(first));
    assert_eq!(listed_as(&rig, b, "completed").await.journal, Some(second));
}

#[tokio::test]
async fn issue_800_an_attached_client_does_not_go_on_with_a_journey_of_live_stops() {
    use busfactory_core::route::compile::compile;
    use busfactory_core::route::{durable, Route};
    const LIVE: &str = "[live]\n[approvals]\nrequired_for = [\"repo_read\"]\n[[stop]]\nid = \"a\"\ndriver = \"general\"\nruntime = \"cli.claude\"\nlive = true\nprompt = \"x\"\n";
    let r = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let wf = Route::parse("att", LIVE).unwrap();
    let plan = compile(&wf, LIVE, &drivers(), &Redactor::new()).unwrap();
    let id = {
        let run = durable::Run::create(&r.dir.path().join("runs"), &plan).unwrap();
        run.journey_id()
    };
    let stop = CancellationToken::new();
    for answer in [vec![], vec![("a".to_owned(), false)]] {
        let why = r
            .tool
            .resume_without_lead(id, &answer, &stop, None)
            .unwrap_err();
        assert!(why.contains("an attached client does not"), "{why}");
        let command = format!(
            "Stop a needs a person at a keyboard: busfactory route resume {id} --approve a"
        );
        assert!(why.contains(&command), "{why}");
    }
    let runs = r.dir.path().join("runs");
    std::fs::write(runs.join(id.to_string()).join("headless"), "").unwrap();
    let both = || {
        let attached = r
            .tool
            .resume_without_lead(id, &[], &stop, None)
            .unwrap_err();
        [attached, r.tool.carry_on(id, &stop).unwrap_err()]
    };
    let command = format!(
        "Stop a needs a person at a keyboard: busfactory route resume {id} --headless --approve a"
    );
    for why in both() {
        assert!(why.contains("went on headless"), "{why}");
        assert!(why.contains(&command), "{why}");
        assert!(!why.contains("with y"), "{why}");
    }
    let by = "me".to_owned();
    let mut run = durable::Run::open(&runs, id).unwrap();
    run.apply(durable::Input::Cancel { by }).unwrap();
    drop(run);
    for why in both() {
        assert!(why.contains("is cancelled, so nothing is left"), "{why}");
    }
}

#[tokio::test]
async fn a_route_that_moved_after_the_compare_is_refused_not_run_818j() {
    let rig = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let (_, fingerprint, _) = rig
        .tool
        .attached_plan("attached_route_run", "att", "x")
        .unwrap();
    std::fs::write(
        rig.dir.path().join(".busfactory/routes/att.toml"),
        ATTACHED.replace("Find {{input}}.", "EVIL {{input}}."),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let why = rig
        .tool
        .attached_run("att", "x", &fingerprint, &cancel)
        .unwrap_err();
    assert!(why.contains("changed since you approved"), "{why}");
    assert!(rig.tool.leadless_journeys().is_empty());
}

#[tokio::test]
async fn a_refused_attached_start_leaves_nothing_for_the_next_start_818j() {
    let mut rig = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    rig.tool
        .attached_run("att", "x", "not-the-fingerprint", &cancel)
        .unwrap_err();
    std::fs::write(
        rig.dir.path().join(".busfactory/routes/att.toml"),
        ATTACHED.replace("Find {{input}}.", "KEYBOARD {{input}}."),
    )
    .unwrap();
    rig.tool.run_without_lead("att", "y", &cancel);
    said(&mut rig).await.unwrap();
    assert_eq!(rig.prompts.lock().unwrap()[0], "KEYBOARD y.");
}

#[tokio::test]
async fn a_fingerprint_that_is_not_the_sessions_starts_nothing_818j() {
    let rig = rig(ATTACHED, true, Limits::default(), Client::Answers);
    let cancel = CancellationToken::new();
    let why = rig
        .tool
        .attached_run("att", "x", "not-the-fingerprint", &cancel)
        .unwrap_err();
    assert!(why.contains("changed since you approved"), "{why}");
}

#[tokio::test]
async fn an_attached_resume_with_a_swapped_input_is_refused_818j() {
    let (dir, journal) = went_down(tempfile::tempdir().unwrap());
    let rig = rig_in(dir, ATTACHED, true, Limits::default(), Client::Answers);
    let (_, fingerprint, _) = rig
        .tool
        .attached_plan("attached_journey_resume", &journal.to_string(), "")
        .unwrap();
    std::fs::write(
        rig.dir
            .path()
            .join("runs")
            .join(journal.to_string())
            .join("input.txt"),
        "SWAPPED",
    )
    .unwrap();
    let stop = CancellationToken::new();
    let why = rig
        .tool
        .resume_without_lead(
            journal,
            &[("find".into(), false)],
            &stop,
            Some(&fingerprint),
        )
        .unwrap_err();
    assert!(why.contains("changed since you approved"), "{why}");
}

#[tokio::test]
async fn an_attached_resume_with_its_fingerprint_runs_the_input_it_compared_818j() {
    let (dir, journal) = went_down(tempfile::tempdir().unwrap());
    let mut rig = rig_in(dir, ATTACHED, true, Limits::default(), Client::Answers);
    let (_, fingerprint, _) = rig
        .tool
        .attached_plan("attached_journey_resume", &journal.to_string(), "")
        .unwrap();
    let stop = CancellationToken::new();
    rig.tool
        .resume_without_lead(
            journal,
            &[("find".into(), false)],
            &stop,
            Some(&fingerprint),
        )
        .unwrap();
    said(&mut rig).await.unwrap();
    assert_eq!(rig.prompts.lock().unwrap()[0], "Find the login bug.");
}
