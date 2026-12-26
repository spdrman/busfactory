use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_core::live::{
    Ask, Asked, Caps, Change, CliEnd, CliEvent, CliState, JourneyEvent, Journeys, Link, LiveCap,
    LiveCli, PermissionMode, Refusal, Slots, StopRun,
};
use busfactory_core::process::Run;
use busfactory_core::route::sched::{JourneyState, Status};
use busfactory_core::route::{HostError, StopOutcome};
use busfactory_core::ShiftStatus;
use busfactory_testkit::live_cli::{FakeCliHost, Play};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Default)]
struct TestLink {
    asks: Mutex<BTreeMap<Uuid, mpsc::Sender<Asked>>>,
    bound: Mutex<Vec<Uuid>>,
}

impl Link for TestLink {
    fn open(
        &self,
        cli: Uuid,
        _: &[LiveCap],
        asked: mpsc::Sender<Asked>,
    ) -> std::io::Result<PathBuf> {
        self.asks.lock().unwrap().insert(cli, asked);
        Ok(PathBuf::from("/state/mcp.json"))
    }

    fn bind(&self, cli: Uuid, _: u32) {
        self.bound.lock().unwrap().push(cli);
    }

    fn close(&self, cli: Uuid) {
        self.asks.lock().unwrap().remove(&cli);
    }
}

fn caps(journeys: usize, shifts: usize, clis_per_account: usize) -> Caps {
    Caps {
        journeys,
        shifts,
        clis_per_account,
    }
}

struct Rig {
    journeys: Arc<Journeys>,
    host: Arc<FakeCliHost>,
    link: Arc<TestLink>,
}

fn rig_in(state: &Path, scripts: Vec<Vec<Play>>, caps: Caps) -> Rig {
    let host = Arc::new(FakeCliHost::new(scripts));
    let link = Arc::new(TestLink::default());
    let mut journeys = Journeys::new(host.clone(), link.clone(), Slots::new(state).unwrap(), caps);
    journeys.grace = Duration::ZERO;
    journeys.poll = Duration::from_millis(10);
    journeys.gate_wait = Duration::from_millis(250);
    Rig {
        journeys: Arc::new(journeys),
        host,
        link,
    }
}

fn rig(scripts: Vec<Vec<Play>>, caps: Caps) -> (Rig, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (rig_in(dir.path(), scripts, caps), dir)
}

fn hook(name: &str) -> Play {
    Play::Hook(json!({ "hook_event_name": name }))
}

fn open_script() -> Vec<Play> {
    vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        Play::AwaitPerson,
        hook("Stop"),
    ]
}

fn scripts(n: usize) -> Vec<Vec<Play>> {
    (0..n).map(|_| open_script()).collect()
}

fn run(stop: &str, cwd: &str) -> StopRun {
    StopRun {
        stop: stop.to_owned(),
        attempt: 1,
        prompt: "the task".to_owned(),
        exe: PathBuf::from("/opt/claude"),
        cwd: PathBuf::from(cwd),
        env: Vec::new(),
        model: None,
        permission_mode: PermissionMode::default(),
        tools: None,
        denied_tools: Vec::new(),
        instructions: String::new(),
        caps: vec![LiveCap::DepotRead],
        account: "main".to_owned(),
        writes: false,
        until: None,
        max_cost_usd: None,
        journey_max_cost_usd: None,
        run_max_cost_usd: None,
    }
}

type Ran = JoinHandle<Result<StopOutcome, HostError>>;

fn spawn(r: &Rig, journey: u128, run: StopRun) -> Ran {
    let journeys = r.journeys.clone();
    tokio::spawn(async move {
        journeys
            .run_stop(
                Uuid::from_u128(journey),
                run,
                &CancellationToken::new(),
                &|| Ok(()),
            )
            .await
    })
}

fn begin(r: &Rig, journey: u128) {
    r.journeys
        .begin(
            Uuid::from_u128(journey),
            "fix",
            Path::new("/repo"),
            BTreeMap::new(),
        )
        .unwrap();
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..400 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never happened: {what}");
}

async fn started(r: &Rig, n: usize) {
    until("the CLIs started", || r.host.started().len() >= n).await;
}

async fn ask(r: &Rig, cli: Uuid, ask: Ask) -> Result<Value, String> {
    let tx = r.link.asks.lock().unwrap()[&cli].clone();
    let (reply, answer) = oneshot::channel();
    tx.send(Asked { cli, ask, reply }).await.unwrap();
    answer.await.unwrap()
}

fn cli_id(r: &Rig, n: usize) -> Uuid {
    r.host.started()[n].launch.cli
}

async fn complete(r: &Rig, cli: Uuid, summary: &str) {
    let done = Ask::Result {
        completed: true,
        summary: summary.to_owned(),
    };
    ask(r, cli, done).await.unwrap();
    let fake = r
        .host
        .started()
        .into_iter()
        .find(|c| c.launch.cli == cli)
        .unwrap();
    use busfactory_core::live::LiveCli;
    fake.person_typed(b"x").await.unwrap();
}

async fn waited(ran: Ran) -> Result<StopOutcome, HostError> {
    tokio::time::timeout(Duration::from_secs(3), ran)
        .await
        .expect("the stop ended")
        .unwrap()
}

fn clis(r: &Rig, journey: u128) -> BTreeMap<Uuid, CliState> {
    r.journeys.snapshot()[&Uuid::from_u128(journey)]
        .clis
        .iter()
        .map(|(id, row)| (*id, row.state.clone()))
        .collect()
}

fn ended(state: &CliState) -> bool {
    matches!(state, CliState::Ended { .. })
}

async fn prompts_seen(events: &mut broadcast::Receiver<JourneyEvent>, n: usize) {
    let mut seen = 0;
    while seen < n {
        let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("a prompt was seen")
            .unwrap();
        if matches!(
            event.change,
            Change::Cli {
                event: CliEvent::PromptSeen { .. },
                ..
            }
        ) {
            seen += 1;
        }
    }
}

#[tokio::test]
async fn three_journeys_with_two_clis_each_go_on_at_once_and_stopping_one_leaves_the_others() {
    let (r, _dir) = rig(scripts(6), caps(4, 8, 8));
    let mut events = r.journeys.subscribe();
    let mut ran: Vec<(u128, Ran)> = Vec::new();
    for j in 1..=3u128 {
        begin(&r, j);
        for s in 0..2 {
            ran.push((
                j,
                spawn(&r, j, run(&format!("s{s}"), &format!("/repo/{j}{s}"))),
            ));
        }
    }
    started(&r, 6).await;
    for j in 1..=3 {
        let states = clis(&r, j);
        assert_eq!(states.len(), 2);
        assert!(states.values().all(|s| !ended(s)), "{states:?}");
    }
    assert_eq!(r.link.bound.lock().unwrap().len(), 6);

    r.journeys.stop(Uuid::from_u128(1)).await;
    assert!(clis(&r, 1).values().all(ended));
    for j in [2, 3] {
        assert!(
            clis(&r, j).values().all(|s| !ended(s)),
            "journey {j} was left alone"
        );
    }
    let mut rest = Vec::new();
    for (j, task) in ran {
        if j == 1 {
            assert_eq!(waited(task).await, Err(HostError::Cancelled));
        } else {
            rest.push(task);
        }
    }
    for j in [2, 3] {
        for cli in clis(&r, j).into_keys() {
            complete(&r, cli, "fine").await;
        }
    }
    for task in rest {
        assert_eq!(waited(task).await.unwrap().status, ShiftStatus::Completed);
    }

    let mut kinds = (0, 0);
    while let Ok(event) = events.try_recv() {
        match event.change {
            Change::Started { .. } => kinds.0 += 1,
            Change::CliStarted { .. } => kinds.1 += 1,
            _ => {}
        }
    }
    assert_eq!(kinds, (3, 6));
}

#[tokio::test]
async fn the_fifth_journey_is_refused_with_the_limits_name_until_one_ends() {
    let (r, _dir) = rig(Vec::new(), caps(4, 8, 8));
    for j in 1..=4 {
        begin(&r, j);
    }
    let refused = r
        .journeys
        .begin(
            Uuid::from_u128(5),
            "fix",
            Path::new("/repo"),
            BTreeMap::new(),
        )
        .unwrap_err();
    assert_eq!(refused, Refusal::Journeys { live: 4, max: 4 });
    assert!(refused.to_string().contains("limits.max_live_journeys"));
    assert!(!r.journeys.snapshot().contains_key(&Uuid::from_u128(5)));
    r.journeys
        .finish(Uuid::from_u128(2), JourneyState::Completed);
    begin(&r, 5);
}

#[tokio::test]
async fn a_cli_past_a_limit_waits_with_the_reason_and_starts_when_one_ends() {
    let (r, _dir) = rig(scripts(3), caps(4, 2, 4));
    begin(&r, 1);
    let tasks: Vec<Ran> = (0..3)
        .map(|s| spawn(&r, 1, run(&format!("s{s}"), &format!("/repo/{s}"))))
        .collect();
    started(&r, 2).await;
    until("one waits", || r.journeys.waiting().len() == 1).await;
    let (journey, stop, why) = r.journeys.waiting().remove(0);
    assert_eq!((journey, stop.as_str()), (Uuid::from_u128(1), "s2"));
    assert_eq!(why, Refusal::Shifts { live: 2, max: 2 });
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(r.host.started().len(), 2);

    complete(&r, cli_id(&r, 0), "one").await;
    started(&r, 3).await;
    assert!(r.journeys.waiting().is_empty());
    complete(&r, cli_id(&r, 1), "two").await;
    complete(&r, cli_id(&r, 2), "three").await;
    for task in tasks {
        waited(task).await.unwrap();
    }
}

#[tokio::test]
async fn the_account_limit_holds_one_stop_back_and_lets_another_account_pass() {
    let (r, _dir) = rig(scripts(4), caps(4, 8, 1));
    begin(&r, 1);
    let first = spawn(&r, 1, run("a1", "/repo/1"));
    started(&r, 1).await;
    let second = spawn(&r, 1, run("a2", "/repo/2"));
    until("the second waits", || r.journeys.waiting().len() == 1).await;
    assert!(matches!(
        r.journeys.waiting()[0].2,
        Refusal::Account { max: 1, .. }
    ));
    let mut other = run("b1", "/repo/3");
    other.account = "other".to_owned();
    let third = spawn(&r, 1, other);
    started(&r, 2).await;
    assert_eq!(r.journeys.waiting().len(), 1);
    complete(&r, cli_id(&r, 0), "a1").await;
    started(&r, 3).await;
    complete(&r, cli_id(&r, 1), "b1").await;
    complete(&r, cli_id(&r, 2), "a2").await;
    for task in [first, second, third] {
        waited(task).await.unwrap();
    }
}

#[tokio::test]
async fn waiting_stops_start_in_the_order_they_became_ready() {
    let (r, _dir) = rig(scripts(4), caps(4, 1, 4));
    begin(&r, 1);
    let first = spawn(&r, 1, run("s0", "/repo/0"));
    started(&r, 1).await;
    let mut tasks = vec![first];
    for s in 1..=3 {
        tasks.push(spawn(&r, 1, run(&format!("s{s}"), &format!("/repo/{s}"))));
        until("it waits", || r.journeys.waiting().len() == s).await;
    }
    for (n, expect) in ["s1", "s2", "s3"].into_iter().enumerate() {
        complete(&r, cli_id(&r, n), "ok").await;
        started(&r, n + 2).await;
        let row = &r.journeys.snapshot()[&Uuid::from_u128(1)].clis[&cli_id(&r, n + 1)];
        assert_eq!(row.stop, expect);
    }
    complete(&r, cli_id(&r, 3), "ok").await;
    for task in tasks {
        waited(task).await.unwrap();
    }
}

#[tokio::test]
async fn two_processes_together_do_not_pass_a_limit() {
    let dir = tempfile::tempdir().unwrap();
    let a = rig_in(dir.path(), scripts(1), caps(1, 1, 4));
    let b = rig_in(dir.path(), scripts(1), caps(1, 1, 4));
    begin(&a, 1);
    let refused = b
        .journeys
        .begin(
            Uuid::from_u128(2),
            "fix",
            Path::new("/repo"),
            BTreeMap::new(),
        )
        .unwrap_err();
    assert!(
        matches!(refused, Refusal::Journeys { max: 1, .. }),
        "{refused:?}"
    );
    assert!(refused.to_string().contains("limits.max_live_journeys"));

    let roomy = |state: &Path, n| rig_in(state, scripts(n), caps(4, 1, 4));
    let (a, b) = (roomy(dir.path(), 1), roomy(dir.path(), 1));
    begin(&a, 1);
    begin(&b, 2);
    let first = spawn(&a, 1, run("s0", "/repo/0"));
    started(&a, 1).await;
    let second = spawn(&b, 2, run("s0", "/repo/1"));
    until("the other process waits", || {
        b.journeys.waiting().len() == 1
    })
    .await;
    assert!(matches!(
        b.journeys.waiting()[0].2,
        Refusal::Shifts { max: 1, .. }
    ));
    assert!(b.host.started().is_empty());
    complete(&a, cli_id(&a, 0), "ok").await;
    started(&b, 1).await;
    complete(&b, cli_id(&b, 0), "ok").await;
    waited(first).await.unwrap();
    waited(second).await.unwrap();
}

#[test]
fn slots_are_numbered_by_key_and_come_back_when_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let slots = Slots::new(dir.path()).unwrap();
    let one = slots.take("cli", "", 2).unwrap().unwrap();
    let two = slots.take("cli", "", 2).unwrap().unwrap();
    assert!(slots.take("cli", "", 2).unwrap().is_none());
    assert!(slots.take("account", "main", 1).unwrap().is_some());
    drop(one);
    assert!(slots.take("cli", "", 2).unwrap().is_some());
    drop(two);
}

#[test]
fn slot_holder() {
    let Ok(state) = std::env::var("SLOT_HOLDER_STATE") else {
        return;
    };
    let _slot = Slots::new(Path::new(&state))
        .unwrap()
        .take("cli", "", 1)
        .unwrap()
        .unwrap();
    println!("held");
    std::thread::sleep(Duration::from_secs(120));
}

#[test]
fn a_killed_process_gives_its_slots_back() {
    let dir = tempfile::tempdir().unwrap();
    let slots = Slots::new(dir.path()).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "slot_holder",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .env("SLOT_HOLDER_STATE", dir.path())
        .run_spawn(Stdio::null(), Stdio::piped(), Stdio::inherit())
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(
        lines.any(|l| l.unwrap().ends_with("held")),
        "the holder never held a slot"
    );
    assert!(slots.take("cli", "", 1).unwrap().is_none());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(slots.take("cli", "", 1).unwrap().is_some());
}

#[tokio::test]
async fn two_writing_stops_never_share_a_checkout_and_a_reader_does_not_wait() {
    let (r, _dir) = rig(scripts(3), caps(4, 8, 8));
    begin(&r, 1);
    begin(&r, 2);
    let mut writes = run("w", "/repo/same");
    writes.writes = true;
    let first = spawn(&r, 1, writes.clone());
    started(&r, 1).await;
    let second = spawn(&r, 2, writes);
    until("the second writer waits", || {
        r.journeys.waiting().len() == 1
    })
    .await;
    assert!(matches!(
        r.journeys.waiting()[0].2,
        Refusal::Checkout { .. }
    ));
    let reader = spawn(&r, 2, run("r", "/repo/same"));
    started(&r, 2).await;
    assert_eq!(r.journeys.waiting().len(), 1);
    complete(&r, cli_id(&r, 0), "ok").await;
    started(&r, 3).await;
    complete(&r, cli_id(&r, 1), "ok").await;
    complete(&r, cli_id(&r, 2), "ok").await;
    for task in [first, second, reader] {
        waited(task).await.unwrap();
    }
}

#[tokio::test]
async fn a_turn_without_stop_result_gets_one_reminder_then_waits_for_a_person_and_never_counts_as_done(
) {
    let script = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        hook("Stop"),
        Play::AwaitPrompt,
        hook("Stop"),
    ];
    let (r, _dir) = rig(vec![script], caps(4, 8, 8));
    begin(&r, 1);
    let mut events = r.journeys.subscribe();
    let mut task = spawn(&r, 1, run("s0", "/repo/0"));
    prompts_seen(&mut events, 2).await;
    let cli = cli_id(&r, 0);
    until("a person is asked for", || {
        r.journeys.snapshot()[&Uuid::from_u128(1)].clis[&cli]
            .asks
            .is_some()
    })
    .await;
    let asks = r.journeys.snapshot()[&Uuid::from_u128(1)].clis[&cli]
        .asks
        .clone()
        .unwrap();
    assert!(asks.contains("person"), "{asks}");
    assert!(tokio::time::timeout(Duration::from_millis(150), &mut task)
        .await
        .is_err());
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(
                event.change,
                Change::Cli {
                    event: CliEvent::PromptSeen { .. },
                    ..
                }
            ),
            "a third prompt was typed"
        );
    }
    ask(
        &r,
        cli,
        Ask::Result {
            completed: true,
            summary: "found it".to_owned(),
        },
    )
    .await
    .unwrap();
    let out = waited(task).await.unwrap();
    assert_eq!(
        (out.status, out.summary.as_str()),
        (ShiftStatus::Completed, "found it")
    );
}

#[tokio::test]
async fn rate_limit_and_server_error_follow_on_fail_and_authentication_failed_does_not_retry() {
    let failing = |error: &str| {
        vec![
            hook("SessionStart"),
            Play::AwaitPrompt,
            Play::Hook(json!({ "hook_event_name": "StopFailure", "error": error })),
        ]
    };
    let errors = ["rate_limit", "server_error", "authentication_failed"];
    let (r, _dir) = rig(errors.iter().map(|e| failing(e)).collect(), caps(4, 8, 8));
    begin(&r, 1);
    for (n, error) in errors.into_iter().enumerate() {
        let out = waited(spawn(&r, 1, run(&format!("s{n}"), &format!("/repo/{n}")))).await;
        match (error, out) {
            ("authentication_failed", Err(HostError::Stop(why))) => assert!(why.contains(error)),
            ("rate_limit" | "server_error", Err(HostError::Failed(why))) => {
                assert!(why.contains(error), "{why}");
            }
            (_, other) => panic!("{error}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_cli_that_ends_before_its_result_has_crashed_whatever_its_exit_code() {
    let script = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        Play::Exit(CliEnd::Exited { code: 0 }),
    ];
    let (r, _dir) = rig(vec![script], caps(4, 8, 8));
    begin(&r, 1);
    match waited(spawn(&r, 1, run("s0", "/repo/0"))).await {
        Err(HostError::Failed(why)) => assert!(why.contains("crashed"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_first_stop_result_counts_and_a_failed_one_fails_the_stop() {
    let (r, _dir) = rig(scripts(2), caps(4, 8, 8));
    begin(&r, 1);
    let ok = spawn(&r, 1, run("s0", "/repo/0"));
    let failed = spawn(&r, 1, run("s1", "/repo/1"));
    started(&r, 2).await;
    let first = |completed, summary: &str| Ask::Result {
        completed,
        summary: summary.to_owned(),
    };
    let (a, b) = (cli_id(&r, 0), cli_id(&r, 1));
    ask(&r, a, first(true, "done")).await.unwrap();
    assert!(ask(&r, a, first(false, "late")).await.is_err());
    ask(&r, b, first(false, "tests red")).await.unwrap();
    use busfactory_core::live::LiveCli;
    for fake in r.host.started() {
        fake.person_typed(b"x").await.unwrap();
    }
    let ok = waited(ok).await.unwrap();
    assert_eq!(
        (ok.status, ok.summary.as_str()),
        (ShiftStatus::Completed, "done")
    );
    let bad = waited(failed).await.unwrap();
    assert_eq!(
        (bad.status, bad.summary.as_str()),
        (ShiftStatus::Failed, "tests red")
    );
}

#[tokio::test]
async fn next_stop_gives_the_task_again_and_then_says_there_is_nothing_more_and_a_note_reaches_the_tab(
) {
    let (r, _dir) = rig(scripts(1), caps(4, 8, 8));
    begin(&r, 1);
    let task = spawn(&r, 1, run("s0", "/repo/0"));
    started(&r, 1).await;
    let cli = cli_id(&r, 0);
    let again = ask(&r, cli, Ask::NextStop {}).await.unwrap();
    assert_eq!(again["prompt"], "the task");
    let status = ask(&r, cli, Ask::Status {}).await.unwrap();
    assert_eq!(status["own"]["stop"], "s0");
    ask(
        &r,
        cli,
        Ask::Note {
            text: "reading".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        r.journeys.snapshot()[&Uuid::from_u128(1)].clis[&cli]
            .note
            .as_deref(),
        Some("reading")
    );
    let done = Ask::Result {
        completed: true,
        summary: "ok".to_owned(),
    };
    ask(&r, cli, done).await.unwrap();
    let after = ask(&r, cli, Ask::NextStop {}).await.unwrap();
    assert!(after["prompt"].is_null());
    assert!(after["message"].as_str().unwrap().contains("nothing more"));
    use busfactory_core::live::LiveCli;
    r.host.started()[0].person_typed(b"x").await.unwrap();
    waited(task).await.unwrap();
}

#[tokio::test]
async fn a_gate_question_waits_for_the_person_and_a_slow_answer_is_typed_as_the_next_prompt() {
    let script = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        Play::AwaitPerson,
        hook("Stop"),
        Play::AwaitPrompt,
        hook("Stop"),
        Play::AwaitPrompt,
        hook("Stop"),
    ];
    let (r, _dir) = rig(vec![script], caps(4, 8, 8));
    begin(&r, 1);
    let mut events = r.journeys.subscribe();
    let task = spawn(&r, 1, run("s0", "/repo/0"));
    started(&r, 1).await;
    let cli = cli_id(&r, 0);
    prompts_seen(&mut events, 1).await;
    let tx = r.link.asks.lock().unwrap()[&cli].clone();
    let quick = tokio::spawn(async move {
        let (reply, answer) = oneshot::channel();
        let question = "ship it?".to_owned();
        tx.send(Asked {
            cli,
            ask: Ask::Gate { question },
            reply,
        })
        .await
        .unwrap();
        answer.await.unwrap()
    });
    until("the question shows", || {
        r.journeys.snapshot()[&Uuid::from_u128(1)].clis[&cli]
            .asks
            .as_deref()
            == Some("ship it?")
    })
    .await;
    assert!(r.journeys.answer(cli, "yes"));
    assert_eq!(quick.await.unwrap().unwrap()["answer"], "yes");
    assert!(r.journeys.snapshot()[&Uuid::from_u128(1)].clis[&cli]
        .asks
        .is_none());

    let slow = ask(
        &r,
        cli,
        Ask::Gate {
            question: "and now?".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(slow["pending"], true);
    assert!(r.journeys.answer(cli, "later"));
    use busfactory_core::live::LiveCli;
    r.host.started()[0].person_typed(b"x").await.unwrap();
    prompts_seen(&mut events, 2).await;
    r.journeys.stop(Uuid::from_u128(1)).await;
    assert_eq!(waited(task).await, Err(HostError::Cancelled));
}

#[tokio::test]
async fn issue_800_an_open_question_is_not_reminded_and_stays_until_a_person_answers() {
    use busfactory_core::live::LiveCli;
    let script = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        Play::AwaitPerson,
        hook("Stop"),
        Play::AwaitPrompt,
        Play::AwaitPerson,
        hook("Stop"),
    ];
    let (r, _dir) = rig(vec![script], caps(4, 8, 8));
    begin(&r, 1);
    let mut events = r.journeys.subscribe();
    let task = spawn(&r, 1, run("s0", "/repo/0"));
    started(&r, 1).await;
    let cli = cli_id(&r, 0);
    prompts_seen(&mut events, 1).await;
    let question = "delete the table?".to_owned();
    let slow = ask(&r, cli, Ask::Gate { question }).await.unwrap();
    assert_eq!(slow["pending"], true);
    r.host.started()[0].person_typed(b"x").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(event) = events.try_recv() {
        let typed = matches!(
            event.change,
            Change::Cli {
                event: CliEvent::PromptSeen { .. },
                ..
            }
        );
        assert!(!typed, "something was typed while the question is open");
    }
    let shown = r.journeys.snapshot()[&Uuid::from_u128(1)].clis[&cli]
        .asks
        .clone();
    assert_eq!(shown.as_deref(), Some("delete the table?"));
    assert!(r.journeys.answer(cli, "no"));
    prompts_seen(&mut events, 1).await;
    complete(&r, cli, "kept it").await;
    assert_eq!(waited(task).await.unwrap().summary, "kept it");
}

#[tokio::test]
async fn issue_800_a_recorded_result_counts_whatever_the_cli_does_after_it() {
    for after in [
        Play::Exit(CliEnd::Exited { code: 0 }),
        Play::Exit(CliEnd::Signalled { signal: 9 }),
        Play::Hook(json!({ "hook_event_name": "StopFailure", "error": "rate_limit" })),
        Play::Hook(json!({ "hook_event_name": "StopFailure", "error": "unknown" })),
    ] {
        let script = vec![
            hook("SessionStart"),
            Play::AwaitPrompt,
            Play::AwaitPerson,
            after.clone(),
        ];
        let (r, _dir) = rig(vec![script], caps(4, 8, 8));
        begin(&r, 1);
        let task = spawn(&r, 1, run("s0", "/repo/0"));
        started(&r, 1).await;
        complete(&r, cli_id(&r, 0), "all done").await;
        let out = waited(task).await;
        assert_eq!(out.unwrap().summary, "all done", "{after:?}");
    }
}

#[tokio::test]
async fn issue_800_a_stop_that_is_dropped_while_it_waits_leaves_no_place_taken() {
    for granted_first in [false, true] {
        let (r, _dir) = rig(scripts(3), caps(2, 8, 8));
        begin(&r, 1);
        begin(&r, 2);
        let mut writer = run("w", "/repo/same");
        writer.writes = true;
        let first = spawn(&r, 1, writer.clone());
        started(&r, 1).await;
        let cancel = CancellationToken::new();
        let journeys = r.journeys.clone();
        let mut waiting =
            Box::pin(journeys.run_stop(Uuid::from_u128(2), writer.clone(), &cancel, &|| Ok(())));
        let over = tokio::time::timeout(Duration::from_millis(60), &mut waiting).await;
        assert!(over.is_err(), "it waits for the checkout");
        if granted_first {
            complete(&r, cli_id(&r, 0), "ok").await;
            until("the first is over", || first.is_finished()).await;
            let other = spawn(&r, 1, run("other", "/repo/other"));
            until("the place is given", || r.journeys.waiting().is_empty()).await;
            drop(waiting);
            started(&r, 2).await;
            complete(&r, cli_id(&r, 1), "ok").await;
            waited(other).await.unwrap();
        } else {
            drop(waiting);
            assert!(r.journeys.waiting().is_empty());
            complete(&r, cli_id(&r, 0), "ok").await;
        }
        waited(first).await.unwrap();
        assert!(clis(&r, 2).values().all(ended));
        let before = r.host.started().len();
        let third = spawn(&r, 2, writer);
        started(&r, before + 1).await;
        complete(&r, cli_id(&r, before), "ok").await;
        waited(third).await.unwrap();
    }
}

#[tokio::test]
async fn issue_800_what_looks_like_a_key_is_not_kept_with_the_result() {
    use busfactory_core::live::{CliJournal, Keep};
    let (r, dir) = rig(scripts(1), caps(4, 8, 8));
    begin(&r, 1);
    let kept = dir.path().join("journey");
    std::fs::create_dir_all(&kept).unwrap();
    let keep = Keep {
        dir: kept.clone(),
        journal: CliJournal::open(&kept, Uuid::from_u128(9)).unwrap(),
        plans: Vec::new(),
    };
    r.journeys.keep(Uuid::from_u128(1), keep);
    let task = spawn(&r, 1, run("s0", "/repo/0"));
    started(&r, 1).await;
    let key = format!("sk-ant-api03-{}-AAAAAAAA", "MADEUP".repeat(14));
    complete(&r, cli_id(&r, 0), &format!("the key is {key}")).await;
    waited(task).await.unwrap();
    let mut results = 0;
    for entry in std::fs::read_dir(&kept).unwrap().flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap();
        assert!(!text.contains("MADEUP"), "{}", entry.path().display());
        results += usize::from(entry.file_name().to_string_lossy().starts_with("result-"));
    }
    assert_eq!(results, 1);
}

fn usage(usd: f64) -> busfactory_core::live::Usage {
    busfactory_core::live::Usage {
        estimated_cost_usd: Some(usd),
        ..Default::default()
    }
}

fn costs(usd: f64) -> Play {
    Play::Usage(usage(usd))
}

#[tokio::test]
async fn issue_800_a_journey_ends_its_stops_and_starts_no_other_once_its_cost_is_reached() {
    let first = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        costs(1.0),
        costs(1.5),
        Play::AwaitPerson,
    ];
    let second = vec![hook("SessionStart"), Play::AwaitPrompt, costs(0.6)];
    let (r, _dir) = rig(vec![first, second, open_script()], caps(4, 8, 8));
    begin(&r, 1);
    let capped = |stop: &str| {
        let mut run = run(stop, "/repo/0");
        run.journey_max_cost_usd = Some(2.0);
        run
    };
    let open = spawn(&r, 1, capped("a"));
    until("the first stop costs", || {
        r.journeys.snapshot()[&Uuid::from_u128(1)].cost_usd() == 1.5
    })
    .await;
    let over = waited(spawn(&r, 1, capped("b"))).await.unwrap_err();
    let HostError::Stop(why) = &over else {
        panic!("{over:?}");
    };
    assert!(
        why.contains("$2.10") && why.contains("live.max_cost_usd"),
        "{why}"
    );
    let never = waited(spawn(&r, 1, capped("c"))).await.unwrap_err();
    assert!(matches!(never, HostError::Stop(_)), "{never:?}");
    assert_eq!(r.host.started().len(), 2);
    r.journeys.stop(Uuid::from_u128(1)).await;
    assert!(waited(open).await.is_err());
}

#[tokio::test]
async fn issue_800_the_limits_of_the_stop_go_into_the_launch() {
    let (r, _dir) = rig(scripts(1), caps(4, 8, 8));
    begin(&r, 1);
    let mut limited = run("s0", "/repo/0");
    limited.tools = Some(vec!["Read".to_owned()]);
    limited.denied_tools = vec!["Bash(rm *)".to_owned()];
    limited.instructions = "only look".to_owned();
    let task = spawn(&r, 1, limited);
    started(&r, 1).await;
    let launch = r.host.started()[0].launch.clone();
    assert_eq!(launch.tools, Some(vec!["Read".to_owned()]));
    assert_eq!(launch.denied_tools, ["Bash(rm *)"]);
    assert_eq!(launch.instructions, "only look");
    complete(&r, cli_id(&r, 0), "ok").await;
    waited(task).await.unwrap();
}

#[tokio::test]
async fn issue_800_a_stop_waits_with_its_reason_until_it_is_ready_and_goes_on_by_itself() {
    let (r, _dir) = rig(scripts(1), caps(4, 8, 8));
    begin(&r, 1);
    let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let task = {
        let (journeys, ready) = (r.journeys.clone(), ready.clone());
        tokio::spawn(async move {
            let fits = || {
                let ok = ready.load(std::sync::atomic::Ordering::SeqCst);
                ok.then_some(()).ok_or_else(|| "a file changed".to_owned())
            };
            let run = run("s0", "/repo/0");
            let cancel = CancellationToken::new();
            let id = Uuid::from_u128(1);
            journeys.wait_until(id, &run, &cancel, &fits).await
        })
    };
    until("the reason shows", || {
        r.journeys
            .waiting()
            .iter()
            .any(|(_, stop, why)| stop == "s0" && why.to_string() == "a file changed")
    })
    .await;
    ready.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(task.await.unwrap(), Ok(()));
    assert!(r.journeys.waiting().is_empty());
}

#[tokio::test]
async fn issue_800_a_wall_clock_that_ends_while_a_stop_waits_frees_its_place() {
    let (r, _dir) = rig(scripts(2), caps(2, 8, 8));
    begin(&r, 1);
    begin(&r, 2);
    let mut writer = run("w", "/repo/same");
    writer.writes = true;
    let first = spawn(&r, 1, writer.clone());
    started(&r, 1).await;
    let mut short = writer.clone();
    short.until = Some(tokio::time::Instant::now() + Duration::from_millis(80));
    let over = waited(spawn(&r, 2, short.clone())).await.unwrap_err();
    let HostError::Failed(why) = &over else {
        panic!("{over:?}");
    };
    assert!(why.contains("max_wall_seconds"), "{why}");
    assert!(r.journeys.waiting().is_empty());
    let id = Uuid::from_u128(2);
    let cancel = CancellationToken::new();
    let never = || Err("a file changed".to_owned());
    let held = r.journeys.wait_until(id, &short, &cancel, &never).await;
    assert!(matches!(held, Err(HostError::Failed(_))), "{held:?}");
    assert!(r.journeys.waiting().is_empty());
    complete(&r, cli_id(&r, 0), "ok").await;
    waited(first).await.unwrap();
    let next = spawn(&r, 2, writer);
    started(&r, 2).await;
    complete(&r, cli_id(&r, 1), "ok").await;
    waited(next).await.unwrap();
}

#[tokio::test]
async fn issue_800_the_limit_of_a_stop_counts_every_try_of_it() {
    let one = || {
        vec![
            hook("SessionStart"),
            Play::AwaitPrompt,
            costs(0.9),
            Play::Exit(CliEnd::Exited { code: 1 }),
        ]
    };
    let (r, _dir) = rig(vec![one(), one(), one()], caps(4, 8, 8));
    begin(&r, 1);
    let mut outs = Vec::new();
    for attempt in 1..=3 {
        let mut again = run("s0", "/repo/0");
        again.attempt = attempt;
        again.max_cost_usd = Some(1.0);
        outs.push(waited(spawn(&r, 1, again)).await.unwrap_err());
    }
    let all = r.journeys.snapshot()[&Uuid::from_u128(1)].cost_usd();
    assert!(all < 1.9, "a stop with a limit of 1.00 spent {all:.2}");
    assert_eq!(r.host.started().len(), 2, "{outs:?}");
    let HostError::Stop(why) = &outs[2] else {
        panic!("{outs:?}");
    };
    assert!(why.contains("this stop") && why.contains("$1.80"), "{why}");
}

#[tokio::test]
async fn issue_800_what_a_stop_cost_before_a_restart_counts_for_its_limit_and_for_no_other() {
    let (r, _dir) = rig(scripts(1), caps(4, 8, 8));
    let mut events = r.journeys.subscribe();
    let before = BTreeMap::from([("s0".to_owned(), 1.2)]);
    let id = Uuid::from_u128(1);
    r.journeys
        .begin(id, "fix", Path::new("/repo"), before.clone())
        .unwrap();
    let mut changes = Vec::new();
    while let Ok(event) = events.try_recv() {
        changes.push(event.change);
    }
    let at = |wanted: &dyn Fn(&Change) -> bool| changes.iter().position(wanted).unwrap();
    let spent = at(&|c| matches!(c, Change::Spent { by_stop } if *by_stop == before));
    assert!(spent < at(&|c| matches!(c, Change::State { .. })));
    let mut same = run("s0", "/repo/0");
    same.max_cost_usd = Some(1.0);
    let over = waited(spawn(&r, 1, same)).await.unwrap_err();
    assert!(matches!(&over, HostError::Stop(why) if why.contains("$1.20")));
    assert!(r.host.started().is_empty());
    let mut other = run("s1", "/repo/0");
    other.max_cost_usd = Some(1.0);
    let task = spawn(&r, 1, other);
    started(&r, 1).await;
    complete(&r, cli_id(&r, 0), "ok").await;
    waited(task).await.unwrap();
}

#[tokio::test]
async fn issue_800_a_file_that_changed_while_a_stop_queued_holds_it_before_its_cli_starts() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (r, _dir) = rig(scripts(2), caps(4, 8, 8));
    begin(&r, 1);
    let mut writer = run("s0", "/repo/same");
    writer.writes = true;
    let first = spawn(&r, 1, writer.clone());
    started(&r, 1).await;
    writer.stop = "s1".to_owned();
    let approved = Arc::new(AtomicBool::new(true));
    let second = {
        let (journeys, approved) = (r.journeys.clone(), approved.clone());
        tokio::spawn(async move {
            let ready = || {
                let ok = approved.load(Ordering::SeqCst);
                ok.then_some(()).ok_or_else(|| "a file changed".to_owned())
            };
            let cancel = CancellationToken::new();
            let id = Uuid::from_u128(1);
            journeys.run_stop(id, writer, &cancel, &ready).await
        })
    };
    let why = |text: &str| {
        let waiting = r.journeys.waiting();
        waiting
            .iter()
            .any(|(_, s, w)| s == "s1" && w.to_string().contains(text))
    };
    until("it queues for the checkout", || why("/repo/same")).await;
    approved.store(false, Ordering::SeqCst);
    complete(&r, cli_id(&r, 0), "ok").await;
    waited(first).await.unwrap();
    until("it is held", || why("a file changed")).await;
    assert_eq!(r.host.started().len(), 1);
    approved.store(true, Ordering::SeqCst);
    started(&r, 2).await;
    let cli = r.host.started()[1].launch.cli;
    complete(&r, cli, "ok").await;
    second.await.unwrap().unwrap();
    assert!(r.journeys.waiting().is_empty());
}

fn kept_in(r: &Rig, dir: &Path) {
    use busfactory_core::live::{CliJournal, Keep};
    let keep = Keep {
        dir: dir.to_owned(),
        journal: CliJournal::open(dir, Uuid::from_u128(9)).unwrap(),
        plans: Vec::new(),
    };
    r.journeys.keep(Uuid::from_u128(1), keep);
}

fn began(stop: &str, status: Status) -> Vec<(String, Status)> {
    vec![(stop.to_owned(), status)]
}

#[tokio::test]
async fn issue_800_a_cost_is_in_the_journal_before_anybody_hears_of_it() {
    use busfactory_core::live::spent;
    let script = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        costs(0.5),
        costs(0.5),
        costs(0.7),
        Play::AwaitPerson,
    ];
    let (r, dir) = rig(vec![script], caps(4, 8, 8));
    begin(&r, 1);
    kept_in(&r, dir.path());
    let mut events = r.journeys.subscribe();
    let task = spawn(&r, 1, run("s0", "/repo/0"));
    let attempt = Uuid::from_u128(9);
    let mut heard = 0.0;
    while heard < 0.7 {
        let event = events.recv().await.unwrap();
        let Change::Cli {
            event: CliEvent::Usage { usage },
            ..
        } = event.change
        else {
            continue;
        };
        heard = usage.estimated_cost_usd.unwrap();
        let known = spent(dir.path(), &began("s0", Status::Running)).live;
        assert!(known["s0"] >= heard, "{known:?} and {heard}");
    }
    task.abort();
    let known = spent(dir.path(), &began("s0", Status::Running)).live;
    assert_eq!(
        known["s0"], 0.7,
        "the message that was going has no cost yet"
    );
    let text = std::fs::read_to_string(busfactory_core::live::journal_path(dir.path(), attempt));
    assert_eq!(text.unwrap().matches("\"cost\"").count(), 2);
}

#[test]
fn issue_800_what_a_journey_spent_outside_its_live_clis_is_read_from_its_own_file() {
    let limit = |dir: &std::path::Path| std::fs::write(dir.join("max_cost_usd"), "1\n").unwrap();
    for (kept, usd, says) in [
        ("0.3\na asked\na 0.2\n", 0.5, None),
        ("a asked\na 0\n", 0.0, None),
        (
            "0.3\na asked\n",
            0.3,
            Some("stop a worked and never reported"),
        ),
        (
            "a asked\na asked\na 0.2\n",
            0.2,
            Some("stop a worked and never reported"),
        ),
        ("0.3\nmuch\n", 0.3, Some("damaged")),
        ("a much\n", 0.0, Some("damaged")),
        ("-1\n", 0.0, Some("damaged")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        limit(dir.path());
        std::fs::write(dir.path().join("shift_costs"), kept).unwrap();
        let ran = began("a", Status::Completed);
        let known = busfactory_core::live::spent(dir.path(), &ran);
        assert!((known.other_usd - usd).abs() < 1e-9, "{kept}: {known:?}");
        let why = known.other_unknown.clone().unwrap_or_default();
        assert_eq!(why.is_empty(), says.is_none(), "{kept}: {known:?}");
        assert!(why.contains(says.unwrap_or_default()), "{kept}: {why}");
        let headless = kept.contains("a ");
        assert_eq!(known.live_unknown.is_none(), headless, "{kept}: {known:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    let unknown = || busfactory_core::live::spent(dir.path(), &[]).other_unknown;
    assert_eq!(unknown(), None);
    limit(dir.path());
    assert!(unknown().unwrap().contains("cannot be read"));
}

#[tokio::test]
async fn issue_800_a_cost_that_comes_while_the_cli_is_stopped_is_in_the_journal_too() {
    let script = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        Play::UsageWhileStopping(usage(0.9)),
        costs(0.5),
        Play::AwaitPerson,
    ];
    let (r, dir) = rig(vec![script], caps(4, 8, 8));
    begin(&r, 1);
    kept_in(&r, dir.path());
    let task = spawn(&r, 1, run("s0", "/repo/0"));
    until("it costs", || {
        r.journeys.snapshot()[&Uuid::from_u128(1)].cost_usd() == 0.5
    })
    .await;
    r.journeys.stop(Uuid::from_u128(1)).await;
    assert!(waited(task).await.is_err());
    let stops = began("s0", Status::Running);
    let known = busfactory_core::live::spent(dir.path(), &stops).live;
    assert_eq!(known["s0"], 0.9);
}

#[tokio::test]
async fn issue_800_a_stop_that_queued_while_the_cost_was_reached_never_starts() {
    let first = vec![
        hook("SessionStart"),
        Play::AwaitPrompt,
        Play::AwaitPerson,
        costs(1.0),
        Play::AwaitPerson,
    ];
    let (r, _dir) = rig(vec![first, open_script()], caps(4, 8, 1));
    begin(&r, 1);
    let capped = |stop: &str| {
        let mut run = run(stop, "/repo/0");
        run.journey_max_cost_usd = Some(1.0);
        run
    };
    let open = spawn(&r, 1, capped("a"));
    started(&r, 1).await;
    let queued = spawn(&r, 1, capped("b"));
    until("b waits for a place", || !r.journeys.waiting().is_empty()).await;
    r.host.started()[0].person_typed(b"x").await.unwrap();
    assert!(matches!(waited(open).await, Err(HostError::Stop(_))));
    let never = waited(queued).await.unwrap_err();
    assert!(
        matches!(&never, HostError::Stop(why) if why.contains("this journey cost")),
        "{never:?}"
    );
    assert_eq!(r.host.started().len(), 1);
}

#[test]
fn issue_800_a_cost_that_is_not_known_is_never_taken_for_zero() {
    use busfactory_core::live::{spent, CliFact, CliJournal};
    let attempt = Uuid::from_u128(9);
    let starting = CliFact::Starting {
        stop: "a".to_owned(),
        attempt: 1,
        account: "main".to_owned(),
        session: Uuid::from_u128(3),
        cwd: PathBuf::from("/repo"),
        replaces: None,
    };
    let sending = CliFact::PromptSending {
        delivery: Uuid::from_u128(4),
        sha256: "00".to_owned(),
    };
    let cost = |usd_micros| CliFact::Cost { usd_micros };
    let running = began("a", Status::Running);
    let read = |dir: &std::path::Path, stops: &[(String, Status)]| {
        let found = spent(dir, stops);
        found.live_unknown.map_or(Ok(found.live), Err)
    };
    let of = |facts: &[(u128, CliFact)], stops: &[(String, Status)]| {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = CliJournal::open(dir.path(), attempt).unwrap();
        for (cli, fact) in facts {
            journal.record(Uuid::from_u128(*cli), fact.clone()).unwrap();
        }
        read(dir.path(), stops)
    };
    let known = |usd: f64| Ok(BTreeMap::from([("a".to_owned(), usd)]));
    let one = [
        (1, starting.clone()),
        (1, sending.clone()),
        (1, cost(400_000)),
    ];
    assert_eq!(of(&one, &running), known(0.4));
    let mut two = one.to_vec();
    two.extend([(1, cost(900_000)), (2, starting.clone())]);
    assert_eq!(of(&two, &running), known(0.9), "the last number of a CLI");
    two.extend([(2, sending.clone()), (2, cost(200_000))]);
    assert_eq!(of(&two, &running), known(1.1), "every CLI of a stop");
    assert_eq!(of(&[(1, starting.clone())], &running), Ok(BTreeMap::new()));
    let why = of(&[(1, starting), (1, sending)], &running).unwrap_err();
    assert!(why.contains("never reported a cost"), "{why}");
    let why = of(&[], &began("a", Status::Completed)).unwrap_err();
    assert!(why.contains("says nothing about it"), "{why}");
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(read(empty.path(), &[]), Ok(BTreeMap::new()));
    assert!(read(empty.path(), &running).is_err());
    let path = busfactory_core::live::journal_path(empty.path(), attempt);
    std::fs::write(path, "{\n").unwrap();
    assert!(read(empty.path(), &running).is_err());
}

#[tokio::test]
async fn issue_800_send_gives_the_task_to_a_new_cli_and_go_on_continues_the_old_session() {
    use busfactory_core::live::{Action, CliJournal, Keep, Plan, SessionStart};
    for (answer, resumes) in [("send", false), ("go on", true)] {
        let (r, dir) = rig(scripts(1), caps(4, 8, 8));
        begin(&r, 1);
        let old = Uuid::from_u128(77);
        let plan = Plan {
            cli: Uuid::from_u128(76),
            stop: "s0".to_owned(),
            attempt: 1,
            account: "main".to_owned(),
            session: old,
            cwd: PathBuf::from("/repo/0"),
            action: Action::AskDelivery {
                delivery: Uuid::from_u128(78),
            },
        };
        let keep = Keep {
            dir: dir.path().to_owned(),
            journal: CliJournal::open(dir.path(), Uuid::from_u128(9)).unwrap(),
            plans: vec![plan],
        };
        r.journeys.keep(Uuid::from_u128(1), keep);
        let task = spawn(&r, 1, run("s0", "/repo/0"));
        let asks = || {
            let all = clis_that_ask(&r);
            all.into_iter().next()
        };
        until("it asks", || asks().is_some()).await;
        assert!(
            r.host.started().is_empty(),
            "nothing starts before the answer"
        );
        assert!(r.journeys.answer(asks().unwrap(), answer));
        started(&r, 1).await;
        let session = r.host.started()[0].launch.session;
        assert_eq!(session == SessionStart::Resume(old), resumes, "{answer}");
        complete(&r, cli_id(&r, 0), "ok").await;
        waited(task).await.unwrap();
    }
}

fn clis_that_ask(r: &Rig) -> Vec<Uuid> {
    let journeys = r.journeys.snapshot();
    let clis = journeys.values().flat_map(|j| &j.clis);
    clis.filter(|(_, row)| row.asks.is_some())
        .map(|(id, _)| *id)
        .collect()
}
