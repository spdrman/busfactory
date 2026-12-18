//! #518: a loaded workflow is drawn in the centre column: its steps as boxes, its routes as edges,
//! the fan-out lanes as one box until asked for, and a live run's states on the boxes.

mod common;

use std::time::Instant;

use busfactory_core::*;
use busfactory_testkit::{assert_frame, assert_styles};
use busfactory_tui::app::{sync, terminal_events, CtrlC};
use busfactory_tui::workflows::{follow, WorkflowFiles};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers as M};

const PLANVIEWER: &str = include_str!("../../../fixtures/workflows/distribution/planviewer.toml");
const GROUP: &str = "lane01h to lane13s: 26 steps, 13 at once";

/// A key press through the loop's own event layer, which is where the diagram's keys are.
fn press(r: &mut Rig, code: K, mods: M, files: Option<&WorkflowFiles>) {
    let done = terminal_events(
        vec![Event::Key(KeyEvent::new(code, mods))],
        &mut r.app,
        &mut r.ui,
        &mut r.input,
        &mut CtrlC::default(),
        false,
        Instant::now(),
        &mut |app, m| {
            let answer = match (m.inner(), files) {
                (Msg::Command(Command::WorkflowFile(op)), Some(files)) => {
                    busfactory_tui::workflows::apply(op, app, files, std::time::UNIX_EPOCH)
                }
                _ => Vec::new(),
            };
            app.step(m)?;
            answer.into_iter().try_for_each(|a| app.step(a))
        },
    )
    .unwrap();
    for m in &done.follow {
        follow(m, &mut r.ui, &r.app, files);
    }
    sync(&mut r.ui, &r.input);
    r.settle();
}

fn command(r: &mut Rig, line: &str, files: &WorkflowFiles) {
    r.type_text(line);
    press(r, K::Enter, M::NONE, Some(files));
}

/// A project with `text` as the workflow `name`.
fn project(name: &str, text: &str) -> (tempfile::TempDir, WorkflowFiles) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(".busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    let files = WorkflowFiles {
        dirs: workflow::dirs(root.path(), Some(&root.path().join("config"))),
        cap: 32_768,
        redactor: Redactor::default(),
    };
    (root, files)
}

/// The planviewer fixture loaded with `/workflow show` and its text screen closed.
fn shown(size: (u16, u16)) -> (Rig, tempfile::TempDir) {
    let mut app = session();
    with_agents(&mut app, &["explore", "general", "plan"]);
    let (root, files) = project("planviewer", PLANVIEWER);
    let mut r = Rig::new(app, size, Theme::recording());
    command(&mut r, "/workflow show planviewer", &files);
    press(&mut r, K::Esc, M::NONE, None);
    assert_eq!(modal(&r), None);
    (r, root)
}

/// Every box in the columns right of the rail has both its ends.
fn assert_boxes_whole(r: &Rig) {
    let text = r.text();
    // The log under the diagram has a border of its own.
    let above: Vec<&str> = text
        .lines()
        .take_while(|l| !l.contains("session log"))
        .collect();
    let corners = |c: char| {
        above
            .iter()
            .map(|l| l.chars().skip(5).filter(|&x| x == c).count())
            .sum::<usize>()
    };
    assert_eq!(corners('┌'), corners('└'), "a box is cut:\n{text}");
    assert_eq!(corners('┐'), corners('┘'), "a box is cut:\n{text}");
}

#[test]
fn j518_the_planviewer_workflow_draws_with_its_lanes_collapsed_and_the_path_marked() {
    let (r, _root) = shown((98, 46));
    let text = r.text();
    for want in [
        "workflow planviewer",
        "* read",
        // The session's definition of the agent says which model.
        "explore · haiku",
        "* route",
        "* plan",
        GROUP,
        "* review",
        "fix",
        "merge",
        "if review.failed",
        "if route.failed",
        "x3",
    ] {
        assert!(text.contains(want), "{want} is not on the screen:\n{text}");
    }
    assert!(!text.contains("lane05h"), "{text}");
    // The lead box and the return box of the usual diagram are gone.
    assert!(
        !text.contains("main session") && !text.contains("back to Sonnet"),
        "{text}"
    );
    assert_boxes_whole(&r);
    assert_frame!(r.frame(), "j518_planviewer_98x46");
    assert_styles!(r.frame(), "j518_planviewer_98x46");
}

#[test]
fn j518_ctrl_o_opens_the_lanes_and_closes_them_again() {
    let (mut r, _root) = shown((98, 46));
    press(&mut r, K::Char('o'), M::CONTROL, None);
    let text = r.text();
    assert!(
        text.contains("lane01h") && text.contains("lane01s") && !text.contains(GROUP),
        "{text}"
    );
    assert_boxes_whole(&r);
    assert_frame!(r.frame(), "j518_planviewer_lanes_98x46");
    press(&mut r, K::Char('o'), M::CONTROL, None);
    assert!(r.text().contains(GROUP), "{}", r.text());
}

#[test]
fn j518_on_80_by_24_it_scrolls_and_never_cuts_a_box() {
    let (mut r, _root) = shown((80, 24));
    assert_frame!(r.frame(), "j518_planviewer_80x24");
    let mut seen = r.text();
    for expanded in [false, true] {
        if expanded {
            press(&mut r, K::Char('o'), M::CONTROL, None);
        }
        assert_boxes_whole(&r);
        for _ in 0..40 {
            press(&mut r, K::PageDown, M::NONE, None);
            assert_boxes_whole(&r);
            seen.push_str(&r.text());
        }
    }
    for want in ["* read", GROUP, "lane13s", "* review", "merge"] {
        assert!(seen.contains(want), "{want} never came into view:\n{seen}");
    }
    for _ in 0..40 {
        press(&mut r, K::PageUp, M::NONE, None);
    }
    assert!(r.text().contains("* read"), "{}", r.text());
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_none());
    assert!(!r.text().contains("workflow planviewer"), "{}", r.text());
}

// ---- a live run on two attached sessions ----

use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_core::agent::discover::discover;
use busfactory_core::attach::{Attachments, Dispatch};
use busfactory_core::attach_pool::Shared;
use busfactory_core::config::Hooks;
use busfactory_core::tool::Tool;
use busfactory_core::tools::RunWorkflow;
use busfactory_core::workflow::host::{Schedule, SchedulePort, VendorStep};
use busfactory_core::workflow::{HostError, StepOutcome};
use indexmap::IndexMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const POOL: &str = include_str!("../../../fixtures/workflows/attached/pool-fanout.toml");

fn agents() -> IndexMap<AgentName, AgentDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().agents
}

struct Port(std::path::PathBuf);

#[async_trait::async_trait]
impl SchedulePort for Port {
    fn agents(&self) -> IndexMap<AgentName, AgentDef> {
        agents()
    }
    fn project(&self) -> Option<std::path::PathBuf> {
        Some(self.0.clone())
    }
    fn account(&self, _: &AgentName, _: RunId) -> (String, String) {
        ("anthropic".into(), "main".into())
    }
    async fn vendor(&self, _: VendorStep, _: &CancellationToken) -> Result<StepOutcome, HostError> {
        Err(HostError::Failed("no vendor CLI in this test".into()))
    }
}

/// The session's side of the workflow: takes what the run asks of the attachment.
async fn pump(r: &mut Rig, rx: &mut mpsc::Receiver<Dispatch>) {
    while let Ok(Some(ask)) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
        r.ui.attach.handle(ask, Instant::now());
    }
}

/// The step `client` pulls, as the token it answers with, once the workflow has queued one.
async fn pull(r: &mut Rig, rx: &mut mpsc::Receiver<Dispatch>, client: &str) -> Option<String> {
    for _ in 0..10 {
        pump(r, rx).await;
        r.ui.attach.settle(Instant::now());
        if let Ok(pulled) = r.ui.attach.next_step(client, Instant::now()) {
            if let Some(token) = pulled["step"]["token"].as_str() {
                return Some(token.to_owned());
            }
        }
    }
    None
}

fn done(r: &mut Rig, client: &str, token: &str) {
    r.ui.attach
        .step_result(client, token, "done", "did it", Instant::now())
        .unwrap();
}

/// What the loop does on its half-second tick.
fn tick(r: &mut Rig) -> Option<String> {
    let said = r.ui.refresh_flow();
    r.settle();
    said
}

#[tokio::test]
async fn j518_a_live_run_shows_each_step_changing_and_the_session_it_is_on() {
    // The fixture's routes and steps, with every step on an attached session and no restriction on
    // which, so two sessions can carry it.
    let wf: String = POOL
        .lines()
        .filter(|l| !l.starts_with("attach_to") && !l.starts_with("runtime"))
        .map(|l| match l.strip_prefix("agent = ") {
            Some(_) => format!("{l}\nruntime = \"attached\"\n"),
            None => format!("{l}\n"),
        })
        .collect::<String>()
        + "\n[limits]\nmax_parallel = 4\n";
    let (root, files) = project("pool-fanout", &wf);

    let mut app = session();
    with_agents(&mut app, &["explore", "plan"]);
    let mut r = Rig::new(app, (120, 46), Theme::recording());
    r.ui.journals = Some(root.path().join("runs"));
    r.ui.project = Some(root.path().to_path_buf());
    let pool = Arc::new(Shared::new(8));
    r.ui.attach = Attachments::new(true, false);
    r.ui.attach.set_pool(pool.clone());
    for (client, cwd) in [("claude-a", "/work/a"), ("claude-b", "/work/b")] {
        let now = Instant::now();
        let asked =
            r.ui.attach
                .request_attach(
                    client,
                    None,
                    &[],
                    (Some(4242), Some(cwd), None, None),
                    &[],
                    None,
                    now,
                )
                .unwrap();
        r.ui.attach
            .accept(asked["code"].as_str().unwrap(), now)
            .unwrap();
    }

    // The user starts it: nothing changes until the run has a journal.
    command(&mut r, "/workflow pool-fanout the login bug", &files);
    assert!(r.ui.flow.is_none());

    // What the lead's `workflow` tool then does.
    let (bridge, mut rx) = mpsc::channel(16);
    let (tx, _msgs) = mpsc::channel(64);
    let orch = Orchestrator::new(Limits::default(), tx.clone());
    orch.set_roster(Roster::of(agents().values()));
    let hooks = Arc::new(HookRunner::new(
        &Hooks::default(),
        vec![],
        root.path().to_path_buf(),
        "s".into(),
        None,
        None,
    ));
    let tool = RunWorkflow::new(
        orch,
        hooks,
        workflow::dirs(root.path(), None),
        Some(bridge),
        Some(Schedule {
            root: root.path().join("runs"),
            grants: Mutex::new(None),
            by: "rom".into(),
            redactor: Redactor::new(),
            port: Arc::new(Port(root.path().to_path_buf())),
        }),
        Some(pool),
    );
    let cx = ToolCx {
        run: RunId::new(),
        cwd: root.path().to_path_buf(),
        cancel: CancellationToken::new(),
        limits: ToolLimits::default(),
        tx,
        memory: None,
    };
    let run = tokio::spawn(async move {
        tool.call(
            &cx,
            serde_json::json!({"name": "pool-fanout", "input": "x"}),
        )
        .await
        .map(|o| o.content)
    });

    let split = pull(&mut r, &mut rx, "claude-a")
        .await
        .expect("the first step");
    assert_eq!(tick(&mut r), None);
    let text = r.text();
    assert!(text.contains("workflow pool-fanout · running"), "{text}");
    assert!(text.contains("● running on claude-a"), "{text}");
    assert!(text.contains("◌ 4 queued"), "{text}");
    assert!(!text.contains("✓ done"), "{text}");

    done(&mut r, "claude-a", &split);
    let first = pull(&mut r, &mut rx, "claude-a").await.expect("a lane");
    let second = pull(&mut r, &mut rx, "claude-b")
        .await
        .expect("another lane");
    tick(&mut r);
    // Opened, each lane is its own box.
    press(&mut r, K::Char('o'), M::CONTROL, None);
    let text = r.text();
    assert!(text.contains("✓ done"), "{text}");
    assert!(
        text.contains("on claude-a") && text.contains("on claude-b"),
        "{text}"
    );
    assert_boxes_whole(&r);
    press(&mut r, K::Char('o'), M::CONTROL, None);
    let text = r.text();
    assert!(
        text.contains("lane-a to lane-d: 4 steps, 4 at once"),
        "{text}"
    );
    assert!(text.contains("● 2 running, ◌ 2 queued"), "{text}");

    done(&mut r, "claude-a", &first);
    done(&mut r, "claude-b", &second);
    // The two lanes that were waiting for a free session.
    for client in ["claude-a", "claude-b"] {
        let token = pull(&mut r, &mut rx, client).await.expect("the rest");
        done(&mut r, client, &token);
    }
    for _ in 0..100 {
        if run.is_finished() {
            break;
        }
        pump(&mut r, &mut rx).await;
        r.ui.attach.settle(Instant::now());
    }
    let out = tokio::time::timeout(Duration::from_secs(20), run)
        .await
        .expect("the run did not finish")
        .unwrap()
        .unwrap();
    assert!(out.contains("completed"), "{out}");

    // Its end brings the usual diagram back.
    assert_eq!(
        tick(&mut r).as_deref(),
        Some("workflow pool-fanout completed")
    );
    assert!(r.ui.flow.is_none());
    let text = r.text();
    assert!(!text.contains("workflow pool-fanout ·"), "{text}");
    assert!(text.contains("back to Sonnet"), "{text}");
}

// ---- workflow_show_in_session ----

use busfactory_core::remote::{Ask, Remote};
use busfactory_core::workflow::distribution;

fn show_call(r: &mut Rig) -> serde_json::Value {
    let plan = distribution::plan_with_roster(
        PLANVIEWER,
        "planviewer",
        &["explore", "general", "plan"].map(|n| n.parse().unwrap()),
    )
    .unwrap();
    let panel = distribution::panel(&plan, None);
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask: Ask::Present {
            claim: None,
            title: panel["title"].as_str().unwrap().into(),
            message: "26 steps".into(),
            columns: vec![],
            rows: vec![],
            flow: Some(distribution::flow(&plan, None)),
        },
        reply: tx,
    };
    busfactory_tui::remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
    rx.try_recv().expect("answered at once").unwrap()
}

#[test]
fn j518_workflow_show_in_session_switches_the_screen_and_esc_switches_it_back() {
    let mut app = session();
    with_agents(&mut app, &["explore"]);
    let mut r = Rig::new(app, (98, 46), Theme::recording());
    r.ui.attach = Attachments::new(false, true);
    let usual = r.text();

    // The first panel waits for the keyboard, and so does its diagram.
    assert_eq!(show_call(&mut r)["status"], "pending");
    assert!(r.ui.flow.is_none());
    let code = r.ui.attach.waiting().expect("a pop-up").code;
    for c in code.chars() {
        press(&mut r, K::Char(c), M::NONE, None);
    }
    press(&mut r, K::Enter, M::NONE, None);
    let text = r.text();
    assert!(
        text.contains(GROUP) && text.contains("26 steps"),
        "the diagram and the panel:\n{text}"
    );

    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_none() && r.ui.presented.is_none());
    let text = r.text();
    assert!(!text.contains(GROUP), "{text}");
    for line in ["main session", "back to Sonnet"] {
        assert!(usual.contains(line) && text.contains(line), "{text}");
    }

    // Allowed now: the next one switches at once, and goes when its client does.
    assert_eq!(show_call(&mut r)["status"], "shown");
    assert!(r.text().contains(GROUP), "{}", r.text());
    busfactory_tui::remote::handle(
        &mut r.app,
        &mut r.ui,
        Remote::Disconnected {
            client: "editor".into(),
        },
        false,
        &mut |app, m| app.step(m),
    )
    .unwrap();
    r.settle();
    assert!(r.ui.flow.is_none());
    assert!(!r.text().contains(GROUP), "{}", r.text());
}

// ---- the clock of a followed run, and whose runs and panels the diagram takes ----

use busfactory_core::workflow::compile::compile;
use busfactory_core::workflow::durable;
use busfactory_core::workflow::Workflow;

/// How often `flow_due` comes due in the next ten milliseconds.
async fn due(r: &mut Rig) -> usize {
    let end = tokio::time::Instant::now() + Duration::from_millis(10);
    let mut n = 0;
    loop {
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(end) => return n,
            () = r.ui.flow_due() => n += 1,
        }
        assert!(n < 20_000, "the clock never stops coming due");
    }
}

/// Nothing is read in the next hour.
async fn at_rest(r: &mut Rig) -> bool {
    tokio::time::timeout(Duration::from_secs(3600), r.ui.flow_due())
        .await
        .is_err()
}

fn pool_view(project_dir: &std::path::Path) -> serde_json::Value {
    let plan = distribution::plan_with_roster(
        &std::fs::read_to_string(project_dir.join(".busfactory/workflows/pool-fanout.toml"))
            .unwrap(),
        "pool-fanout",
        &["explore", "plan"].map(|n| n.parse().unwrap()),
    )
    .unwrap();
    distribution::flow(&plan, None)
}

/// A run of `pool-fanout` that this process holds, so it is live, started in `from`.
fn live_pool_run(journals: &std::path::Path, from: &std::path::Path) -> durable::Run {
    let wf = Workflow::parse("pool-fanout", POOL).unwrap();
    let plan = compile(&wf, POOL, &agents(), &Redactor::new()).unwrap();
    let run = durable::Run::create(journals, &plan).unwrap();
    let dir = journals.join(run.run_id().to_string());
    std::fs::write(
        dir.join("project.txt"),
        from.canonicalize().unwrap().to_string_lossy().as_bytes(),
    )
    .unwrap();
    run
}

fn pool_rig(root: &std::path::Path) -> Rig {
    let mut app = session();
    with_agents(&mut app, &["explore", "plan"]);
    let mut r = Rig::new(app, (120, 46), Theme::recording());
    r.ui.journals = Some(root.join("runs"));
    r.ui.project = Some(root.to_path_buf());
    r
}

#[tokio::test(start_paused = true)]
async fn j518_an_idle_hour_does_not_come_back_as_a_burst_of_ticks() {
    let (root, _files) = project("pool-fanout", POOL);
    let _run = live_pool_run(&root.path().join("runs"), root.path());
    let mut r = pool_rig(root.path());
    let flow = pool_view(root.path());
    r.ui.open_flow(&flow, None);
    assert!(due(&mut r).await <= 1);
    r.ui.flow = None;
    tokio::time::advance(Duration::from_secs(3600)).await;
    r.ui.open_flow(&flow, None);
    let n = due(&mut r).await;
    assert!(n <= 1, "{n} ticks at once after an idle hour");
    // And it still reads the run twice a second.
    tokio::time::timeout(Duration::from_millis(600), r.ui.flow_due())
        .await
        .expect("the next tick");
}

#[tokio::test(start_paused = true)]
async fn j518_a_diagram_with_no_run_and_a_run_that_never_starts_are_not_polled_forever() {
    let (root, files) = project("pool-fanout", POOL);
    let mut r = pool_rig(root.path());
    command(&mut r, "/workflow show pool-fanout", &files);
    assert!(r.ui.flow.is_some());
    assert!(at_rest(&mut r).await, "a shown workflow is being polled");

    r.ui.flow = None;
    follow(
        &Msg::Command(Command::Workflow {
            name: "pool-fanout".into(),
            input: String::new(),
        }),
        &mut r.ui,
        &r.app,
        Some(&files),
    );
    // Waited for a while: a lead takes its time, and a permission prompt more.
    tokio::time::advance(Duration::from_secs(60)).await;
    r.ui.refresh_flow();
    assert!(!at_rest(&mut r).await);
    tokio::time::advance(Duration::from_secs(3600)).await;
    r.ui.refresh_flow();
    assert!(
        at_rest(&mut r).await,
        "still waiting for a run an hour later"
    );
}

#[test]
fn j518_a_run_of_the_same_name_in_another_project_does_not_take_the_diagram() {
    let (root, _files) = project("pool-fanout", POOL);
    let other = tempfile::tempdir().unwrap();
    let theirs = live_pool_run(&root.path().join("runs"), other.path());
    let mut r = pool_rig(root.path());
    r.ui.open_flow(&pool_view(root.path()), None);
    assert_eq!(
        r.ui.flow.as_ref().unwrap().run,
        None,
        "another project's run"
    );

    let ours = live_pool_run(&root.path().join("runs"), root.path());
    r.ui.open_flow(&pool_view(root.path()), None);
    assert_eq!(
        r.ui.flow.as_ref().unwrap().run,
        Some(ours.run_id().to_string())
    );
    drop(theirs);
}

#[test]
fn j518_esc_on_my_own_diagram_leaves_a_clients_panel_alone() {
    let (root, files) = project("pool-fanout", POOL);
    let mut r = pool_rig(root.path());
    r.ui.attach = Attachments::new(false, true);
    command(&mut r, "/workflow show pool-fanout", &files);
    press(&mut r, K::Esc, M::NONE, None);
    r.ui.presented = Some(busfactory_core::attach::Presented {
        client: "editor".into(),
        title: "the plan".into(),
        message: "three steps".into(),
        columns: vec![],
        rows: vec![],
    });
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_none());
    assert!(r.ui.presented.is_some(), "the panel went with the diagram");
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.presented.is_none());
}
