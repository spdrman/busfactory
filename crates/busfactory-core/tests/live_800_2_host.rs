use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_core::driver::discover::discover;
use busfactory_core::live::{
    Approvals, Ask, Asked, Caps, Journeys, Link, LiveCap, LiveCli, PermissionMode, Slots, StopRun,
    System,
};
use busfactory_core::route::compile::compile;
use busfactory_core::route::host::{run, Grants, LiveSetup, RoutePort, RouteSchedule, VendorStop};
use busfactory_core::route::sched::JourneyState;
use busfactory_core::route::{GateCall, GateVerdict, HostError, Route, StopHost, StopOutcome};
use busfactory_core::{DriverDef, DriverName, Redactor, ShiftId};
use busfactory_testkit::live_cli::{FakeCliHost, Play};
use indexmap::IndexMap;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Default)]
struct Link800(Mutex<Vec<(Uuid, mpsc::Sender<Asked>)>>);

impl Link for Link800 {
    fn open(
        &self,
        cli: Uuid,
        _: &[LiveCap],
        asked: mpsc::Sender<Asked>,
    ) -> std::io::Result<PathBuf> {
        self.0.lock().unwrap().push((cli, asked));
        Ok(PathBuf::from("/state/mcp.json"))
    }

    fn bind(&self, _: Uuid, _: u32) {}

    fn close(&self, _: Uuid) {}
}

struct Port {
    journeys: Arc<Journeys>,
    vendor_calls: Mutex<u32>,
    vendor_hangs: bool,
}

#[async_trait::async_trait]
impl RoutePort for Port {
    fn drivers(&self) -> IndexMap<DriverName, DriverDef> {
        let dir = tempfile::tempdir().unwrap();
        discover(None, dir.path(), None, &[], &[]).unwrap().drivers
    }

    fn account(&self, _: &DriverName, _: ShiftId) -> (String, String) {
        ("anthropic".into(), "main".into())
    }

    fn project(&self) -> Option<PathBuf> {
        Some(std::env::temp_dir())
    }

    async fn live(&self) -> Result<LiveSetup, String> {
        Ok(LiveSetup {
            journeys: self.journeys.clone(),
            ground: Arc::new(System {
                claude_home: PathBuf::from("/none"),
            }),
            run: StopRun {
                stop: String::new(),
                attempt: 1,
                prompt: String::new(),
                exe: PathBuf::from("/opt/claude"),
                cwd: PathBuf::from("/repo"),
                env: Vec::new(),
                model: None,
                permission_mode: PermissionMode::default(),
                tools: None,
                denied_tools: Vec::new(),
                instructions: String::new(),
                caps: Vec::new(),
                account: "main".to_owned(),
                writes: false,
                until: None,
                max_cost_usd: None,
                journey_max_cost_usd: None,
                run_max_cost_usd: None,
            },
        })
    }

    async fn vendor(&self, _: VendorStop, _: &CancellationToken) -> Result<StopOutcome, HostError> {
        *self.vendor_calls.lock().unwrap() += 1;
        if self.vendor_hangs {
            return std::future::pending().await;
        }
        Err(HostError::Failed(
            "a live stop went to the headless child".into(),
        ))
    }
}

struct NoStops;

#[async_trait::async_trait]
impl StopHost for NoStops {
    async fn run(
        &self,
        _: &DriverName,
        _: Option<&str>,
        _: String,
    ) -> Result<StopOutcome, HostError> {
        Err(HostError::Failed("no native stop here".into()))
    }

    async fn gate(&self, _: &str, _: &GateCall<'_>) -> Result<GateVerdict, HostError> {
        Ok(GateVerdict::Pass)
    }
}

const ROUTE: &str = r#"
[[stop]]
driver = "explore"
runtime = "cli.claude"
live = true
prompt = "look at {{input}}"

[[stop]]
driver = "general"
runtime = "cli.claude"
live = true
prompt = "do: {{prev.summary}}"
"#;

fn setup(max_journeys: usize) -> (Arc<Port>, Arc<FakeCliHost>, Arc<Link800>, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let host = Arc::new(FakeCliHost::new(vec![
        vec![
            Play::Hook(json!({ "hook_event_name": "SessionStart" })),
            Play::AwaitPrompt,
            Play::AwaitPerson,
            Play::Hook(json!({ "hook_event_name": "Stop" })),
        ],
        vec![
            Play::Hook(json!({ "hook_event_name": "SessionStart" })),
            Play::AwaitPrompt,
            Play::AwaitPerson,
            Play::Hook(json!({ "hook_event_name": "Stop" })),
        ],
    ]));
    let link = Arc::new(Link800::default());
    let caps = Caps {
        journeys: max_journeys,
        shifts: 8,
        clis_per_account: 4,
    };
    let mut journeys = Journeys::new(
        host.clone(),
        link.clone(),
        Slots::new(state.path()).unwrap(),
        caps,
    );
    journeys.poll = Duration::from_millis(10);
    journeys.grace = Duration::ZERO;
    let port = Arc::new(Port {
        journeys: Arc::new(journeys),
        vendor_calls: Mutex::new(0),
        vendor_hangs: false,
    });
    (port, host, link, state)
}

fn schedule(root: &std::path::Path, port: Arc<Port>) -> RouteSchedule {
    RouteSchedule {
        root: root.to_owned(),
        grants: Mutex::new(Some(Grants {
            route: "t".into(),
            ..Grants::default()
        })),
        by: "rom".into(),
        redactor: Redactor::new(),
        port,
    }
}

async fn drive(
    schedule: &RouteSchedule,
) -> Result<busfactory_core::route::host::Scheduled, String> {
    drive_text(schedule, ROUTE).await
}

async fn drive_text(
    schedule: &RouteSchedule,
    text: &str,
) -> Result<busfactory_core::route::host::Scheduled, String> {
    let wf = Route::parse("t", text).unwrap();
    let plan = compile(&wf, text, &schedule.port.drivers(), &schedule.redactor).unwrap();
    let approvals = Approvals::in_state(schedule.root.parent().unwrap());
    let project = std::env::temp_dir();
    let seen = approvals.seen(&project, &plan).unwrap();
    approvals.grant(&project, &plan, &seen).unwrap();
    run(
        &wf,
        text,
        "the task",
        schedule,
        &NoStops,
        ShiftId::new(),
        &CancellationToken::new(),
        schedule.take("t", true),
    )
    .await
}

#[tokio::test]
async fn live_stops_run_in_live_clis_hand_on_their_summary_and_close_the_journey() {
    let (port, host, link, _state) = setup(4);
    let root = tempfile::tempdir().unwrap();
    let schedule = schedule(&root.path().join("route-runs"), port.clone());
    let pilot = {
        let (host, link) = (host.clone(), link.clone());
        tokio::spawn(async move {
            let mut prompts = Vec::new();
            for n in 0..2 {
                while host.started().len() <= n || link.0.lock().unwrap().len() <= n {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let (cli, tx) = link.0.lock().unwrap()[n].clone();
                let (reply, answer) = oneshot::channel();
                tx.send(Asked {
                    cli,
                    ask: Ask::NextStop {},
                    reply,
                })
                .await
                .unwrap();
                prompts.push(
                    answer.await.unwrap().unwrap()["prompt"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                );
                let (reply, answer) = oneshot::channel();
                let ask = Ask::Result {
                    completed: true,
                    summary: format!("out{n}"),
                };
                tx.send(Asked { cli, ask, reply }).await.unwrap();
                answer.await.unwrap().unwrap();
                host.started()[n].person_typed(b"x").await.unwrap();
            }
            prompts
        })
    };
    let done = tokio::time::timeout(Duration::from_secs(5), drive(&schedule))
        .await
        .expect("the journey ended")
        .unwrap();
    assert_eq!(done.state, JourneyState::Completed, "{:?}", done.report);
    assert_eq!(*port.vendor_calls.lock().unwrap(), 0);
    assert_eq!(pilot.await.unwrap(), ["look at the task", "do: out0"]);
    let snapshot = port.journeys.snapshot();
    assert_eq!(snapshot[&done.journey_id].state, JourneyState::Completed);
    assert_eq!(snapshot[&done.journey_id].clis.len(), 2);
}

#[tokio::test]
async fn a_journey_past_the_limit_is_refused_before_its_first_stop() {
    let (port, host, _link, _state) = setup(0);
    let root = tempfile::tempdir().unwrap();
    let why = drive(&schedule(&root.path().join("route-runs"), port))
        .await
        .unwrap_err();
    assert!(why.contains("limits.max_live_journeys"), "{why}");
    assert!(host.started().is_empty());
}

#[tokio::test]
async fn issue_800_a_resume_takes_only_what_belongs_to_the_try_that_was_going() {
    use busfactory_core::live::{CliFact, CliJournal};
    let (port, host, link, _state) = setup(4);
    let root = tempfile::tempdir().unwrap();
    let runs = root.path().join("route-runs");
    let first = schedule(&runs, port.clone());
    {
        let mut going = Box::pin(drive(&first));
        let over = tokio::time::timeout(Duration::from_millis(400), &mut going).await;
        assert!(over.is_err() && host.started().len() == 1);
    }
    let dir = std::fs::read_dir(&runs)
        .unwrap()
        .flatten()
        .find(|e| e.path().is_dir())
        .unwrap()
        .path();
    let id = Uuid::parse_str(dir.file_name().unwrap().to_str().unwrap()).unwrap();
    let journal = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.starts_with("clis-"))
        .unwrap();
    let attempt = journal
        .trim_start_matches("clis-")
        .trim_end_matches(".jsonl");
    std::fs::write(dir.join("result-old.txt"), "an old answer").unwrap();
    let mut journal = CliJournal::open(&dir, Uuid::parse_str(attempt).unwrap()).unwrap();
    for fact in [
        CliFact::Starting {
            stop: "explore".to_owned(),
            attempt: 7,
            account: "main".to_owned(),
            session: Uuid::from_u128(5),
            cwd: PathBuf::from("/repo"),
            replaces: None,
        },
        CliFact::Result {
            completed: true,
            summary_file: "result-old.txt".to_owned(),
        },
    ] {
        journal.record(Uuid::from_u128(u128::MAX), fact).unwrap();
    }
    drop(journal);
    let second = schedule(&runs, port.clone());
    *second.grants.lock().unwrap() = Some(Grants {
        route: "t".into(),
        resume: Some(id),
        carry_on: true,
        ..Grants::default()
    });
    let mut going = Box::pin(drive(&second));
    let over = tokio::time::timeout(Duration::from_millis(600), &mut going).await;
    assert!(over.is_err(), "{over:?}");
    let explore = &port.journeys.snapshot()[&id].stops["explore"];
    assert_eq!(
        *explore,
        busfactory_core::route::sched::Status::Running,
        "the old answer of another try was used"
    );
    assert_eq!(link.0.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn issue_800_a_headless_journey_stays_headless_when_it_is_resumed() {
    use busfactory_core::route::durable::resume_command;
    let (port, host, _link, _state) = setup(4);
    let port = Arc::new(Port {
        journeys: port.journeys.clone(),
        vendor_calls: Mutex::new(0),
        vendor_hangs: true,
    });
    let root = tempfile::tempdir().unwrap();
    let runs = root.path().join("route-runs");
    let with = |grants: Grants| {
        let schedule = schedule(&runs, port.clone());
        *schedule.grants.lock().unwrap() = Some(Grants {
            route: "t".into(),
            ..grants
        });
        schedule
    };
    let first = with(Grants {
        headless: true,
        ..Grants::default()
    });
    let wait = Duration::from_millis(400);
    assert!(tokio::time::timeout(wait, drive(&first)).await.is_err());
    let id = only_journey(&runs);
    let command = resume_command(&runs, id);
    let wanted = format!("busfactory route resume {id} --headless --approve explore");
    assert!(command.starts_with(&wanted), "{command}");
    let again = with(Grants {
        resume: Some(id),
        approve: vec!["explore".into()],
        ..Grants::default()
    });
    assert!(tokio::time::timeout(wait, drive(&again)).await.is_err());
    assert_eq!(*port.vendor_calls.lock().unwrap(), 2);
    assert!(host.started().is_empty(), "a live CLI took a headless stop");
}

fn only_journey(runs: &std::path::Path) -> Uuid {
    let mut left = std::fs::read_dir(runs).unwrap().flatten();
    left.find_map(|e| Uuid::parse_str(e.file_name().to_str()?).ok())
        .unwrap()
}

#[tokio::test]
async fn issue_800_the_yes_after_a_restart_does_not_answer_what_the_route_itself_asks() {
    let text = "[live]\n[approvals]\nrequired_for = [\"repo_read\"]\n[[stop]]\ndriver = \"explore\"\nruntime = \"cli.claude\"\nlive = true\nprompt = \"x\"\n";
    let (port, host, _link, _state) = setup(4);
    let root = tempfile::tempdir().unwrap();
    let runs = root.path().join("route-runs");
    let first = schedule(&runs, port.clone());
    first.grants.lock().unwrap().as_mut().unwrap().approve = vec!["explore".into()];
    let wait = Duration::from_millis(400);
    let over = tokio::time::timeout(wait, drive_text(&first, text)).await;
    assert!(over.is_err() && host.started().len() == 1);
    let id = only_journey(&runs);
    let second = schedule(&runs, port.clone());
    *second.grants.lock().unwrap() = Some(Grants {
        route: "t".into(),
        resume: Some(id),
        carry_on: true,
        ..Grants::default()
    });
    let done = tokio::time::timeout(Duration::from_secs(5), drive_text(&second, text));
    let done = done.await.unwrap().unwrap();
    assert_eq!(done.state, JourneyState::WaitingApproval);
    let why = done.held.unwrap();
    assert!(why.contains("approval:repo_read"), "{why}");
    let command = format!("busfactory route resume {id} --approve explore");
    assert!(why.contains(&command), "{why}");
    assert_eq!(host.started().len(), 1);
}

#[tokio::test]
async fn issue_800_a_stop_that_may_have_happened_gets_two_whole_commands() {
    let text = "[live]\n[[stop]]\ndriver = \"general\"\nruntime = \"cli.claude\"\nlive = true\nprompt = \"x\"\n";
    let (port, _host, _link, _state) = setup(4);
    let port = Arc::new(Port {
        journeys: port.journeys.clone(),
        vendor_calls: Mutex::new(0),
        vendor_hangs: true,
    });
    let root = tempfile::tempdir().unwrap();
    let runs = root.path().join("route-runs");
    let first = schedule(&runs, port.clone());
    first.grants.lock().unwrap().as_mut().unwrap().headless = true;
    let wait = Duration::from_millis(400);
    assert!(tokio::time::timeout(wait, drive_text(&first, text))
        .await
        .is_err());
    let id = only_journey(&runs);
    let second = schedule(&runs, port.clone());
    second.grants.lock().unwrap().as_mut().unwrap().resume = Some(id);
    let done = tokio::time::timeout(Duration::from_secs(5), drive_text(&second, text));
    let done = done.await.unwrap().unwrap();
    assert_eq!(done.state, JourneyState::RequiresReconciliation);
    let why = done.held.unwrap();
    assert_eq!(why.matches("busfactory route resume").count(), 2, "{why}");
    assert!(why.contains(" --applied general"), "{why}");
    assert!(why.contains(" --not-applied general"), "{why}");
}
