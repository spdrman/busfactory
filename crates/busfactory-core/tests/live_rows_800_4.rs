use std::path::PathBuf;

use busfactory_core::live::{
    needs_person, read_live, telemetry, Caps, Change, CliEnd, CliEvent, CliState, Journey,
    JourneyEvent, LiveFile, Registry, Usage, Wait,
};
use busfactory_core::route::sched::{JourneyState, Status};
use serde_json::json;
use uuid::Uuid;

const JOURNEY: Uuid = Uuid::from_u128(1);
const CLI: Uuid = Uuid::from_u128(11);

struct Bench(Registry);

impl Bench {
    fn new() -> Self {
        let mut b = Self(Registry::new(Caps {
            journeys: 4,
            shifts: 8,
            clis_per_account: 4,
        }));
        let (route, project) = ("fix".to_owned(), PathBuf::from("/repo"));
        b.tell(0, Change::Started { route, project });
        let change = Change::CliStarted {
            cli: CLI,
            stop: "build".to_owned(),
            attempt: 1,
            account: "claude".to_owned(),
        };
        b.tell(1_000, change);
        b
    }

    fn tell(&mut self, at_unix_ms: u64, change: Change) {
        self.0.apply(&JourneyEvent {
            journey: JOURNEY,
            at_unix_ms,
            change,
        });
    }

    fn cli(&mut self, at: u64, event: CliEvent) {
        self.tell(at, Change::Cli { cli: CLI, event });
    }

    fn state(&mut self, at: u64, state: CliState) {
        self.cli(at, CliEvent::State { state });
    }

    fn journey(&self) -> &Journey {
        &self.0.journeys()[&JOURNEY]
    }
}

fn asks_permission() -> CliState {
    CliState::Waiting {
        wait: Wait::Permission {
            tool: Some("Bash".to_owned()),
            subagent: None,
        },
    }
}

#[test]
fn a_missing_number_is_unknown_and_never_zero() {
    let mut b = Bench::new();
    let rows = telemetry(JOURNEY, b.journey(), 5_000);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].usage, None);
    let shown = serde_json::to_value(&rows[0]).unwrap();
    assert!(shown["usage"].is_null());

    let tokens_only = Usage {
        input_tokens: 10,
        output_tokens: 20,
        ..Usage::default()
    };
    b.cli(2_000, CliEvent::Usage { usage: tokens_only });
    let usage = telemetry(JOURNEY, b.journey(), 5_000)[0]
        .usage
        .clone()
        .unwrap();
    assert_eq!((usage.input_tokens, usage.estimated_cost_usd), (10, None));

    let priced = Usage {
        estimated_cost_usd: Some(0.0),
        ..Usage::default()
    };
    b.cli(3_000, CliEvent::Usage { usage: priced });
    let usage = telemetry(JOURNEY, b.journey(), 5_000)[0]
        .usage
        .clone()
        .unwrap();
    assert_eq!(usage.estimated_cost_usd, Some(0.0));
}

#[test]
fn time_in_the_state_and_time_on_the_stop_are_told_apart() {
    let mut b = Bench::new();
    b.state(2_000, CliState::Working);
    let row = &telemetry(JOURNEY, b.journey(), 5_000)[0];
    assert_eq!((row.in_state_ms, row.stop_ms), (3_000, 4_000));
    assert_eq!((row.started_ms, row.ended_ms), (1_000, None));

    let end = CliEnd::Exited { code: 0 };
    b.state(6_000, CliState::Ended { end });
    for now in [7_000, 90_000] {
        let row = &telemetry(JOURNEY, b.journey(), now)[0];
        assert_eq!(row.stop_ms, 5_000, "an ended CLI stops counting");
        assert_eq!(row.ended_ms, Some(6_000));
    }
}

#[test]
fn the_last_failure_stays_after_a_good_turn() {
    let mut b = Bench::new();
    assert_eq!(telemetry(JOURNEY, b.journey(), 5_000)[0].failure, None);
    b.cli(
        2_000,
        CliEvent::TurnEnded {
            failed: Some("rate_limit".to_owned()),
        },
    );
    b.cli(3_000, CliEvent::TurnEnded { failed: None });
    let row = &telemetry(JOURNEY, b.journey(), 5_000)[0];
    assert_eq!(row.failure.as_deref(), Some("rate_limit"));
}

#[test]
fn a_cli_that_says_nothing_for_ten_minutes_is_stalled_and_nothing_else_changes() {
    let mut b = Bench::new();
    b.state(2_000, CliState::Working);
    let quiet = telemetry(JOURNEY, b.journey(), 2_000 + 10 * 60 * 1000 - 1);
    assert!(!quiet[0].stalled);
    let stalled = telemetry(JOURNEY, b.journey(), 2_000 + 10 * 60 * 1000);
    assert!(stalled[0].stalled);
    assert_eq!(stalled[0].state, CliState::Working);
}

#[test]
fn a_journey_needs_a_person_when_a_cli_or_the_scheduler_waits_for_one() {
    let mut b = Bench::new();
    assert!(!needs_person(b.journey()));
    b.state(2_000, CliState::Working);
    assert!(!needs_person(b.journey()));

    b.state(3_000, asks_permission());
    assert!(needs_person(b.journey()));
    assert!(telemetry(JOURNEY, b.journey(), 4_000)[0].needs_person);
    b.state(4_000, CliState::Working);
    assert!(!needs_person(b.journey()));

    b.tell(
        5_000,
        Change::Asks {
            cli: CLI,
            question: Some("May I push?".to_owned()),
        },
    );
    assert!(needs_person(b.journey()));
    b.tell(
        6_000,
        Change::Asks {
            cli: CLI,
            question: None,
        },
    );
    assert!(!needs_person(b.journey()));

    let held = Change::Stop {
        stop: "build".to_owned(),
        status: Status::WaitingApproval,
    };
    b.tell(7_000, held);
    assert!(needs_person(b.journey()));
    let ok = Change::Stop {
        stop: "build".to_owned(),
        status: Status::Completed,
    };
    b.tell(8_000, ok);
    assert!(!needs_person(b.journey()));

    for state in [JourneyState::Interrupted, JourneyState::WaitingApproval] {
        b.tell(9_000, Change::State { state });
        assert!(needs_person(b.journey()), "{state:?}");
    }
    b.tell(
        10_000,
        Change::State {
            state: JourneyState::Completed,
        },
    );
    assert!(!needs_person(b.journey()));
}

#[test]
fn a_cli_that_waits_at_startup_or_with_a_question_needs_a_person() {
    let mut b = Bench::new();
    b.state(
        2_000,
        CliState::Waiting {
            wait: Wait::Startup,
        },
    );
    assert!(needs_person(b.journey()));
    b.state(
        3_000,
        CliState::Waiting {
            wait: Wait::Question,
        },
    );
    assert!(needs_person(b.journey()));
    b.state(4_000, CliState::Idle);
    assert!(!needs_person(b.journey()));
}

#[test]
fn a_journey_is_live_only_while_its_owner_holds_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let b = Bench::new();
    assert_eq!(read_live(dir.path()), None, "nobody owns it yet");

    let mut owner = LiveFile::own(dir.path()).unwrap();
    owner.write_now(b.journey(), 1_000).unwrap();
    assert_eq!(read_live(dir.path()).as_ref(), Some(b.journey()));
    assert!(
        LiveFile::own(dir.path()).is_err(),
        "a second owner is refused"
    );

    drop(owner);
    assert!(dir.path().join("live.json").exists());
    assert_eq!(
        read_live(dir.path()),
        None,
        "the file is left, the lock is not"
    );
    assert!(
        LiveFile::own(dir.path()).is_ok(),
        "a dead owner's lock is free"
    );
}

#[test]
fn the_file_is_written_at_most_once_a_second() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Bench::new();
    let mut owner = LiveFile::own(dir.path()).unwrap();
    assert!(owner.write(b.journey(), 10_000).unwrap());
    b.state(10_100, CliState::Working);
    assert!(!owner.write(b.journey(), 10_500).unwrap());
    let seen = read_live(dir.path()).unwrap();
    assert_eq!(seen.clis[&CLI].state, CliState::Starting);
    assert!(owner.write(b.journey(), 11_000).unwrap());
    let seen = read_live(dir.path()).unwrap();
    assert_eq!(seen.clis[&CLI].state, CliState::Working);
    owner.write_now(b.journey(), 11_001).unwrap();
}

#[cfg(unix)]
#[test]
fn the_file_is_private_and_leaves_no_half_written_copy() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let b = Bench::new();
    let mut owner = LiveFile::own(dir.path()).unwrap();
    owner.write_now(b.journey(), 1_000).unwrap();
    let mode = |name: &str| {
        std::fs::metadata(dir.path().join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode("live.json"), 0o600);
    assert_eq!(mode("live.lock"), 0o600);
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["live.json", "live.lock"]);
}

#[test]
fn a_deleted_or_damaged_file_is_not_a_journey() {
    let dir = tempfile::tempdir().unwrap();
    let b = Bench::new();
    let mut owner = LiveFile::own(dir.path()).unwrap();
    owner.write_now(b.journey(), 1_000).unwrap();
    std::fs::write(dir.path().join("live.json"), b"{ not json").unwrap();
    assert_eq!(read_live(dir.path()), None);
    std::fs::remove_file(dir.path().join("live.json")).unwrap();
    assert_eq!(read_live(dir.path()), None);
    std::fs::write(dir.path().join("live.json"), vec![b' '; 2 * 1024 * 1024]).unwrap();
    assert_eq!(read_live(dir.path()), None);
    owner.write_now(b.journey(), 2_000).unwrap();
    assert!(read_live(dir.path()).is_some());
}

#[tokio::test]
async fn the_file_holds_no_prompt_no_screen_text_and_no_token() {
    use busfactory_core::live::{CliHost, CliLaunch, PermissionMode, SessionStart};
    use busfactory_testkit::live_cli::{FakeCliHost, Play};
    use std::time::Duration;

    let secret_prompt = "PROMPT-SECRET-8841 deploy with token sk-live-abc123";
    let screen_text = "SCREEN-TEXT-5520 $ cat ~/.aws/credentials";
    let host = FakeCliHost::new([vec![
        Play::Hook(json!({ "hook_event_name": "SessionStart", "source": "startup" })),
        Play::AwaitPrompt,
        Play::Screen(vec![screen_text.to_owned()]),
        Play::Hook(json!({ "hook_event_name": "PermissionRequest", "tool_name": "Bash" })),
        Play::AwaitPerson,
    ]]);
    let session = Uuid::from_u128(7);
    let launch = CliLaunch {
        allowed_tools: Vec::new(),
        cli: CLI,
        session: SessionStart::New(session),
        exe: PathBuf::from("/opt/claude"),
        cwd: PathBuf::from("/repo"),
        env: Vec::new(),
        model: None,
        permission_mode: PermissionMode::default(),
        tools: None,
        denied_tools: Vec::new(),
        instructions: String::new(),
        mcp_config: PathBuf::from("/state/mcp.json"),
        cols: 80,
        rows: 24,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let mut b = Bench::new();
    {
        let cli = host.start(launch, tx).await.unwrap();
        let mut at = 2_000;
        while let Some(event) = rx.recv().await {
            if event
                == (CliEvent::State {
                    state: CliState::Idle,
                })
            {
                cli.prompt(Uuid::from_u128(3), "build", secret_prompt)
                    .await
                    .unwrap();
            }
            b.cli(at, event.clone());
            at += 100;
            if matches!(
                event,
                CliEvent::State {
                    state: CliState::Waiting { .. }
                }
            ) {
                break;
            }
        }
        assert!(cli.screen().lines[0].contains("SCREEN-TEXT"));
        cli.stop(Duration::ZERO).await;
    }
    b.tell(
        9_000,
        Change::Asks {
            cli: CLI,
            question: Some("q ".repeat(2_000)),
        },
    );
    b.tell(
        9_100,
        Change::Note {
            cli: CLI,
            text: "n".repeat(5_000),
        },
    );

    let dir = tempfile::tempdir().unwrap();
    let mut owner = LiveFile::own(dir.path()).unwrap();
    owner.write_now(b.journey(), 10_000).unwrap();
    let text = std::fs::read_to_string(dir.path().join("live.json")).unwrap();
    for banned in [
        "PROMPT-SECRET",
        "sk-live",
        "SCREEN-TEXT",
        "credentials",
        "token",
    ] {
        assert!(!text.contains(banned), "live.json holds {banned}");
    }
    assert!(
        text.len() < 8 * 1024,
        "{} bytes: what a CLI wrote is cut",
        text.len()
    );
    let seen = read_live(dir.path()).unwrap();
    assert!(matches!(seen.clis[&CLI].state, CliState::Waiting { .. }));
}
