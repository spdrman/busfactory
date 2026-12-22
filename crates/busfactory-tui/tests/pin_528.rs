//! #528: a loaded workflow can be pinned to the main screen. Esc closes menus and prompts but not
//! the pinned pane; F6 gives it the paging keys, F7 folds it to one line, a run is followed to its
//! end and its finished lanes stay until /workflow unpin. Measured contrast of the pane's text in
//! both themes is printed (cargo test -- --nocapture).

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::agent::discover::discover;
use busfactory_core::attach::{Attachments, Dispatch};
use busfactory_core::attach_pool::Shared;
use busfactory_core::config::Hooks;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::tool::Tool;
use busfactory_core::tools::RunWorkflow;
use busfactory_core::workflow::host::{Schedule, SchedulePort, VendorStep};
use busfactory_core::workflow::{distribution, HostError, StepOutcome};
use busfactory_core::*;
use busfactory_testkit::assert_frame;
use busfactory_tui::app::{sync, terminal_events, CtrlC};
use busfactory_tui::workflows::{follow, WorkflowFiles};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers as M};
use indexmap::IndexMap;
use ratatui::style::Color;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const PLANVIEWER: &str = include_str!("../../../fixtures/workflows/distribution/planviewer.toml");
const POOL: &str = include_str!("../../../fixtures/workflows/attached/pool-fanout.toml");
const GROUP: &str = "lane01h to lane13s: 26 steps, 13 at once";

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

/// planviewer pinned with /workflow pin; the session's own files are the project's.
fn pinned(size: (u16, u16), theme: Theme) -> (Rig, WorkflowFiles, tempfile::TempDir) {
    let mut app = session();
    with_agents(&mut app, &["explore", "general", "plan"]);
    let (root, files) = project("planviewer", PLANVIEWER);
    let mut r = Rig::new(app, size, theme);
    command(&mut r, "/workflow pin planviewer", &files);
    (r, files, root)
}

#[test]
fn pin_528_workflow_pin_draws_the_pane_and_esc_does_not_close_it() {
    let (mut r, _files, _root) = pinned((98, 46), Theme::recording());
    let text = r.text();
    assert!(
        text.contains("workflow planviewer") && text.contains("pinned"),
        "{text}"
    );
    assert!(text.contains(GROUP) && text.contains("* read"), "{text}");
    assert_frame!(r.frame(), "pin_528_pinned_98x46");
    // The lead transcript is still on the screen.
    assert!(text.contains("session log"), "{text}");
    assert_eq!(modal(&r), None);
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_some(), "Esc closed the pinned pane");
    assert!(r.text().contains(GROUP), "{}", r.text());
}

#[test]
fn pin_528_esc_closes_a_menu_and_a_typed_prompt_but_not_the_pane() {
    let (mut r, files, _root) = pinned((98, 46), Theme::recording());
    command(&mut r, "/help", &files);
    assert!(modal(&r).is_some(), "the help screen did not open");
    press(&mut r, K::Esc, M::NONE, None);
    assert_eq!(modal(&r), None);
    assert!(r.text().contains(GROUP), "{}", r.text());
    r.type_text("half a thought");
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.text().contains(GROUP), "{}", r.text());
    assert!(r.ui.flow.is_some());
}

#[test]
fn pin_528_show_is_still_transient_and_pin_is_not_show() {
    let mut app = session();
    with_agents(&mut app, &["explore", "general", "plan"]);
    let (_root, files) = project("planviewer", PLANVIEWER);
    let mut r = Rig::new(app, (98, 46), Theme::recording());
    command(&mut r, "/workflow show planviewer", &files);
    press(&mut r, K::Esc, M::NONE, None);
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_none());
    assert!(!r.text().contains("pinned"), "{}", r.text());
    // And pin opens no text screen over the file.
    command(&mut r, "/workflow pin planviewer", &files);
    assert_eq!(modal(&r), None);
}

#[test]
fn pin_528_unpin_removes_the_pane_and_gives_the_usual_diagram_back() {
    let (mut r, files, _root) = pinned((98, 46), Theme::recording());
    command(&mut r, "/workflow unpin", &files);
    assert!(r.ui.flow.is_none());
    let text = r.text();
    assert!(
        !text.contains("workflow planviewer") && text.contains("main session"),
        "{text}"
    );
}

#[test]
fn pin_528_f7_folds_the_pane_to_one_line_and_back() {
    let (mut r, _files, _root) = pinned((98, 46), Theme::recording());
    press(&mut r, K::F(7), M::NONE, None);
    let text = r.text();
    assert!(text.contains("pinned planviewer"), "{text}");
    assert!(!text.contains("* read") && !text.contains(GROUP), "{text}");
    // The usual centre diagram has the room back, the pane still stands.
    assert!(text.contains("main session"), "{text}");
    assert_frame!(r.frame(), "pin_528_folded_98x46");
    assert!(r.ui.flow.is_some());
    // Esc leaves it folded and pinned.
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.text().contains("pinned planviewer"), "{}", r.text());
    press(&mut r, K::F(7), M::NONE, None);
    assert!(r.text().contains(GROUP), "{}", r.text());
}

#[test]
fn pin_528_the_paging_keys_belong_to_the_pane_only_while_it_has_focus() {
    let (mut r, _files, _root) = pinned((80, 24), Theme::recording());
    let first = r.text();
    assert!(first.contains("* read"), "{first}");
    assert_frame!(r.frame(), "pin_528_pinned_80x24");
    // Without focus PgDn and Ctrl+O are the dashboard's, the pane stays where it is.
    press(&mut r, K::PageDown, M::NONE, None);
    press(&mut r, K::Char('o'), M::CONTROL, None);
    assert_eq!(r.text(), first);
    press(&mut r, K::F(6), M::NONE, None);
    assert!(r.text().contains("pinned, focused"), "{}", r.text());
    for _ in 0..40 {
        press(&mut r, K::PageDown, M::NONE, None);
    }
    let end = r.text();
    assert!(end.contains("merge") && !end.contains("* read"), "{end}");
    // Esc gives the focus back, it does not close the pane.
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_some());
    assert!(!r.text().contains("pinned, focused"), "{}", r.text());
    press(&mut r, K::F(6), M::NONE, None);
    press(&mut r, K::F(6), M::NONE, None);
    assert!(r.ui.flow.is_some());
}

#[test]
fn pin_528_a_narrow_centre_degrades_to_one_line() {
    let (mut r, _files, _root) = pinned((98, 46), Theme::recording());
    // Drag the rail border as far right as it goes: the centre column gets narrow.
    let handle =
        r.ui.drawn
            .hits
            .find(busfactory_tui::hit::HitId::RailHandle)
            .unwrap()
            .rect;
    r.down(handle.x, handle.y + 2);
    r.drag(handle.x + 30, handle.y + 2);
    r.up(handle.x + 30, handle.y + 2);
    let text = r.text();
    assert!(text.contains("pinned planviewer"), "{text}");
    assert!(!text.contains("* read") && !text.contains(GROUP), "{text}");
    assert!(r.ui.flow.is_some());
}

/// WCAG 2.x contrast of every letter of the pane's heading line, in both themes.
fn heading_ratios(theme: Theme, name: &str) -> f64 {
    let lum = |c: Color| {
        let Color::Rgb(r, g, b) = c else {
            panic!("not rgb: {c:?}")
        };
        let l = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * l(r) + 0.7152 * l(g) + 0.0722 * l(b)
    };
    let (mut r, _files, _root) = pinned((98, 46), theme);
    let mut worst = f64::MAX;
    for fold in [false, true] {
        if fold {
            press(&mut r, K::F(7), M::NONE, None);
        }
        let (x0, y) = r
            .find("pinned")
            .unwrap_or_else(|| panic!("no pinned line:\n{}", r.text()));
        let line: String = r.text().lines().nth(usize::from(y)).unwrap().to_owned();
        let width = line.chars().count().min(97) as u16;
        for x in x0.saturating_sub(10)..width {
            let cell = r.cell(x, y);
            if !cell.symbol().chars().all(|c| c.is_alphanumeric()) {
                continue;
            }
            let bg = if cell.bg == Color::Reset {
                theme.bg
            } else {
                cell.bg
            };
            let (a, b) = (lum(cell.fg), lum(bg));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            worst = worst.min(ratio);
            assert!(
                ratio >= 4.5,
                "{name}: {:?} at {x},{y} is {ratio:.2}",
                cell.symbol()
            );
        }
    }
    println!("{name}: worst letter on the pinned heading and folded line = {worst:.2}:1");
    worst
}

#[test]
fn pin_528_the_pane_text_meets_wcag_aa_in_both_themes() {
    assert!(heading_ratios(Theme::recording(), "dark") >= 4.5);
    assert!(heading_ratios(Theme::light(), "light") >= 4.5);
}

// ---- the pin argument of workflow_show_in_session ----

fn show_call(r: &mut Rig, pin: bool) -> serde_json::Value {
    let plan = distribution::plan_with_roster(
        PLANVIEWER,
        "planviewer",
        &["explore", "general", "plan"].map(|n| n.parse().unwrap()),
    )
    .unwrap();
    let panel = distribution::panel(&plan, None);
    let mut flow = distribution::flow(&plan, None);
    if pin {
        flow["pin"] = true.into();
    }
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask: Ask::Present {
            claim: None,
            title: panel["title"].as_str().unwrap().into(),
            message: "26 steps".into(),
            columns: vec![],
            rows: vec![],
            flow: Some(flow),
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

fn allowed(r: &mut Rig) {
    r.ui.attach = Attachments::new(false, true);
    assert_eq!(show_call(r, false)["status"], "pending");
    let code = r.ui.attach.waiting().expect("a pop-up").code;
    for c in code.chars() {
        press(r, K::Char(c), M::NONE, None);
    }
    press(r, K::Enter, M::NONE, None);
    press(r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_none());
}

#[test]
fn pin_528_a_pinned_show_in_session_survives_esc_and_its_panel_closing() {
    let mut app = session();
    with_agents(&mut app, &["explore"]);
    let mut r = Rig::new(app, (98, 46), Theme::recording());
    allowed(&mut r);
    assert_eq!(show_call(&mut r, true)["status"], "shown");
    assert!(
        r.text().contains(GROUP) && r.text().contains("pinned"),
        "{}",
        r.text()
    );
    press(&mut r, K::Esc, M::NONE, None);
    // The read-only panel is gone, the pinned pane is not.
    assert!(r.ui.presented.is_none());
    assert!(r.ui.flow.is_some());
    assert!(r.text().contains(GROUP), "{}", r.text());
    // Neither does its client leaving take it away.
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
    assert!(r.ui.flow.is_some());
}

#[test]
fn pin_528_without_pin_show_in_session_still_closes_on_esc() {
    let mut app = session();
    with_agents(&mut app, &["explore"]);
    let mut r = Rig::new(app, (98, 46), Theme::recording());
    allowed(&mut r);
    assert_eq!(show_call(&mut r, false)["status"], "shown");
    assert!(!r.text().contains("pinned"), "{}", r.text());
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.flow.is_none());
}

// ---- a run is followed and its finished lanes stay ----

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

async fn pump(r: &mut Rig, rx: &mut mpsc::Receiver<Dispatch>) {
    while let Ok(Some(ask)) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
        r.ui.attach.handle(ask, Instant::now());
    }
}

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

#[tokio::test]
async fn pin_528_a_pinned_pane_follows_the_run_and_keeps_the_finished_lanes() {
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
    let now = Instant::now();
    let asked =
        r.ui.attach
            .request_attach(
                "claude-a",
                None,
                &[],
                (Some(4242), Some("/work/a"), None, None),
                &[],
                None,
                now,
            )
            .unwrap();
    r.ui.attach
        .accept(asked["code"].as_str().unwrap(), now)
        .unwrap();

    // Pinned before there is a run: the plan is on the screen, no state yet.
    command(&mut r, "/workflow pin pool-fanout", &files);
    assert!(
        r.text().contains("workflow pool-fanout") && r.text().contains("pinned"),
        "{}",
        r.text()
    );
    command(&mut r, "/workflow pool-fanout the login bug", &files);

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
    r.ui.refresh_flow();
    r.settle();
    let text = r.text();
    assert!(
        text.contains("workflow pool-fanout · running") && text.contains("pinned"),
        "{text}"
    );
    assert!(text.contains("● running on claude-a"), "{text}");
    done(&mut r, "claude-a", &split);
    for _ in 0..4 {
        let token = pull(&mut r, &mut rx, "claude-a").await.expect("a lane");
        done(&mut r, "claude-a", &token);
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
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(out.contains("completed"), "{out}");
    assert_eq!(
        r.ui.refresh_flow().as_deref(),
        Some("workflow pool-fanout completed")
    );
    r.settle();
    // Unpinned it would be gone here.
    assert!(
        r.ui.flow.is_some(),
        "the end of the run closed a pinned pane"
    );
    let text = r.text();
    assert!(text.contains("✓ done") && text.contains("pinned"), "{text}");
    assert!(!text.contains("back to Sonnet"), "{text}");
    // Nothing is read again once the run is over.
    assert!(
        tokio::time::timeout(Duration::from_millis(1500), r.ui.flow_due())
            .await
            .is_err()
    );
    command(&mut r, "/workflow unpin", &files);
    assert!(r.ui.flow.is_none());
}

// ---- #539: an unpinned show does not replace the pinned pane, and the header says how to unpin ----

/// (pinned panes, shown diagrams) on the screen, told apart by their heading lines.
fn panes(r: &Rig) -> (usize, usize) {
    let text = r.text();
    let heads = text
        .lines()
        .filter(|l| l.contains("workflow planviewer ·") && !l.contains("read only"));
    let pinned = heads.clone().filter(|l| l.contains("pinned")).count();
    (pinned, heads.count() - pinned)
}

#[test]
fn pin_539_the_pinned_header_says_how_to_unpin() {
    let (mut r, _files, _root) = pinned((98, 46), Theme::recording());
    assert!(r.text().contains("/workflow unpin"), "{}", r.text());
    press(&mut r, K::F(6), M::NONE, None);
    assert!(r.text().contains("pinned, focused"), "{}", r.text());
    assert!(r.text().contains("/workflow unpin"), "{}", r.text());
}

#[test]
fn pin_539_an_unpinned_show_in_session_opens_above_the_pinned_pane() {
    let mut app = session();
    with_agents(&mut app, &["explore", "general", "plan"]);
    let (_root, files) = project("planviewer", PLANVIEWER);
    let mut r = Rig::new(app, (98, 60), Theme::recording());
    allowed(&mut r);
    command(&mut r, "/workflow pin planviewer", &files);
    assert_eq!(panes(&r), (1, 0), "{}", r.text());
    assert_eq!(show_call(&mut r, false)["status"], "shown");
    assert!(
        r.ui.flow.as_ref().is_some_and(|f| f.pinned),
        "the show replaced the pinned pane"
    );
    // The panel's diagram and the pinned pane are both on the screen.
    assert_eq!(panes(&r), (1, 1), "{}", r.text());
    assert!(r.text().contains("pinned"), "{}", r.text());
}

#[test]
fn pin_539_esc_closes_the_shown_diagram_and_leaves_the_pinned_pane() {
    let mut app = session();
    with_agents(&mut app, &["explore", "general", "plan"]);
    let (_root, files) = project("planviewer", PLANVIEWER);
    let mut r = Rig::new(app, (98, 60), Theme::recording());
    allowed(&mut r);
    command(&mut r, "/workflow pin planviewer", &files);
    show_call(&mut r, false);
    press(&mut r, K::Esc, M::NONE, None);
    assert!(r.ui.presented.is_none());
    assert!(
        r.ui.flow.as_ref().is_some_and(|f| f.pinned),
        "Esc took the pinned pane"
    );
    assert_eq!(panes(&r), (1, 0), "{}", r.text());
    assert!(r.text().contains(GROUP), "{}", r.text());
}

#[test]
fn pin_539_a_client_leaving_takes_its_diagram_and_not_the_pinned_pane() {
    let mut app = session();
    with_agents(&mut app, &["explore", "general", "plan"]);
    let (_root, files) = project("planviewer", PLANVIEWER);
    let mut r = Rig::new(app, (98, 60), Theme::recording());
    allowed(&mut r);
    command(&mut r, "/workflow pin planviewer", &files);
    show_call(&mut r, false);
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
    assert!(r.ui.flow.as_ref().is_some_and(|f| f.pinned));
    assert_eq!(panes(&r), (1, 0), "{}", r.text());
}

#[test]
fn pin_539_the_keyboards_workflow_show_does_not_replace_the_pinned_pane_either() {
    let (mut r, files, _root) = pinned((98, 60), Theme::recording());
    command(&mut r, "/workflow show planviewer", &files);
    // The text screen of the file is the first Esc's.
    press(&mut r, K::Esc, M::NONE, None);
    assert!(
        r.ui.flow.as_ref().is_some_and(|f| f.pinned),
        "show replaced the pinned pane"
    );
    assert_eq!(panes(&r), (1, 1), "{}", r.text());
    press(&mut r, K::Esc, M::NONE, None);
    assert_eq!(panes(&r), (1, 0), "{}", r.text());
    assert!(r.ui.flow.is_some());
}

#[test]
fn pin_539_a_pinned_show_still_replaces_the_pinned_pane() {
    let mut app = session();
    with_agents(&mut app, &["explore", "general", "plan"]);
    let (_root, files) = project("planviewer", PLANVIEWER);
    let mut r = Rig::new(app, (98, 60), Theme::recording());
    allowed(&mut r);
    command(&mut r, "/workflow pin planviewer", &files);
    assert_eq!(show_call(&mut r, true)["status"], "shown");
    assert!(r.ui.flow.as_ref().is_some_and(|f| f.pinned));
    assert_eq!(panes(&r), (1, 0), "{}", r.text());
}

#[test]
fn pin_539_unpin_removes_the_pane_and_keeps_the_shown_diagram() {
    let (mut r, files, _root) = pinned((98, 60), Theme::recording());
    command(&mut r, "/workflow show planviewer", &files);
    press(&mut r, K::Esc, M::NONE, None);
    command(&mut r, "/workflow unpin", &files);
    assert!(
        r.ui.flow.as_ref().is_some_and(|f| !f.pinned),
        "the shown diagram went with the pane"
    );
    assert!(!r.text().contains("pinned"), "{}", r.text());
    assert_eq!(panes(&r), (0, 1), "{}", r.text());
}
