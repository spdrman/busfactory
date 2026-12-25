mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::attach::{Attachments, Dispatch};
use busfactory_core::attach_pool::Shared;
use busfactory_core::config::Hooks;
use busfactory_core::driver::discover::discover;
use busfactory_core::route::host::{RoutePort, RouteSchedule, VendorStop};
use busfactory_core::route::{HostError, StopOutcome};
use busfactory_core::tool::Tool;
use busfactory_core::tools::RunRoute;
use busfactory_core::*;
use busfactory_tui::app::{sync, terminal_events, CtrlC};
use busfactory_tui::routes::{follow, RouteFiles};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers as M};
use indexmap::IndexMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const POOL: &str = include_str!("../../../fixtures/routes/attached/pool-fanout.toml");

fn press(r: &mut Rig, code: K, mods: M, files: Option<&RouteFiles>) {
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
                (Msg::Command(Command::RouteFile(op)), Some(files)) => {
                    busfactory_tui::routes::apply(op, app, files, std::time::UNIX_EPOCH)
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

fn command(r: &mut Rig, line: &str, files: &RouteFiles) {
    r.type_text(line);
    press(r, K::Enter, M::NONE, Some(files));
}

fn project(name: &str, text: &str) -> (tempfile::TempDir, RouteFiles) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(".busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    let files = RouteFiles {
        dirs: route::dirs(root.path(), Some(&root.path().join("config"))),
        cap: 32_768,
        redactor: Redactor::default(),
    };
    (root, files)
}

fn drivers() -> IndexMap<DriverName, DriverDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().drivers
}

struct Port(std::path::PathBuf);

#[async_trait::async_trait]
impl RoutePort for Port {
    fn drivers(&self) -> IndexMap<DriverName, DriverDef> {
        drivers()
    }
    fn project(&self) -> Option<std::path::PathBuf> {
        Some(self.0.clone())
    }
    fn account(&self, _: &DriverName, _: ShiftId) -> (String, String) {
        ("anthropic".into(), "main".into())
    }
    async fn vendor(&self, _: VendorStop, _: &CancellationToken) -> Result<StopOutcome, HostError> {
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
        if let Ok(pulled) = r.ui.attach.next_stop(client, Instant::now()) {
            if let Some(token) = pulled["stop"]["token"].as_str() {
                return Some(token.to_owned());
            }
        }
    }
    None
}

fn done(r: &mut Rig, client: &str, token: &str) {
    r.ui.attach
        .stop_result(client, token, "done", "did it", Instant::now())
        .unwrap();
}

fn journal_of(root: &std::path::Path) -> Option<String> {
    std::fs::read_dir(root.join("runs"))
        .ok()?
        .flatten()
        .find_map(|e| e.file_name().into_string().ok())
}

#[tokio::test]
async fn pin_544_a_pinned_pane_follows_an_attached_run_by_its_id() {
    let wf: String = POOL
        .lines()
        .filter(|l| !l.starts_with("attach_to") && !l.starts_with("runtime"))
        .map(|l| match l.strip_prefix("driver = ") {
            Some(_) => format!("{l}\nruntime = \"attached\"\n"),
            None => format!("{l}\n"),
        })
        .collect::<String>()
        + "\n[limits]\nmax_parallel = 4\n";
    let (root, files) = project("pool-fanout", &wf);
    let mut app = session();
    with_drivers(&mut app, &["explore", "plan"]);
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

    let (bridge, mut rx) = mpsc::channel(16);
    let (tx, _msgs) = mpsc::channel(64);
    let orch = Orchestrator::new(Limits::default(), tx.clone());
    orch.set_roster(Roster::of(drivers().values()));
    let hooks = Arc::new(HookRunner::new(
        &Hooks::default(),
        vec![],
        root.path().to_path_buf(),
        "s".into(),
        None,
        None,
    ));
    let tool = RunRoute::new(
        orch,
        hooks,
        route::dirs(root.path(), None),
        Some(bridge),
        Some(RouteSchedule {
            root: root.path().join("runs"),
            grants: Mutex::new(None),
            by: "rom".into(),
            redactor: Redactor::new(),
            port: Arc::new(Port(root.path().to_path_buf())),
        }),
        Some(pool),
    );
    let cx = ToolCx {
        shift: ShiftId::new(),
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
    let mut journal = None;
    for _ in 0..50 {
        pump(&mut r, &mut rx).await;
        journal = journal_of(root.path());
        if journal.is_some() {
            break;
        }
    }
    let journal = journal.expect("the run kept a journal");
    pump(&mut r, &mut rx).await;

    command(&mut r, &format!("/route pin pool-fanout {journal}"), &files);
    assert!(r.ui.flow.as_ref().is_some_and(|f| f.pinned), "{}", r.text());
    assert_eq!(
        r.ui.flow.as_ref().and_then(|f| f.run.clone()),
        Some(journal.clone())
    );
    r.ui.refresh_flow();
    r.settle();
    let text = r.text();
    assert!(
        text.contains("◌ 4 queued") && !text.contains("✓ done"),
        "{text}"
    );

    let split = pull(&mut r, &mut rx, "claude-a")
        .await
        .expect("the first stop");
    r.ui.refresh_flow();
    r.settle();
    assert!(r.text().contains("● running on claude-a"), "{}", r.text());

    done(&mut r, "claude-a", &split);
    let lane = pull(&mut r, &mut rx, "claude-a").await.expect("a lane");
    r.ui.refresh_flow();
    r.settle();
    let text = r.text();
    assert!(text.contains("✓ done") && text.contains("● "), "{text}");
    done(&mut r, "claude-a", &lane);
    for _ in 0..3 {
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
    tokio::time::timeout(Duration::from_secs(20), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    r.ui.refresh_flow();
    r.settle();
    assert!(r.ui.flow.is_some());
    assert!(
        r.text().contains("✓ done") && r.text().contains("pinned"),
        "{}",
        r.text()
    );
}

fn attached_pool(wf: &str) -> String {
    wf.lines()
        .filter(|l| !l.starts_with("attach_to") && !l.starts_with("runtime"))
        .map(|l| match l.strip_prefix("driver = ") {
            Some(_) => format!("{l}\nruntime = \"attached\"\n"),
            None => format!("{l}\n"),
        })
        .collect::<String>()
        + "\n[limits]\nmax_parallel = 4\n"
}

#[tokio::test]
async fn pin_544_the_attached_run_id_itself_is_followed_and_a_lane_no_session_has_taken_is_queued()
{
    let (root, files) = project("pool-fanout", &attached_pool(POOL));
    let mut app = session();
    with_drivers(&mut app, &["explore", "plan"]);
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
                (Some(4242), Some("/work/a"), None, Some(1)),
                &[],
                None,
                now,
            )
            .unwrap();
    r.ui.attach
        .accept(asked["code"].as_str().unwrap(), now)
        .unwrap();

    let (bridge, mut rx) = mpsc::channel(16);
    let (tx, _msgs) = mpsc::channel(64);
    let orch = Orchestrator::new(Limits::default(), tx);
    orch.set_roster(Roster::of(drivers().values()));
    let hooks = Arc::new(HookRunner::new(
        &Hooks::default(),
        vec![],
        root.path().to_path_buf(),
        "s".into(),
        None,
        None,
    ));
    let tool = Arc::new(RunRoute::new(
        orch,
        hooks,
        route::dirs(root.path(), None),
        Some(bridge),
        Some(RouteSchedule {
            root: root.path().join("runs"),
            grants: Mutex::new(None),
            by: "rom".into(),
            redactor: Redactor::new(),
            port: Arc::new(Port(root.path().to_path_buf())),
        }),
        Some(pool),
    ));
    let token = CancellationToken::new();
    r.ui.leadless = Some((tool.clone(), token.clone()));
    let shift_id = tool
        .run_without_lead("pool-fanout", "x", &token)
        .to_string();
    let mut journal = None;
    for _ in 0..50 {
        pump(&mut r, &mut rx).await;
        journal = journal_of(root.path());
        if journal.is_some() {
            break;
        }
    }
    let journal = journal.expect("the run kept a journal");

    command(
        &mut r,
        &format!("/route pin pool-fanout {shift_id}"),
        &files,
    );
    assert_eq!(
        r.ui.flow.as_ref().and_then(|f| f.run.clone()),
        Some(journal),
        "{}",
        r.text()
    );

    let split = pull(&mut r, &mut rx, "claude-a")
        .await
        .expect("the first stop");
    r.ui.refresh_flow();
    r.settle();
    assert!(r.text().contains("● running on claude-a"), "{}", r.text());
    done(&mut r, "claude-a", &split);
    let lane = pull(&mut r, &mut rx, "claude-a").await.expect("a lane");
    r.ui.refresh_flow();
    r.settle();
    let text = r.text();
    assert!(
        text.contains("● 1 running") && text.contains("◌ 3 queued"),
        "{text}"
    );
    done(&mut r, "claude-a", &lane);
    for _ in 0..3 {
        let token = pull(&mut r, &mut rx, "claude-a").await.expect("a lane");
        done(&mut r, "claude-a", &token);
    }
    for _ in 0..100 {
        if tool.leadless_journeys()[0].state != "running" {
            break;
        }
        pump(&mut r, &mut rx).await;
        r.ui.attach.settle(Instant::now());
    }
    r.ui.refresh_flow();
    r.settle();
    assert!(
        r.text().contains("✓ done") && r.text().contains("pinned"),
        "{}",
        r.text()
    );
}

#[test]
fn pin_544_a_stop_shows_how_long_it_has_been_in_its_state_and_that_it_was_retried() {
    let mut app = session();
    with_drivers(&mut app, &["explore"]);
    let mut r = Rig::new(app, (170, 30), Theme::recording());
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        - 125_000;
    let flow = serde_json::json!({
        "name": "retry-demo",
        "pin": true,
        "state": "running",
        "stops": [
            {"key": "a", "driver": "explore", "model": "inherit", "status": "running", "session": "claude-a", "since_ms": since, "attempts": 3},
            {"key": "b", "driver": "explore", "model": "inherit", "status": "queued", "since_ms": since, "attempts": 1}
        ],
        "connections": [{"from": "a", "to": "b"}],
        "groups": [],
        "path": [0, 1]
    });
    r.ui.open_flow(&flow, None);
    r.settle();
    let text = r.text();
    assert!(
        text.contains("running on claude-a") && text.contains("2m"),
        "{text}"
    );
    assert!(text.contains("retried 2"), "{text}");
    assert!(
        !text.contains("retried 0") && !text.contains("retried 1"),
        "{text}"
    );
}
