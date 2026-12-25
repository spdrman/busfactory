//! #479 (J8): `route plan` says how many attached sessions the plan needs at its widest point and
//! how many are attached right now.

mod common;
use busfactory_testkit::xdg_temp;
use common::{busfactory, stderr};

fn install(home: &std::path::Path) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = home.join("proj/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        root.join("fixtures/routes/attached/pool-fanout.toml"),
        dir.join("pool-fanout.toml"),
    )
    .unwrap();
}

#[test]
fn j479_plan_reports_needed_and_available_sessions() {
    let home = xdg_temp();
    let h = home.path();
    install(h);
    let wf = h.join("proj/.busfactory/routes/pool-fanout.toml");
    let mut body = std::fs::read_to_string(&wf).unwrap();
    body.push_str("\n[limits]\nmax_parallel = 4\n");
    std::fs::write(&wf, body).unwrap();
    let out = busfactory(
        h,
        &[
            "route",
            "plan",
            "pool-fanout",
            "--dry-run",
            "--attached-now",
            "2",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        text.contains("needs 4 attached sessions at its widest point"),
        "{text}"
    );
    assert!(text.contains("2 attached now"), "{text}{}", stderr(&out));
    assert!(text.contains("2 short"), "{text}");
    let json = busfactory(
        h,
        &[
            "--json",
            "route",
            "plan",
            "pool-fanout",
            "--dry-run",
            "--attached-now",
            "2",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(v["attached_sessions"]["needed"], 4);
    assert_eq!(v["attached_sessions"]["available"], 2);
}

// ---- the pool is driven: a real route, two accepted sessions (#479, J8) ----

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::attach::{Attachments, Dispatch};
use busfactory_core::attach_pool::{Shared, State};
use busfactory_core::config::Hooks;
use busfactory_core::driver::discover::discover;
use busfactory_core::route::host::{RoutePort, RouteSchedule, VendorStop};
use busfactory_core::route::{HostError, StopOutcome};
use busfactory_core::tool::Tool;
use busfactory_core::tools::RunRoute;
use busfactory_core::{
    DriverDef, DriverName, HookRunner, Limits, Orchestrator, Redactor, Roster, ShiftId, ToolCx,
    ToolLimits,
};
use indexmap::IndexMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const FOUR_LANES: &str = r#"name = "fan"
description = "four lanes, each on an attached session"

[limits]
max_parallel = 4

[[stop]]
id = "split"
driver = "explore"
runtime = "attached"
prompt = "Split: {{input}}"

[[stop]]
id = "a"
driver = "explore"
runtime = "attached"
prompt = "Lane A of: {{input}}"

[[stop]]
id = "b"
driver = "explore"
runtime = "attached"
prompt = "Lane B of: {{input}}"

[[stop]]
id = "c"
driver = "explore"
runtime = "attached"
prompt = "Lane C of: {{input}}"

[[stop]]
id = "d"
driver = "explore"
runtime = "attached"
prompt = "Lane D of: {{input}}"

[[connection]]
from = "split"
to = "a"

[[connection]]
from = "split"
to = "b"

[[connection]]
from = "split"
to = "c"

[[connection]]
from = "split"
to = "d"
"#;

// Stops with no routes run one after the other, so the four lanes hang off a root stop.
const ONE_LANE: &str = r#"name = "fan"
description = "one lane on an attached session"

[[stop]]
id = "a"
driver = "explore"
runtime = "attached"
prompt = "Lane A of: {{input}}"
"#;

fn drivers() -> IndexMap<DriverName, DriverDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().drivers
}

struct Port;

#[async_trait::async_trait]
impl RoutePort for Port {
    fn drivers(&self) -> IndexMap<DriverName, DriverDef> {
        drivers()
    }
    fn account(&self, _: &DriverName, _: ShiftId) -> (String, String) {
        ("anthropic".into(), "main".into())
    }
    async fn vendor(&self, _: VendorStop, _: &CancellationToken) -> Result<StopOutcome, HostError> {
        Err(HostError::Failed("no vendor CLI in this test".into()))
    }
}

/// A client asks to attach and the keyboard accepts: the J9 path, with the code the keyboard sees.
fn accept(att: &mut Attachments, client: &str, cwd: &str) {
    let now = Instant::now();
    let asked = att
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
    att.accept(asked["code"].as_str().unwrap(), now).unwrap();
}

/// When a fake client leaves: right after it pulls a stop, right after it answers one, or before the
/// stop the pool placed on it is handed over.
#[derive(Clone, Copy, PartialEq)]
enum Leaves {
    OnPull,
    AfterAnswer,
    BeforeStop,
}

/// What the fake sessions did: who pulled which prompt, and how many stops ran at once.
#[derive(Default)]
struct Seen {
    pulled: Vec<(String, String)>,
    most_at_once: usize,
    most_on_one: usize,
}

/// The session's loop in miniature: it owns the registry, answers the route's dispatches, and
/// plays the driver of each client. A client in `leaves` disconnects when it says.
fn sessions(
    mut att: Attachments,
    mut rx: mpsc::Receiver<Dispatch>,
    clients: &'static [&'static str],
    leaves: &'static [(&'static str, Leaves)],
) -> tokio::task::JoinHandle<(Attachments, Seen)> {
    let leaves_at = move |client: &str, when: Leaves| leaves.contains(&(client, when));
    tokio::spawn(async move {
        let mut seen = Seen::default();
        // (client, token, answers at)
        let mut working: Vec<(String, String, Instant)> = Vec::new();
        let mut gone: Vec<&str> = Vec::new();
        let mut tick = tokio::time::interval(Duration::from_millis(5));
        loop {
            tokio::select! {
                ask = rx.recv() => match ask {
                    Some(ask) => {
                        if let Dispatch::Stop { session: Some(s), .. } = &ask {
                            if let Some(c) = clients.iter().find(|c| *c == s && leaves_at(c, Leaves::BeforeStop) && !gone.contains(c)) {
                                gone.push(c);
                                att.detach(c);
                            }
                        }
                        att.handle(ask, Instant::now());
                    }
                    None => break,
                },
                _ = tick.tick() => {}
            }
            let now = Instant::now();
            let mut i = 0;
            while i < working.len() {
                if working[i].2 <= now {
                    let (client, token, _) = working.remove(i);
                    att.stop_result(
                        &client,
                        &token,
                        "done",
                        &format!("lane done on {client}"),
                        now,
                    )
                    .unwrap();
                    if let Some(c) = clients
                        .iter()
                        .find(|c| **c == client && leaves_at(c, Leaves::AfterAnswer))
                    {
                        // The answer is out and the session goes before the route's task runs.
                        att.settle(now);
                        gone.push(c);
                        att.detach(c);
                    }
                } else {
                    i += 1;
                }
            }
            att.settle(now);
            for client in clients {
                if gone.contains(client) || working.iter().any(|w| w.0 == *client) {
                    continue;
                }
                let Ok(pulled) = att.next_stop(client, now) else {
                    continue;
                };
                let Some(prompt) = pulled["stop"]["prompt"].as_str() else {
                    continue;
                };
                seen.pulled.push(((*client).to_owned(), prompt.to_owned()));
                if leaves_at(client, Leaves::OnPull) {
                    gone.push(client);
                    att.detach(client);
                    att.settle(now);
                    continue;
                }
                let token = pulled["stop"]["token"].as_str().unwrap().to_owned();
                working.push(((*client).to_owned(), token, now + Duration::from_millis(40)));
                seen.most_at_once = seen.most_at_once.max(working.len());
                let mine = working.iter().filter(|w| w.0 == *client).count();
                seen.most_on_one = seen.most_on_one.max(mine);
            }
        }
        (att, seen)
    })
}

fn tool_for(
    wf: &str,
    bridge: mpsc::Sender<Dispatch>,
    pool: Arc<Shared>,
) -> (RunRoute, ToolCx, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let wfs = dir.path().join(".busfactory/routes");
    std::fs::create_dir_all(&wfs).unwrap();
    std::fs::write(wfs.join("fan.toml"), wf).unwrap();
    let (tx, _rx) = mpsc::channel(64);
    let orch = Orchestrator::new(Limits::default(), tx.clone());
    orch.set_roster(Roster::of(drivers().values()));
    let hooks = Arc::new(HookRunner::new(
        &Hooks::default(),
        vec![],
        dir.path().to_path_buf(),
        "s".into(),
        None,
        None,
    ));
    let timetable = RouteSchedule {
        root: dir.path().join("runs"),
        grants: Mutex::new(None),
        by: "rom".into(),
        redactor: Redactor::new(),
        port: Arc::new(Port),
    };
    let tool = RunRoute::new(
        orch,
        hooks,
        busfactory_core::route::dirs(dir.path(), None),
        Some(bridge),
        Some(timetable),
        Some(pool),
    );
    let cx = ToolCx {
        shift: ShiftId::new(),
        cwd: dir.path().to_path_buf(),
        cancel: CancellationToken::new(),
        limits: ToolLimits::default(),
        tx,
        memory: None,
    };
    (tool, cx, dir)
}

/// Two clients accepted through the J9 path, the pool the run shares with the registry, and the
/// loop that plays both of them.
fn two_sessions(
    cap: usize,
    leaves: &'static [(&'static str, Leaves)],
    wf: &str,
) -> (
    RunRoute,
    ToolCx,
    tempfile::TempDir,
    Arc<Shared>,
    tokio::task::JoinHandle<(Attachments, Seen)>,
) {
    let pool = Arc::new(Shared::new(cap));
    let mut att = Attachments::new(true, false);
    att.set_pool(pool.clone());
    accept(&mut att, "claude-a", "/work/a");
    accept(&mut att, "claude-b", "/work/b");
    let (tx, rx) = mpsc::channel(16);
    let looped = sessions(att, rx, &["claude-a", "claude-b"], leaves);
    let (tool, cx, dir) = tool_for(wf, tx, pool.clone());
    (tool, cx, dir, pool, looped)
}

#[tokio::test]
async fn j479_four_parallel_attached_stops_on_two_sessions_finish_in_turn() {
    let (tool, cx, _dir, pool, looped) = two_sessions(8, &[], FOUR_LANES);
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        tool.call(
            &cx,
            serde_json::json!({"name": "fan", "input": "the login bug"}),
        ),
    )
    .await
    .expect("the run did not finish")
    .unwrap();
    assert!(
        out.content.contains("completed, 5 stops"),
        "{}",
        out.content
    );
    drop(tool);
    let (_att, seen) = looped.await.unwrap();
    assert_eq!(seen.pulled.len(), 5, "{:?}", seen.pulled);
    for lane in ["Lane A", "Lane B", "Lane C", "Lane D"] {
        assert_eq!(
            seen.pulled.iter().filter(|p| p.1.starts_with(lane)).count(),
            1,
            "{lane}: {:?}",
            seen.pulled
        );
    }
    for client in ["claude-a", "claude-b"] {
        assert!(
            seen.pulled.iter().any(|p| p.0 == client),
            "{client} was given nothing: {:?}",
            seen.pulled
        );
    }
    assert_eq!(seen.most_on_one, 1, "a session holds one stop at a time");
    assert_eq!(
        seen.most_at_once, 2,
        "two sessions run two stops together, the rest wait their turn"
    );
    let rows = pool.with(|p| p.rows());
    assert_eq!(rows.len(), 5);
    assert!(
        rows.iter()
            .all(|r| r.state == State::Done && r.attempts == 1),
        "{rows:?}"
    );
}

#[tokio::test]
async fn j479_a_dropped_sessions_stop_is_retried_on_another_session_exactly_once() {
    // claude-a disconnects as soon as it has pulled the stop: the stop goes to claude-b, once.
    let (tool, cx, _dir, pool, looped) = two_sessions(8, &[("claude-a", Leaves::OnPull)], ONE_LANE);
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})),
    )
    .await
    .expect("the run did not finish")
    .unwrap();
    assert!(
        out.content.contains("completed, 1 stops"),
        "{}",
        out.content
    );
    drop(tool);
    let (att, seen) = looped.await.unwrap();
    let who: Vec<&str> = seen.pulled.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(
        who,
        ["claude-a", "claude-b"],
        "one try on the session that dropped, one retry on the other"
    );
    let rows = pool.with(|p| p.rows());
    assert_eq!(
        (rows[0].state, rows[0].attempts, rows[0].session.as_deref()),
        (State::Done, 2, Some("claude-b")),
        "{rows:?}"
    );
    assert_eq!(
        pool.with(|p| p.sessions().len()),
        1,
        "the dropped session left the pool"
    );
    assert!(att.attached().is_some_and(|(_, c)| c == "claude-b"));

    // Both drop: the stop has had its one retry, so it fails and nothing tries a third time.
    let (tool, cx, _dir, pool, looped) = two_sessions(
        8,
        &[("claude-a", Leaves::OnPull), ("claude-b", Leaves::OnPull)],
        ONE_LANE,
    );
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})),
    )
    .await
    .expect("the run did not finish")
    .unwrap();
    assert!(!out.content.contains("completed"), "{}", out.content);
    drop(tool);
    let (_att, seen) = looped.await.unwrap();
    assert_eq!(seen.pulled.len(), 2, "{:?}", seen.pulled);
    assert_eq!(pool.with(|p| p.rows())[0].state, State::Failed);
}

#[tokio::test]
async fn j479_max_concurrent_runs_still_caps_attached_stops() {
    // The pool's cap is the run cap: one attached stop at a time, though two sessions are free.
    let (tool, cx, _dir, _pool, looped) = two_sessions(1, &[], FOUR_LANES);
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})),
    )
    .await
    .expect("the run did not finish")
    .unwrap();
    assert!(
        out.content.contains("completed, 5 stops"),
        "{}",
        out.content
    );
    drop(tool);
    let (_att, seen) = looped.await.unwrap();
    assert_eq!(seen.pulled.len(), 5);
    assert_eq!(
        seen.most_at_once, 1,
        "the cap of 1 holds across both sessions"
    );
}

#[tokio::test]
async fn j479_a_stop_that_finished_is_not_run_again_when_its_session_leaves_before_the_run_notices()
{
    let (tool, cx, _dir, pool, looped) =
        two_sessions(8, &[("claude-a", Leaves::AfterAnswer)], ONE_LANE);
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})),
    )
    .await
    .expect("the run did not finish")
    .unwrap();
    assert!(
        out.content.contains("completed, 1 stops"),
        "{}",
        out.content
    );
    drop(tool);
    let (_att, seen) = looped.await.unwrap();
    let who: Vec<&str> = seen.pulled.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(
        who,
        ["claude-a"],
        "the stop ended Done on claude-a and ran nowhere else"
    );
    let rows = pool.with(|p| p.rows());
    assert_eq!(
        (rows[0].state, rows[0].attempts),
        (State::Done, 1),
        "{rows:?}"
    );
}

#[tokio::test]
async fn j479_a_session_that_leaves_before_it_gets_its_stop_still_has_the_one_retry() {
    let (tool, cx, _dir, pool, looped) =
        two_sessions(8, &[("claude-a", Leaves::BeforeStop)], ONE_LANE);
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})),
    )
    .await
    .expect("the run did not finish")
    .unwrap();
    assert!(
        out.content.contains("completed, 1 stops"),
        "{}",
        out.content
    );
    drop(tool);
    let (_att, seen) = looped.await.unwrap();
    let who: Vec<&str> = seen.pulled.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(
        who,
        ["claude-b"],
        "claude-a never got the stop, claude-b took the retry"
    );
    let rows = pool.with(|p| p.rows());
    assert_eq!(
        (rows[0].state, rows[0].attempts, rows[0].session.as_deref()),
        (State::Done, 2, Some("claude-b")),
        "{rows:?}"
    );
}

#[test]
fn j479_plan_needed_is_capped_by_max_parallel() {
    let home = xdg_temp();
    let h = home.path();
    install(h);
    // The fixture has no [limits], so the run takes one lane at a time: one session is enough.
    let json = busfactory(h, &["--json", "route", "plan", "pool-fanout", "--dry-run"]);
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(v["attached_sessions"]["needed"], 1, "{v}");
    assert_eq!(v["attached_sessions"]["widest"], 4, "{v}");
    let text = busfactory(h, &["route", "plan", "pool-fanout", "--dry-run"]);
    let text = String::from_utf8_lossy(&text.stdout).to_string();
    assert!(
        text.contains("4 wide") && text.contains("max_parallel 1"),
        "{text}"
    );
    let wf = h.join("proj/.busfactory/routes/pool-fanout.toml");
    let mut body = std::fs::read_to_string(&wf).unwrap();
    body.push_str("\n[limits]\nmax_parallel = 4\n");
    std::fs::write(&wf, body).unwrap();
    let json = busfactory(h, &["--json", "route", "plan", "pool-fanout", "--dry-run"]);
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(v["attached_sessions"]["needed"], 4, "{v}");
}

#[test]
fn j479_plan_reads_the_attached_count_from_a_live_session() {
    use busfactory_control::{private_dir, runtime_dir, Endpoint};
    use busfactory_core::remote::{Ask, Remote};
    let home = xdg_temp();
    let h = home.path();
    install(h);
    let run = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    let dir = runtime_dir(Some(run.path().as_os_str()), run.path(), run.path());
    private_dir(&dir).unwrap();
    let info = serde_json::json!({"id": "01JCJ479000000000000000001", "cwd": "~/app", "lead": "lead", "model": "sonnet", "started": "2026-11-14T10:00:00Z"});
    let mut ep = Endpoint::open(&dir, "01JCJ479000000000000000001", &info).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, mut rx) = mpsc::channel::<Remote>(16);
    rt.spawn(async move {
        while let Some(event) = rx.recv().await {
            if let Remote::Call {
                ask: Ask::Status,
                reply,
                ..
            } = event
            {
                let _ = reply.send(Ok(
                    serde_json::json!({"attached_sessions": 2, "attached_capacity": 2}),
                ));
            }
        }
    });
    let _guard = rt.enter();
    ep.serve(tx, Redactor::new()).unwrap();
    let out = common::command(h)
        .args(["route", "plan", "pool-fanout", "--dry-run"])
        .env("XDG_RUNTIME_DIR", run.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("2 attached now"), "{text}");
    // --attached-now still wins.
    let out = common::command(h)
        .args([
            "route",
            "plan",
            "pool-fanout",
            "--dry-run",
            "--attached-now",
            "3",
        ])
        .env("XDG_RUNTIME_DIR", run.path())
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("3 attached now"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn j532_plan_counts_the_capacity_of_the_attached_sessions_not_their_number() {
    use busfactory_control::{private_dir, runtime_dir, Endpoint};
    use busfactory_core::remote::{Ask, Remote};
    let home = xdg_temp();
    let h = home.path();
    install(h);
    let run = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    let dir = runtime_dir(Some(run.path().as_os_str()), run.path(), run.path());
    private_dir(&dir).unwrap();
    let info = serde_json::json!({"id": "01JCJ532000000000000000001", "cwd": "~/app", "lead": "lead", "model": "sonnet", "started": "2026-11-14T10:00:00Z"});
    let mut ep = Endpoint::open(&dir, "01JCJ532000000000000000001", &info).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, mut rx) = mpsc::channel::<Remote>(16);
    rt.spawn(async move {
        while let Some(event) = rx.recv().await {
            if let Remote::Call {
                ask: Ask::Status,
                reply,
                ..
            } = event
            {
                let _ = reply.send(Ok(
                    serde_json::json!({"attached_sessions": 1, "attached_capacity": 4}),
                ));
            }
        }
    });
    let _guard = rt.enter();
    ep.serve(tx, Redactor::new()).unwrap();
    let out = common::command(h)
        .args(["route", "plan", "pool-fanout", "--dry-run"])
        .env("XDG_RUNTIME_DIR", run.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("4 attached now"), "{text}");
    assert!(
        !text.contains("short"),
        "one session that holds four stops is enough: {text}"
    );
}
