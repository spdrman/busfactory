//! #479 (J8): `workflow plan` says how many attached sessions the plan needs at its widest point and
//! how many are attached right now.

mod common;
use common::{busfactory, stderr};
use busfactory_testkit::xdg_temp;

fn install(home: &std::path::Path) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = home.join("proj/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root.join("fixtures/workflows/attached/pool-fanout.toml"), dir.join("pool-fanout.toml")).unwrap();
}

#[test]
fn j479_plan_reports_needed_and_available_sessions() {
    let home = xdg_temp();
    let h = home.path();
    install(h);
    let out = busfactory(h, &["workflow", "plan", "pool-fanout", "--dry-run", "--attached-now", "2"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("needs 4 attached sessions at its widest point"), "{text}");
    assert!(text.contains("2 attached now"), "{text}");
    assert!(text.contains("2 short"), "{text}");
    let json = busfactory(h, &["--json", "workflow", "plan", "pool-fanout", "--dry-run", "--attached-now", "2"]);
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(v["attached_sessions"]["needed"], 4);
    assert_eq!(v["attached_sessions"]["available"], 2);
}

// ---- the pool is driven: a real workflow, two accepted sessions (#479, J8) ----

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::agent::discover::discover;
use busfactory_core::attach::{Attachments, Dispatch};
use busfactory_core::attach_pool::{Shared, State};
use busfactory_core::config::Hooks;
use busfactory_core::tool::Tool;
use busfactory_core::tools::RunWorkflow;
use busfactory_core::workflow::host::{Schedule, SchedulePort, VendorStep};
use busfactory_core::workflow::{HostError, StepOutcome};
use busfactory_core::{
    AgentDef, AgentName, HookRunner, Limits, Orchestrator, Redactor, Roster, RunId, ToolCx, ToolLimits,
};
use indexmap::IndexMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const FOUR_LANES: &str = r#"name = "fan"
description = "four lanes, each on an attached session"

[limits]
max_parallel = 4

[[step]]
id = "split"
agent = "explore"
runtime = "attached"
prompt = "Split: {{input}}"

[[step]]
id = "a"
agent = "explore"
runtime = "attached"
prompt = "Lane A of: {{input}}"

[[step]]
id = "b"
agent = "explore"
runtime = "attached"
prompt = "Lane B of: {{input}}"

[[step]]
id = "c"
agent = "explore"
runtime = "attached"
prompt = "Lane C of: {{input}}"

[[step]]
id = "d"
agent = "explore"
runtime = "attached"
prompt = "Lane D of: {{input}}"

[[route]]
from = "split"
to = "a"

[[route]]
from = "split"
to = "b"

[[route]]
from = "split"
to = "c"

[[route]]
from = "split"
to = "d"
"#;

// Steps with no routes run one after the other, so the four lanes hang off a root step.
const ONE_LANE: &str = r#"name = "fan"
description = "one lane on an attached session"

[[step]]
id = "a"
agent = "explore"
runtime = "attached"
prompt = "Lane A of: {{input}}"
"#;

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

/// A client asks to attach and the keyboard accepts: the J9 path, with the code the keyboard sees.
fn accept(att: &mut Attachments, client: &str, cwd: &str) {
    let now = Instant::now();
    let asked = att.request_attach(client, None, &[], (Some(4242), Some(cwd), None), &[], now).unwrap();
    att.accept(asked["code"].as_str().unwrap(), now).unwrap();
}

/// What the fake sessions did: who pulled which prompt, and how many steps ran at once.
#[derive(Default)]
struct Seen {
    pulled: Vec<(String, String)>,
    most_at_once: usize,
    most_on_one: usize,
}

/// The session's loop in miniature: it owns the registry, answers the workflow's dispatches, and
/// plays the agent of each client. A client in `drop_on_pull` disconnects right after it pulls.
fn sessions(
    mut att: Attachments,
    mut rx: mpsc::Receiver<Dispatch>,
    clients: &'static [&'static str],
    drop_on_pull: &'static [&'static str],
) -> tokio::task::JoinHandle<(Attachments, Seen)> {
    tokio::spawn(async move {
        let mut seen = Seen::default();
        // (client, token, answers at)
        let mut working: Vec<(String, String, Instant)> = Vec::new();
        let mut gone: Vec<&str> = Vec::new();
        let mut tick = tokio::time::interval(Duration::from_millis(5));
        loop {
            tokio::select! {
                ask = rx.recv() => match ask {
                    Some(ask) => { att.handle(ask, Instant::now()); }
                    None => break,
                },
                _ = tick.tick() => {}
            }
            let now = Instant::now();
            let mut i = 0;
            while i < working.len() {
                if working[i].2 <= now {
                    let (client, token, _) = working.remove(i);
                    att.step_result(&client, &token, "done", &format!("lane done on {client}"), now).unwrap();
                } else {
                    i += 1;
                }
            }
            att.settle(now);
            for client in clients {
                if gone.contains(client) || working.iter().any(|w| w.0 == *client) {
                    continue;
                }
                let Ok(pulled) = att.next_step(client, now) else { continue };
                let Some(prompt) = pulled["step"]["prompt"].as_str() else { continue };
                seen.pulled.push(((*client).to_owned(), prompt.to_owned()));
                if drop_on_pull.contains(client) {
                    gone.push(client);
                    att.detach(client);
                    att.settle(now);
                    continue;
                }
                let token = pulled["step"]["token"].as_str().unwrap().to_owned();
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
) -> (RunWorkflow, ToolCx, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let wfs = dir.path().join(".busfactory/workflows");
    std::fs::create_dir_all(&wfs).unwrap();
    std::fs::write(wfs.join("fan.toml"), wf).unwrap();
    let (tx, _rx) = mpsc::channel(64);
    let orch = Orchestrator::new(Limits::default(), tx.clone());
    orch.set_roster(Roster::of(agents().values()));
    let hooks = Arc::new(HookRunner::new(&Hooks::default(), vec![], dir.path().to_path_buf(), "s".into(), None, None));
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

/// Two clients accepted through the J9 path, the pool the run shares with the registry, and the
/// loop that plays both of them.
fn two_sessions(
    cap: usize,
    drop_on_pull: &'static [&'static str],
    wf: &str,
) -> (RunWorkflow, ToolCx, tempfile::TempDir, Arc<Shared>, tokio::task::JoinHandle<(Attachments, Seen)>) {
    let pool = Arc::new(Shared::new(cap));
    let mut att = Attachments::new(true, false);
    att.set_pool(pool.clone());
    accept(&mut att, "claude-a", "/work/a");
    accept(&mut att, "claude-b", "/work/b");
    let (tx, rx) = mpsc::channel(16);
    let looped = sessions(att, rx, &["claude-a", "claude-b"], drop_on_pull);
    let (tool, cx, dir) = tool_for(wf, tx, pool.clone());
    (tool, cx, dir, pool, looped)
}

#[tokio::test]
async fn j479_four_parallel_attached_steps_on_two_sessions_finish_in_turn() {
    let (tool, cx, _dir, pool, looped) = two_sessions(8, &[], FOUR_LANES);
    let out = tokio::time::timeout(Duration::from_secs(20), tool.call(&cx, serde_json::json!({"name": "fan", "input": "the login bug"})))
        .await
        .expect("the run did not finish")
        .unwrap();
    assert!(out.content.contains("completed, 5 steps"), "{}", out.content);
    drop(tool);
    let (_att, seen) = looped.await.unwrap();
    assert_eq!(seen.pulled.len(), 5, "{:?}", seen.pulled);
    for lane in ["Lane A", "Lane B", "Lane C", "Lane D"] {
        assert_eq!(seen.pulled.iter().filter(|p| p.1.starts_with(lane)).count(), 1, "{lane}: {:?}", seen.pulled);
    }
    for client in ["claude-a", "claude-b"] {
        assert!(seen.pulled.iter().any(|p| p.0 == client), "{client} was given nothing: {:?}", seen.pulled);
    }
    assert_eq!(seen.most_on_one, 1, "a session holds one step at a time");
    assert_eq!(seen.most_at_once, 2, "two sessions run two steps together, the rest wait their turn");
    let rows = pool.with(|p| p.rows());
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|r| r.state == State::Done && r.attempts == 1), "{rows:?}");
}

#[tokio::test]
async fn j479_a_dropped_sessions_step_is_retried_on_another_session_exactly_once() {
    // claude-a disconnects as soon as it has pulled the step: the step goes to claude-b, once.
    let (tool, cx, _dir, pool, looped) = two_sessions(8, &["claude-a"], ONE_LANE);
    let out = tokio::time::timeout(Duration::from_secs(20), tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})))
        .await
        .expect("the run did not finish")
        .unwrap();
    assert!(out.content.contains("completed, 1 steps"), "{}", out.content);
    drop(tool);
    let (att, seen) = looped.await.unwrap();
    let who: Vec<&str> = seen.pulled.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(who, ["claude-a", "claude-b"], "one try on the session that dropped, one retry on the other");
    let rows = pool.with(|p| p.rows());
    assert_eq!((rows[0].state, rows[0].attempts, rows[0].session.as_deref()), (State::Done, 2, Some("claude-b")), "{rows:?}");
    assert_eq!(pool.with(|p| p.sessions().len()), 1, "the dropped session left the pool");
    assert!(att.attached().is_some_and(|(_, c)| c == "claude-b"));

    // Both drop: the step has had its one retry, so it fails and nothing tries a third time.
    let (tool, cx, _dir, pool, looped) = two_sessions(8, &["claude-a", "claude-b"], ONE_LANE);
    let out = tokio::time::timeout(Duration::from_secs(20), tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})))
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
async fn j479_max_concurrent_runs_still_caps_attached_steps() {
    // The pool's cap is the run cap: one attached step at a time, though two sessions are free.
    let (tool, cx, _dir, _pool, looped) = two_sessions(1, &[], FOUR_LANES);
    let out = tokio::time::timeout(Duration::from_secs(30), tool.call(&cx, serde_json::json!({"name": "fan", "input": "x"})))
        .await
        .expect("the run did not finish")
        .unwrap();
    assert!(out.content.contains("completed, 5 steps"), "{}", out.content);
    drop(tool);
    let (_att, seen) = looped.await.unwrap();
    assert_eq!(seen.pulled.len(), 5);
    assert_eq!(seen.most_at_once, 1, "the cap of 1 holds across both sessions");
}
