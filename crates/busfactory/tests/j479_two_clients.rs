//! #479 (J8) over a real socket: two clients stay connected to the session's control endpoint at
//! once, each under its own name, and a workflow's attached steps run on both. The endpoint is the
//! shipped one; behind it is the session's loop in miniature (the registry, the pool, the
//! keyboard's accept). The clients are two `Link`s, the way two `busfactory mcp` processes talk.
#![cfg(unix)]

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_control::{private_dir, runtime_dir, Endpoint, Link};
use busfactory_core::agent::discover::discover;
use busfactory_core::attach::{Attachments, Dispatch};
use busfactory_core::attach_pool::{Shared, State};
use busfactory_core::config::Hooks;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::tool::Tool;
use busfactory_core::tools::RunWorkflow;
use busfactory_core::workflow::host::{Schedule, SchedulePort, VendorStep};
use busfactory_core::workflow::{HostError, StepOutcome};
use busfactory_core::{
    AgentDef, AgentName, HookRunner, Limits, Orchestrator, Redactor, Roster, RunId, ToolCx,
    ToolLimits,
};
use busfactory_mcp::SessionLink;
use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use common::{busfactory, stderr};
use indexmap::IndexMap;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// How long a fake client works on a step: longer than its poll interval, so two clients are
/// always holding a step together when the pool has two to give.
const WORK: Duration = Duration::from_millis(400);

const FANOUT: &str = include_str!("../../../fixtures/workflows/attached/pool-fanout.toml");

const ONE_LANE: &str = r#"name = "fan"
description = "one lane on an attached session"

[[step]]
id = "a"
agent = "explore"
runtime = "attached"
prompt = "Lane A of: {{input}}"
"#;

const OPUS_LANE: &str = r#"name = "fan"
description = "one lane that needs an opus session"

[[step]]
id = "a"
agent = "explore"
runtime = "attached"
attach_to = "model:opus"
prompt = "Lane A of: {{input}}"
"#;

/// What the session saw on its socket and what its clients did with the steps.
#[derive(Default)]
struct Seen {
    open: usize,
    most_open: usize,
    connected: Vec<String>,
    /// (client, prompt), in the order the steps were pulled.
    pulled: Vec<(String, String)>,
    /// Steps pulled and not answered yet: (client, token).
    working: Vec<(String, String)>,
    most_at_once: usize,
    most_on_one: usize,
}

/// The session's loop in miniature: it owns the registry, answers the socket's calls and the
/// workflow's dispatches, and plays the keyboard (it types every code it is shown).
async fn session_loop(
    mut att: Attachments,
    mut remote: mpsc::Receiver<Remote>,
    mut dispatch: mpsc::Receiver<Dispatch>,
    seen: Arc<Mutex<Seen>>,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    loop {
        tokio::select! {
            Some(event) = remote.recv() => match event {
                Remote::Connected { client } => {
                    let mut s = seen.lock().unwrap();
                    s.open += 1;
                    s.most_open = s.most_open.max(s.open);
                    s.connected.push(client);
                }
                Remote::Disconnected { client } => {
                    {
                        let mut s = seen.lock().unwrap();
                        s.open -= 1;
                        s.working.retain(|w| w.0 != client);
                    }
                    att.detach(&client);
                }
                Remote::Controls { .. } => {}
                Remote::Call { client, ask, reply } => {
                    let client = client.as_str();
                    let now = Instant::now();
                    let out = match ask {
                        Ask::Attach { label, lineage, pid, cwd, requires, model, claim, capacity } => {
                            att.request_attach(client, label.as_deref(), &lineage, (pid, cwd.as_deref(), model.as_deref(), capacity), &requires, claim.as_deref(), now)
                        }
                        Ask::Resume { token } => att.resume(client, &token, now),
                        Ask::NextStep => att.next_step(client, now).inspect(|out| {
                            if let Some(step) = out["step"].as_object() {
                                let mut s = seen.lock().unwrap();
                                s.pulled.push((client.to_owned(), step["prompt"].as_str().unwrap().to_owned()));
                                s.working.push((client.to_owned(), step["token"].as_str().unwrap().to_owned()));
                                s.most_at_once = s.most_at_once.max(s.working.len());
                                let mine = s.working.iter().filter(|w| w.0 == client).count();
                                s.most_on_one = s.most_on_one.max(mine);
                            }
                        }),
                        Ask::StepResult { token, status, summary, .. } => {
                            seen.lock().unwrap().working.retain(|w| w.1 != token);
                            att.step_result(client, &token, &status, &summary, now)
                        }
                        Ask::Status => Ok(att.status()),
                        _ => Ok(json!({})),
                    };
                    let _ = reply.send(out);
                }
            },
            Some(ask) = dispatch.recv() => { att.handle(ask, Instant::now()); }
            _ = tick.tick() => {}
        }
        let now = Instant::now();
        // The keyboard accepts each client that asks, with the code on screen.
        if let Some(w) = att.waiting() {
            let _ = att.accept(&w.code, now);
        }
        att.settle(now);
    }
}

struct Rig {
    _home: busfactory_testkit::Xdg,
    run: tempfile::TempDir,
    dir: PathBuf,
    _ep: Endpoint,
    pool: Arc<Shared>,
    seen: Arc<Mutex<Seen>>,
    dispatch: mpsc::Sender<Dispatch>,
    looped: tokio::task::JoinHandle<()>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.looped.abort();
    }
}

/// A live session with a real endpoint, and a loop behind it.
fn rig(cap: usize) -> Rig {
    let home = xdg_temp();
    let run = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    let dir = runtime_dir(Some(run.path().as_os_str()), run.path(), run.path());
    private_dir(&dir).unwrap();
    let info = json!({"id": "01JCJ479000000000000000000", "cwd": "~/app", "lead": "lead", "model": "sonnet", "started": "2026-11-14T10:00:00Z"});
    let mut ep = Endpoint::open(&dir, "01JCJ479000000000000000000", &info).unwrap();
    let pool = Arc::new(Shared::new(cap));
    let mut att = Attachments::new(true, false);
    att.set_pool(pool.clone());
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let (tx, rx) = mpsc::channel(64);
    let (dispatch, dispatched) = mpsc::channel(16);
    let looped = tokio::spawn(session_loop(att, rx, dispatched, seen.clone()));
    ep.serve(tx, Redactor::new()).unwrap();
    Rig {
        _home: home,
        run,
        dir,
        _ep: ep,
        pool,
        seen,
        dispatch,
        looped,
    }
}

/// One client: attaches under `name` (declaring `model`), then pulls steps and answers each after
/// `work`. With `drop_on_pull` it leaves as soon as it has pulled a step, without answering.
fn agent(
    dir: PathBuf,
    name: &'static str,
    model: Option<&'static str>,
    work: Duration,
    drop_on_pull: bool,
    go: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let link = Link::new(dir, None);
        loop {
            // A rate-limit answer is waited out: a client that returned here would close its connection
            // and leave the pool, which is how a slow host used to fail these tests.
            match link.call(name, json!({"op": "attach", "label": name, "cwd": format!("/work/{name}"), "model": model})) {
                Ok(out) if out["status"] == "attached" => break,
                Err(e) if !e.contains("rate limit") => panic!("{name}: {e}"),
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        while !go.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        while !stop.load(Ordering::SeqCst) {
            let pulled = match link.call(name, json!({"op": "next_step"})) {
                Ok(p) => p,
                Err(e) if e.contains("rate limit") => {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                Err(_) => return,
            };
            let Some(token) = pulled["step"]["token"].as_str() else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            if drop_on_pull {
                return;
            }
            std::thread::sleep(work);
            let _ = link.call(name, json!({"op": "step_result", "token": token, "status": "done", "summary": format!("lane done on {name}")}));
        }
    })
}

fn agents() -> IndexMap<AgentName, AgentDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().agents
}

struct Port;

#[async_trait::async_trait]
impl SchedulePort for Port {
    fn agents(&self) -> IndexMap<AgentName, AgentDef> {
        agents()
    }
    fn account(&self, _: &AgentName, _: RunId) -> (String, String) {
        ("anthropic".into(), "main".into())
    }
    async fn vendor(&self, _: VendorStep, _: &CancellationToken) -> Result<StepOutcome, HostError> {
        Err(HostError::Failed("no vendor CLI in this test".into()))
    }
}

fn tool_for(
    wf: &str,
    bridge: mpsc::Sender<Dispatch>,
    pool: Arc<Shared>,
) -> (RunWorkflow, ToolCx, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let wfs = dir.path().join(".busfactory/workflows");
    std::fs::create_dir_all(&wfs).unwrap();
    std::fs::write(wfs.join("fan.toml"), wf).unwrap();
    let (tx, _rx) = mpsc::channel(64);
    let orch = Orchestrator::new(Limits::default(), tx.clone());
    orch.set_roster(Roster::of(agents().values()));
    let hooks = Arc::new(HookRunner::new(
        &Hooks::default(),
        vec![],
        dir.path().to_path_buf(),
        "s".into(),
        None,
        None,
    ));
    let schedule = Schedule {
        root: dir.path().join("runs"),
        grants: Mutex::new(None),
        by: "rom".into(),
        redactor: Redactor::new(),
        port: Arc::new(Port),
    };
    let tool = RunWorkflow::new(
        orch,
        hooks,
        busfactory_core::workflow::dirs(dir.path(), None),
        Some(bridge),
        Some(schedule),
        Some(pool),
    );
    let cx = ToolCx {
        run: RunId::new(),
        cwd: dir.path().to_path_buf(),
        cancel: CancellationToken::new(),
        limits: ToolLimits::default(),
        tx,
        memory: None,
    };
    (tool, cx, dir)
}

/// Waits until `n` sessions are in the pool (the keyboard accepted them).
async fn pooled(rig: &Rig, n: usize) {
    for _ in 0..3000 {
        if rig.pool.with(|p| p.sessions().len()) == n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "{n} sessions never reached the pool: {:?}",
        rig.pool.with(|p| p.sessions().to_vec())
    );
}

struct Clients {
    stop: Arc<AtomicBool>,
    go: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

/// Starts claude-a, waits for the pool to have it, then claude-b, so the first session is always a.
async fn two_clients(rig: &Rig, models: [Option<&'static str>; 2], drop_a: bool) -> Clients {
    let (stop, go) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let mut threads = vec![agent(
        rig.dir.clone(),
        "claude-a",
        models[0],
        WORK,
        drop_a,
        go.clone(),
        stop.clone(),
    )];
    pooled(rig, 1).await;
    threads.push(agent(
        rig.dir.clone(),
        "claude-b",
        models[1],
        WORK,
        false,
        go.clone(),
        stop.clone(),
    ));
    pooled(rig, 2).await;
    Clients { stop, go, threads }
}

impl Clients {
    fn end(self) {
        self.stop.store(true, Ordering::SeqCst);
        self.go.store(true, Ordering::SeqCst);
        for t in self.threads {
            let _ = t.join();
        }
    }
}

async fn run_fan(tool: &RunWorkflow, cx: &ToolCx) -> String {
    tokio::time::timeout(
        Duration::from_secs(30),
        tool.call(cx, json!({"name": "fan", "input": "the login bug"})),
    )
    .await
    .expect("the run did not finish")
    .map(|o| o.content)
    .unwrap_or_else(|e| format!("{e:?}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn j479_two_real_clients_run_four_attached_steps_two_at_a_time() {
    let rig = rig(8);
    let clients = two_clients(&rig, [None, None], false).await;
    // The fixture's four lanes, run on the two sessions this test has: its `split` step is an attached
    // step too (no vendor CLI here), its lanes name no session (the fixture's `workspace-*` and
    // `model:opus` patterns are for the model test), and four of them may run at once.
    let mut fanout = String::new();
    for line in FANOUT.lines().filter(|l| !l.starts_with("attach_to")) {
        fanout.push_str(&line.replace(
            "agent = \"plan\"",
            "agent = \"explore\"\nruntime = \"attached\"",
        ));
        fanout.push('\n');
    }
    fanout.push_str("\n[limits]\nmax_parallel = 4\n");
    let (tool, cx, _dir) = tool_for(&fanout, rig.dispatch.clone(), rig.pool.clone());
    clients.go.store(true, Ordering::SeqCst);
    let content = run_fan(&tool, &cx).await;
    assert!(content.contains("completed, 5 steps"), "{content}");
    {
        let s = rig.seen.lock().unwrap();
        assert_eq!(
            s.open, 2,
            "both connections are still open: {:?}",
            s.connected
        );
        assert_eq!(s.most_open, 2, "two connections were open at once");
        assert_eq!(
            s.most_at_once, 2,
            "two sessions run two steps together, the rest wait: {:?}",
            s.pulled
        );
        assert_eq!(s.most_on_one, 1, "a session holds one step at a time");
        for lane in ["Lane A", "Lane B", "Lane C", "Lane D"] {
            assert_eq!(
                s.pulled.iter().filter(|p| p.1.starts_with(lane)).count(),
                1,
                "{lane}: {:?}",
                s.pulled
            );
        }
        for client in ["claude-a", "claude-b"] {
            assert!(
                s.pulled.iter().any(|p| p.0 == client),
                "{client} was given nothing: {:?}",
                s.pulled
            );
        }
    }
    let rows = rig.pool.with(|p| p.rows());
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert!(
        rows.iter()
            .all(|r| r.state == State::Done && r.attempts == 1),
        "{rows:?}"
    );
    clients.end();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn j479_a_real_client_that_drops_mid_step_is_retried_on_the_other_exactly_once() {
    let rig = rig(8);
    // The step is placed on claude-a, the first session in the pool; claude-a drops the stream after the pull.
    let clients = two_clients(&rig, [None, None], true).await;
    let (tool, cx, _dir) = tool_for(ONE_LANE, rig.dispatch.clone(), rig.pool.clone());
    clients.go.store(true, Ordering::SeqCst);
    let content = run_fan(&tool, &cx).await;
    assert!(content.contains("completed, 1 steps"), "{content}");
    let who: Vec<String> = rig
        .seen
        .lock()
        .unwrap()
        .pulled
        .iter()
        .map(|p| p.0.clone())
        .collect();
    assert_eq!(
        who,
        ["claude-a", "claude-b"],
        "one try on the client that dropped, one retry on the other"
    );
    let rows = rig.pool.with(|p| p.rows());
    assert_eq!(
        (rows[0].state, rows[0].attempts, rows[0].session.as_deref()),
        (State::Done, 2, Some("claude-b")),
        "{rows:?}"
    );
    assert_eq!(
        rig.pool.with(|p| p.sessions().len()),
        1,
        "the dropped client left the pool"
    );
    clients.end();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn j479_attach_to_model_matches_what_the_attach_request_named() {
    // The accept prompt says what the client declared, and the pool remembers it.
    let mut att = Attachments::new(true, false);
    let now = Instant::now();
    let asked = att
        .request_attach(
            "claude-b",
            None,
            &[],
            (Some(4242), Some("/work/b"), Some("opus"), None),
            &[],
            None,
            now,
        )
        .unwrap();
    let banner = att.banner().unwrap();
    assert!(
        banner.contains("opus") && banner.contains("declared by the client"),
        "{banner}"
    );
    att.accept(asked["code"].as_str().unwrap(), now).unwrap();

    // Over the socket: claude-a runs on sonnet, claude-b on opus, and the step wants opus.
    let rig = rig(8);
    let clients = two_clients(&rig, [Some("sonnet"), Some("opus")], false).await;
    let models: Vec<(String, String)> = rig.pool.with(|p| {
        p.sessions()
            .iter()
            .map(|s| (s.name.clone(), s.model.clone()))
            .collect()
    });
    assert_eq!(
        models,
        [
            ("claude-a".to_owned(), "sonnet".to_owned()),
            ("claude-b".to_owned(), "opus".to_owned())
        ]
    );
    let (tool, cx, _dir) = tool_for(OPUS_LANE, rig.dispatch.clone(), rig.pool.clone());
    clients.go.store(true, Ordering::SeqCst);
    let content = run_fan(&tool, &cx).await;
    assert!(content.contains("completed, 1 steps"), "{content}");
    let who: Vec<String> = rig
        .seen
        .lock()
        .unwrap()
        .pulled
        .iter()
        .map(|p| p.0.clone())
        .collect();
    assert_eq!(
        who,
        ["claude-b"],
        "only the opus session was given the opus step"
    );
    assert_eq!(
        rig.pool.with(|p| p.rows())[0].session.as_deref(),
        Some("claude-b")
    );
    clients.end();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn j479_finished_rows_are_pruned_when_the_next_run_starts() {
    let rig = rig(8);
    let clients = two_clients(&rig, [None, None], false).await;
    let (tool, cx, _dir) = tool_for(ONE_LANE, rig.dispatch.clone(), rig.pool.clone());
    clients.go.store(true, Ordering::SeqCst);
    for _ in 0..3 {
        let content = run_fan(&tool, &cx).await;
        assert!(content.contains("completed, 1 steps"), "{content}");
        let rows = rig.pool.with(|p| p.rows());
        assert_eq!(rows.len(), 1, "only the last run's row is kept: {rows:?}");
        assert_eq!(rows[0].state, State::Done);
    }
    clients.end();
}

#[test]
fn j479_a_headless_run_refuses_an_attached_step_before_it_starts() {
    let home = xdg_temp();
    let h = home.path();
    let dir = h.join("proj/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("pool-fanout.toml"), FANOUT).unwrap();
    let out = busfactory(h, &["run", "--workflow", "pool-fanout", "--", "the bug"]);
    assert_ne!(out.status.code(), Some(0), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("attached") && err.contains("nothing was started"),
        "{err}"
    );
    // The plan step in front of the lanes never ran: no run was made.
    let runs = h.join(".local/share/busfactory/workflow-runs");
    assert!(
        !runs.exists() || std::fs::read_dir(&runs).unwrap().next().is_none(),
        "a run was started: {err}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn j479_the_client_name_flag_and_variable_name_the_connection() {
    let rig = rig(8);
    let home = xdg_temp();
    for (flag, var) in [(true, false), (false, true)] {
        let mut cmd = mcp_command(home.path(), &["--confirm", "never"]);
        if flag {
            cmd.args(["--client-name", "claude-flag"]);
        }
        if var {
            cmd.env("BUSFACTORY_CLIENT_NAME", "claude-var");
        }
        cmd.env("XDG_RUNTIME_DIR", rig.run.path());
        // A server with no flag and no accept token never connects (#486), so give it one.
        let token = home.path().join("client.token");
        std::fs::write(&token, "cl-j479").unwrap();
        cmd.env("BUSFACTORY_CLIENT_TOKEN_FILE", &token);
        let mut c = McpClient::spawn(cmd, Protocol::V2026_07_28, home.path());
        let listed = c.list_tools();
        assert!(!listed.is_empty());
        let want = if flag { "claude-flag" } else { "claude-var" };
        for _ in 0..100 {
            if rig.seen.lock().unwrap().connected.iter().any(|n| n == want) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let connected = rig.seen.lock().unwrap().connected.clone();
        assert!(
            connected.iter().any(|n| n == want),
            "{want} not in {connected:?}"
        );
        drop(c);
    }
}
