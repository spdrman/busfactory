use std::path::PathBuf;
use std::time::Duration;

use busfactory_core::live::{
    decode, delivered, encode, frame, recover, Ask, Caps, Change, CliEnd, CliError, CliEvent,
    CliFact, CliHost, CliLaunch, CliRecord, CliState, Hook, Journey, JourneyEvent, Next,
    PermissionMode, Refusal, Registry, SessionStart, Signal, Usage, Wait, Watch, PROMPT_MAX,
    STALLED_AFTER_MS,
};
use busfactory_core::route::sched::JourneyState;
use busfactory_testkit::live_cli::{FakeCliHost, Play};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

const SESSION: Uuid = Uuid::from_u128(7);

fn hook(event: Value) -> Signal {
    let mut event = event;
    if event["session_id"].is_null() {
        event["session_id"] = json!(SESSION);
    }
    Signal::Hook(Hook::parse(event.to_string().as_bytes()).unwrap())
}

fn named(name: &str) -> Signal {
    hook(json!({ "hook_event_name": name }))
}

fn asks(tool: &str) -> CliState {
    CliState::Waiting {
        wait: Wait::Permission {
            tool: Some(tool.to_owned()),
            subagent: None,
        },
    }
}

fn working() -> Watch {
    let mut w = Watch::new(SESSION);
    w.apply(named("SessionStart"));
    w.apply(named("UserPromptSubmit"));
    assert_eq!(*w.state(), CliState::Working);
    w
}

#[test]
fn nothing_but_a_session_start_makes_a_new_cli_idle() {
    let mut w = Watch::new(SESSION);
    w.apply(Signal::StartupOverdue);
    let waits = CliState::Waiting {
        wait: Wait::Startup,
    };
    assert_eq!(*w.state(), waits);
    w.apply(named("Stop"));
    w.apply(Signal::PersonTyped);
    assert_eq!(*w.state(), waits);
    w.apply(named("SessionStart"));
    assert_eq!(*w.state(), CliState::Idle);
}

#[test]
fn a_permission_prompt_waits_until_it_is_answered() {
    let ask = json!({ "hook_event_name": "PermissionRequest", "tool_name": "Bash" });
    let ended = |tool: &str| hook(json!({ "hook_event_name": "PostToolUse", "tool_name": tool }));
    let still =
        json!({ "hook_event_name": "Notification", "notification_type": "permission_prompt" });
    let mut w = working();
    w.apply(hook(ask.clone()));
    assert_eq!(*w.state(), asks("Bash"));
    w.apply(ended("Read"));
    assert_eq!(*w.state(), asks("Bash"), "another tool ended");
    w.apply(Signal::PersonTyped);
    assert_eq!(*w.state(), CliState::Working);
    w.apply(hook(still));
    assert_eq!(*w.state(), asks("Bash"), "the prompt is still up");
    w.apply(ended("Bash"));
    assert_eq!(*w.state(), CliState::Working);
}

#[test]
fn a_turn_ends_once_and_not_while_background_work_runs() {
    let mut w = working();
    let stop = |tasks: Value| hook(json!({ "hook_event_name": "Stop", "background_tasks": tasks }));
    assert!(w.apply(stop(json!([{ "id": "1" }]))).is_empty());
    assert_eq!(*w.state(), CliState::Working);
    assert!(w
        .apply(stop(json!([])))
        .contains(&CliEvent::TurnEnded { failed: None }));
    assert_eq!(*w.state(), CliState::Idle);
    let idle = json!({ "hook_event_name": "Notification", "notification_type": "idle_prompt" });
    assert!(w.apply(hook(idle)).is_empty());
}

#[test]
fn a_failed_and_an_interrupted_turn_say_so() {
    for (event, why) in [
        (
            json!({ "hook_event_name": "StopFailure", "error": "rate_limit" }),
            "rate_limit",
        ),
        (json!({ "hook_event_name": "Interrupt" }), "interrupted"),
    ] {
        let failed = Some(why.to_owned());
        assert!(working()
            .apply(hook(event))
            .contains(&CliEvent::TurnEnded { failed }));
    }
}

#[test]
fn a_compaction_a_subagent_and_a_strange_session_do_not_end_a_turn() {
    let mut w = working();
    w.apply(hook(
        json!({ "hook_event_name": "SessionStart", "source": "compact" }),
    ));
    w.apply(hook(json!({ "hook_event_name": "Stop", "agent_id": "a1" })));
    w.apply(hook(
        json!({ "hook_event_name": "Stop", "session_id": Uuid::from_u128(8) }),
    ));
    assert_eq!(*w.state(), CliState::Working);
}

#[test]
fn a_cleared_session_is_followed_and_an_ended_cli_stays_ended() {
    let mut w = working();
    let next = Uuid::from_u128(9);
    w.apply(named("SessionEnd"));
    let events = w.apply(hook(
        json!({ "hook_event_name": "SessionStart", "source": "clear", "session_id": next }),
    ));
    assert!(events.contains(&CliEvent::Session { session: next }));
    let end = CliEnd::Signalled { signal: 9 };
    w.apply(Signal::Ended(end.clone()));
    assert!(w.apply(Signal::Ended(CliEnd::Stopped)).is_empty());
    assert_eq!(*w.state(), CliState::Ended { end });
}

#[test]
fn a_prompt_cannot_carry_keys_and_is_recognised_only_whole() {
    let id = Uuid::from_u128(5);
    let typed = frame(id, "build", "one\x1b[201~\r\n\ttwo\u{9b}\x03").unwrap();
    assert_eq!(typed.paste, "one[201~\n\ttwo");
    let seen = [typed.head.as_str(), &typed.paste, &typed.tail].concat();
    assert_eq!(delivered(&seen), Some(id));
    assert_eq!(delivered(&seen[..seen.len() - 1]), None);
    assert_eq!(delivered(&format!("x{seen}")), None);
    assert_eq!(delivered("busfactory delivery é"), None);
    assert_eq!(frame(id, "build", "\x1b\r\n"), Err(CliError::EmptyPrompt));
    let long = "a".repeat(PROMPT_MAX + 1);
    assert_eq!(
        frame(id, "build", &long),
        Err(CliError::PromptTooLong(PROMPT_MAX + 1))
    );
}

#[test]
fn no_permission_mode_skips_the_permission_checks() {
    for mode in ["bypass_permissions", "bypassPermissions", "bypass", "auto"] {
        assert!(serde_json::from_value::<PermissionMode>(json!(mode)).is_err());
    }
}

#[test]
fn an_ask_names_no_journey() {
    for ask in [
        json!({ "ask": "status" }),
        json!({ "ask": "next_stop" }),
        json!({ "ask": "note", "text": "half way" }),
        json!({ "ask": "gate", "question": "merge it?" }),
        json!({ "ask": "result", "completed": true, "summary": "done" }),
    ] {
        assert!(serde_json::from_value::<Ask>(ask.clone()).is_ok(), "{ask}");
        let mut other = ask;
        other["journey"] = json!(Uuid::from_u128(2));
        assert!(
            serde_json::from_value::<Ask>(other.clone()).is_err(),
            "{other}"
        );
    }
}

#[tokio::test]
async fn a_scripted_cli_runs_a_prompt_through_a_permission_to_its_end() {
    let host = FakeCliHost::new([vec![
        Play::Hook(json!({ "hook_event_name": "SessionStart", "source": "startup" })),
        Play::AwaitPrompt,
        Play::Hook(json!({ "hook_event_name": "PermissionRequest", "tool_name": "Bash" })),
        Play::AwaitPerson,
        Play::Hook(json!({ "hook_event_name": "Stop" })),
        Play::Exit(CliEnd::Exited { code: 0 }),
    ]]);
    let (tx, mut rx) = mpsc::channel(16);
    let launch = CliLaunch {
        cli: Uuid::from_u128(1),
        session: SessionStart::New(SESSION),
        exe: PathBuf::from("/opt/claude"),
        cwd: PathBuf::from("/repo"),
        env: Vec::new(),
        model: None,
        permission_mode: PermissionMode::default(),
        tools: None,
        denied_tools: Vec::new(),
        instructions: String::new(),
        mcp_config: PathBuf::from("/state/mcp.json"),
        allowed_tools: Vec::new(),
        cols: 120,
        rows: 40,
    };
    let cli = host.start(launch.clone(), tx.clone()).await.unwrap();
    let delivery = Uuid::from_u128(3);
    assert!(matches!(
        cli.prompt(delivery, "build", "go").await,
        Err(CliError::NotIdle(CliState::Starting))
    ));
    let state = |state| CliEvent::State { state };
    assert_eq!(rx.recv().await, Some(state(CliState::Idle)));
    cli.prompt(delivery, "build", "go").await.unwrap();
    assert_eq!(rx.recv().await, Some(CliEvent::PromptSeen { delivery }));
    assert_eq!(rx.recv().await, Some(state(CliState::Working)));
    assert_eq!(rx.recv().await, Some(state(asks("Bash"))));
    cli.person_typed(b"1").await.unwrap();
    assert_eq!(rx.recv().await, Some(state(CliState::Working)));
    assert_eq!(rx.recv().await, Some(CliEvent::TurnEnded { failed: None }));
    assert_eq!(rx.recv().await, Some(state(CliState::Idle)));
    let end = CliEnd::Exited { code: 0 };
    assert_eq!(
        rx.recv().await,
        Some(state(CliState::Ended { end: end.clone() }))
    );
    assert_eq!(cli.stop(Duration::ZERO).await, end);
    assert_eq!(host.started()[0].keys(), [b"1".to_vec()]);
    assert!(matches!(
        host.start(launch, tx).await,
        Err(CliError::Refused(_))
    ));
}

struct Bench(Registry);

impl Bench {
    fn tell(&mut self, journey: u128, at_unix_ms: u64, change: Change) {
        let event = JourneyEvent {
            journey: Uuid::from_u128(journey),
            at_unix_ms,
            change,
        };
        let line = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<JourneyEvent>(&line).unwrap(), event);
        self.0.apply(&event);
    }

    fn journey(&mut self, id: u128) {
        let (route, project) = ("fix".to_owned(), PathBuf::from("/repo"));
        self.tell(id, 0, Change::Started { route, project });
    }

    fn cli(&mut self, journey: u128, cli: u128, account: &str) {
        let change = Change::CliStarted {
            cli: Uuid::from_u128(cli),
            stop: "build".to_owned(),
            attempt: 1,
            account: account.to_owned(),
        };
        self.tell(journey, 0, change);
    }

    fn event(&mut self, journey: u128, cli: u128, at: u64, event: CliEvent) {
        let cli = Uuid::from_u128(cli);
        self.tell(journey, at, Change::Cli { cli, event });
    }
}

fn bench(journeys: usize, shifts: usize, clis_per_account: usize) -> Bench {
    Bench(Registry::new(Caps {
        journeys,
        shifts,
        clis_per_account,
    }))
}

#[test]
fn a_journey_past_the_limit_is_refused_until_one_ends() {
    let mut b = bench(2, 8, 8);
    b.journey(1);
    b.journey(2);
    let refused = b.0.room_for_journey().unwrap_err();
    assert_eq!(refused, Refusal::Journeys { live: 2, max: 2 });
    assert!(refused.to_string().contains("limits.max_live_journeys"));
    let state = JourneyState::WaitingApproval;
    b.tell(1, 1, Change::State { state });
    assert!(b.0.room_for_journey().is_err());
    let state = JourneyState::Completed;
    b.tell(1, 2, Change::State { state });
    assert_eq!(b.0.room_for_journey(), Ok(()));
}

#[test]
fn the_shift_and_account_limits_hold_across_journeys() {
    let mut b = bench(4, 4, 2);
    b.journey(1);
    b.journey(2);
    b.cli(1, 11, "claude");
    b.cli(2, 21, "claude");
    assert!(matches!(
        b.0.room_for_cli("claude", 0),
        Err(Refusal::Account {
            live: 2,
            max: 2,
            ..
        })
    ));
    assert_eq!(b.0.room_for_cli("other", 1), Ok(()));
    assert_eq!(
        b.0.room_for_cli("other", 2),
        Err(Refusal::Shifts { live: 4, max: 4 })
    );
    let end = CliEnd::Stopped;
    let state = CliState::Ended { end };
    b.event(1, 11, 1, CliEvent::State { state });
    assert_eq!(b.0.room_for_cli("claude", 0), Ok(()));
}

#[test]
fn a_tab_closes_only_when_its_journey_and_its_clis_have_ended() {
    let mut b = bench(4, 8, 8);
    b.journey(1);
    b.cli(1, 11, "claude");
    let state = JourneyState::Cancelled;
    b.tell(1, 1, Change::State { state });
    let id = Uuid::from_u128(1);
    assert_eq!(b.0.may_close(id), Err(Refusal::StillGoing { clis: 1 }));
    b.tell(1, 2, Change::Closed);
    assert!(b.0.journeys().contains_key(&id));
    let end = CliEnd::Stopped;
    let state = CliState::Ended { end };
    b.event(1, 11, 3, CliEvent::State { state });
    b.tell(1, 4, Change::Closed);
    assert!(b.0.journeys().is_empty());
}

#[test]
fn a_row_carries_usage_and_questions_and_says_when_it_stalled() {
    let mut b = bench(4, 8, 8);
    b.journey(1);
    b.cli(1, 11, "claude");
    let usage = Usage {
        output_tokens: 9,
        ..Usage::default()
    };
    let told = usage.clone();
    b.event(1, 11, 5, CliEvent::Usage { usage: told });
    let state = CliState::Working;
    b.event(1, 11, 10, CliEvent::State { state });
    let cli = Uuid::from_u128(11);
    let question = Some("merge it?".to_owned());
    b.tell(1, 11, Change::Asks { cli, question });
    let text = "tests are green".to_owned();
    b.tell(1, 12, Change::Note { cli, text });
    let journey = &b.0.journeys()[&Uuid::from_u128(1)];
    let kept = serde_json::to_string(journey).unwrap();
    assert_eq!(serde_json::from_str::<Journey>(&kept).unwrap(), *journey);
    let row = &journey.clis[&cli];
    assert_eq!(row.note.as_deref(), Some("tests are green"));
    assert_eq!(row.usage.as_ref(), Some(&usage));
    assert_eq!(row.asks.as_deref(), Some("merge it?"));
    assert!(!row.stalled(9 + STALLED_AFTER_MS));
    assert!(row.stalled(10 + STALLED_AFTER_MS));
}

fn journal(facts: Vec<(u128, CliFact)>) -> Vec<CliRecord> {
    facts
        .into_iter()
        .zip(1..)
        .map(|((cli, fact), seq)| CliRecord {
            version: 1,
            seq,
            at_unix_ms: seq,
            cli: Uuid::from_u128(cli),
            fact,
        })
        .collect()
}

fn starting(replaces: Option<u128>) -> CliFact {
    CliFact::Starting {
        stop: "build".to_owned(),
        attempt: 1,
        account: "claude".to_owned(),
        session: SESSION,
        cwd: PathBuf::from("/repo"),
        replaces: replaces.map(Uuid::from_u128),
    }
}

#[test]
fn a_cli_journal_reads_back_drops_a_torn_line_and_refuses_a_newer_version() {
    let records = journal(vec![
        (1, starting(None)),
        (
            1,
            CliFact::Started {
                pid: 42,
                began: "Fri Dec 25 10:00:00 2026".to_owned(),
            },
        ),
    ]);
    let text: String = records.iter().map(|r| encode(r).unwrap()).collect();
    assert_eq!(decode(&text).unwrap(), records);
    assert_eq!(decode(&text[..text.len() - 1]).unwrap(), records[..1]);
    assert_eq!(decode("").unwrap(), []);
    let newer = text.replace("\"version\":1", "\"version\":2");
    assert!(decode(&newer).unwrap_err().contains("newer busfactory"));
    assert!(decode(&text.replace("\"seq\":2", "\"seq\":3")).is_err());
    let strange = text.replace("\"fact\":\"started\"", "\"fact\":\"moved\"");
    assert_eq!(decode(&strange).unwrap()[1].fact, CliFact::Unknown);
}

#[test]
fn a_restart_never_does_a_thing_twice() {
    let delivery = Uuid::from_u128(3);
    let sending = CliFact::PromptSending {
        delivery,
        sha256: "00".to_owned(),
    };
    let seen = CliFact::PromptSeen { delivery };
    let result = CliFact::Result {
        completed: true,
        summary_file: "out-build.txt".to_owned(),
    };
    let ended = |end| CliFact::Ended { end };
    let crash = CliEnd::Exited { code: 1 };
    let reported = Next::ReportResult {
        completed: true,
        summary_file: "out-build.txt".to_owned(),
    };
    for (facts, next) in [
        (vec![], Next::StartFresh),
        (vec![sending.clone()], Next::LookForDelivery { delivery }),
        (vec![sending.clone(), seen.clone()], Next::ResumeSession),
        (
            vec![sending.clone(), seen.clone(), ended(CliEnd::Stopped)],
            Next::ResumeSession,
        ),
        (
            vec![sending.clone(), seen.clone(), ended(crash.clone())],
            Next::ReportEnd { end: crash.clone() },
        ),
        (
            vec![sending.clone(), seen.clone(), result, ended(crash)],
            reported,
        ),
        (vec![CliFact::Unknown], Next::AskPerson),
    ] {
        let mut all = vec![(1, starting(None))];
        all.extend(facts.into_iter().map(|f| (1, f)));
        assert_eq!(recover(&journal(all))[&Uuid::from_u128(1)].next, next);
    }
    let pid = CliFact::Started {
        pid: 42,
        began: "then".to_owned(),
    };
    let replaced = recover(&journal(vec![
        (1, starting(None)),
        (1, pid.clone()),
        (1, sending),
        (1, seen),
        (2, starting(Some(1))),
        (2, pid),
    ]));
    assert_eq!(replaced.len(), 1);
    let two = &replaced[&Uuid::from_u128(2)];
    assert_eq!(two.next, Next::ResumeSession);
    assert_eq!(two.leftover, Some((42, "then".to_owned())));
}
