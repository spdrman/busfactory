use std::path::PathBuf;
use std::time::Duration;

use busfactory_core::live::{
    Change, CliEnd, CliEvent, CliHost, CliLaunch, CliState, Journey, JourneyEvent, PermissionMode,
    Screen, SessionStart, Usage, Wait,
};
use busfactory_core::route::sched::{JourneyState, Status};
use busfactory_testkit::live_cli::{FakeCliHost, Play};
use busfactory_tui::journeys::{encode, Action, Selected, Tabs};
use busfactory_tui::Theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Terminal;
use serde_json::json;
use uuid::Uuid;

const NOW: u64 = 1_800_000_600_000;
const T0: u64 = 1_800_000_000_000;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn ch(c: char) -> KeyEvent {
    key(KeyCode::Char(c))
}

fn next_tab() -> KeyEvent {
    KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL)
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

struct Rig(Tabs);

impl Rig {
    fn new() -> Self {
        Self(Tabs::default())
    }

    fn tell(&mut self, journey: u128, at: u64, change: Change) {
        self.0.apply(&JourneyEvent {
            journey: id(journey),
            at_unix_ms: at,
            change,
        });
    }

    fn journey(&mut self, n: u128, route: &str) {
        let change = Change::Started {
            route: route.to_owned(),
            project: PathBuf::from("/work/shop"),
        };
        self.tell(n, T0, change);
        self.tell(
            n,
            T0,
            Change::State {
                state: JourneyState::Running,
            },
        );
    }

    fn cli(&mut self, journey: u128, cli: u128, stop: &str, account: &str) {
        let change = Change::CliStarted {
            cli: id(cli),
            stop: stop.to_owned(),
            attempt: 1,
            account: account.to_owned(),
        };
        self.tell(journey, T0 + 1_000, change);
    }

    fn state(&mut self, journey: u128, cli: u128, at: u64, state: CliState) {
        let event = CliEvent::State { state };
        self.tell(
            journey,
            at,
            Change::Cli {
                cli: id(cli),
                event,
            },
        );
    }

    fn usage(&mut self, journey: u128, cli: u128, usage: Usage) {
        let event = CliEvent::Usage { usage };
        self.tell(
            journey,
            T0 + 5_000,
            Change::Cli {
                cli: id(cli),
                event,
            },
        );
    }

    fn press(&mut self, key: KeyEvent) -> Action {
        self.0.key(key)
    }

    fn snapshot(&self) -> Vec<(Uuid, Journey)> {
        self.0
            .journeys()
            .into_iter()
            .map(|(i, j)| (i, j.clone()))
            .collect()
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

fn busy_rig() -> Rig {
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    r.state(1, 11, T0 + 2_000, CliState::Working);
    r.usage(
        1,
        11,
        Usage {
            input_tokens: 41_200,
            output_tokens: 3_900,
            cache_read_tokens: 120_000,
            cache_write_tokens: 9_000,
            estimated_cost_usd: Some(0.42),
        },
    );
    r.cli(1, 12, "test", "claude");
    r.state(1, 12, T0 + 3_000, CliState::Idle);
    r.journey(2, "review");
    r.cli(2, 21, "read", "work");
    r.state(2, 21, T0 + 2_000, CliState::Working);
    r.journey(3, "release");
    r.cli(3, 31, "tag", "claude");
    r.state(3, 31, T0 + 2_000, CliState::Working);
    r
}

fn needs_a_person_rig() -> Rig {
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    r.state(1, 11, T0 + 2_000, CliState::Working);
    r.usage(
        1,
        11,
        Usage {
            input_tokens: 41_200,
            output_tokens: 3_900,
            cache_read_tokens: 120_000,
            cache_write_tokens: 9_000,
            estimated_cost_usd: Some(0.42),
        },
    );
    r.cli(1, 12, "test", "claude");
    r.state(1, 12, T0 + 400_000, asks_permission());
    r.tell(
        1,
        T0 + 410_000,
        Change::Asks {
            cli: id(12),
            question: Some("Push the branch to origin?".to_owned()),
        },
    );
    r.journey(2, "review");
    r.cli(2, 21, "read", "work");
    r.state(2, 21, T0 + 2_000, CliState::Working);
    r
}

fn draw(tabs: &Tabs, size: (u16, u16), theme: Theme) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(size.0, size.1)).unwrap();
    term.draw(|f| tabs.render(f.area(), f.buffer_mut(), &theme, NOW))
        .unwrap();
    term.backend().buffer().clone()
}

fn text(buf: &Buffer) -> String {
    busfactory_testkit::tui::frame_of(buf).text
}

#[test]
fn switching_tabs_sends_nothing_to_any_journey_or_cli() {
    let mut r = busy_rig();
    let before = r.snapshot();
    assert_eq!(r.0.selected(), Selected::Main);
    let mut seen = vec![r.0.selected()];
    for _ in 0..4 {
        assert_eq!(r.press(next_tab()), Action::Nothing);
        seen.push(r.0.selected());
    }
    for _ in 0..4 {
        assert_eq!(
            r.press(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL)),
            Action::Nothing
        );
        seen.push(r.0.selected());
    }
    assert_eq!(
        r.press(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT)),
        Action::Nothing
    );
    seen.push(r.0.selected());
    assert!(seen.contains(&Selected::Journey(id(1))));
    assert!(seen.contains(&Selected::Journey(id(2))));
    assert!(seen.contains(&Selected::Journey(id(3))));
    assert_eq!(r.snapshot(), before, "no journey or CLI changed");
    assert_eq!(r.0.keyboard(), None);
    assert_eq!(r.0.closing(), None);
}

#[test]
fn the_first_tab_is_the_screen_there_is_now_and_keeps_its_keys() {
    let mut r = Rig::new();
    assert_eq!(r.press(ch('a')), Action::Pass);
    assert_eq!(
        r.press(next_tab()),
        Action::Pass,
        "no journey, no tab to go to"
    );
    r.journey(1, "fix");
    assert_eq!(r.press(ch('w')), Action::Pass);
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Pass);
    assert_eq!(r.0.titles().len(), 2);
    assert_eq!(r.0.selected(), Selected::Main);
}

#[test]
fn a_tab_opens_without_taking_the_focus() {
    let mut r = Rig::new();
    r.journey(1, "fix");
    assert_eq!(r.0.selected(), Selected::Main);
    r.press(next_tab());
    r.journey(2, "review");
    assert_eq!(r.0.selected(), Selected::Journey(id(1)));
}

#[test]
fn closing_the_tab_of_a_going_journey_asks_and_keep_is_the_default() {
    let mut r = busy_rig();
    r.press(next_tab());
    assert_eq!(r.press(ch('w')), Action::Nothing);
    assert_eq!(r.0.closing(), Some(id(1)));
    assert!(
        r.0.keep_chosen(),
        "Keep is what Enter does when nothing was chosen"
    );
    let shown = text(&draw(&r.0, (80, 24), Theme::recording()));
    assert!(shown.contains("Keep") && shown.contains("Stop"), "{shown}");

    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert_eq!(r.0.closing(), None);
    assert!(
        r.0.titles().iter().any(|t| t.contains("fix")),
        "the tab stayed"
    );

    r.press(ch('w'));
    for letter in ['s', 'k', 'y', 'w'] {
        assert_eq!(r.press(ch(letter)), Action::Nothing);
        assert_eq!(r.0.closing(), Some(id(1)), "{letter} chose something");
    }
    assert_eq!(r.press(key(KeyCode::Esc)), Action::Nothing);
    assert_eq!(r.0.closing(), None);
    assert!(r.0.titles().iter().any(|t| t.contains("fix")));
    assert!(!r
        .snapshot()
        .iter()
        .any(|(_, j)| j.state == JourneyState::Cancelled));
}

#[test]
fn stop_and_close_stops_the_journey_and_the_tab_goes_when_it_has_ended() {
    let mut r = busy_rig();
    r.press(next_tab());
    r.press(ch('w'));
    r.press(key(KeyCode::Right));
    assert!(!r.0.keep_chosen());
    assert_eq!(
        r.press(key(KeyCode::Enter)),
        Action::Stop { journey: id(1) }
    );
    assert!(
        r.0.titles().iter().any(|t| t.contains("fix")),
        "it is still going"
    );

    r.state(
        1,
        11,
        NOW,
        CliState::Ended {
            end: CliEnd::Stopped,
        },
    );
    r.state(
        1,
        12,
        NOW,
        CliState::Ended {
            end: CliEnd::Stopped,
        },
    );
    assert!(
        r.0.titles().iter().any(|t| t.contains("fix")),
        "the journey itself is not over yet"
    );
    r.tell(
        1,
        NOW,
        Change::State {
            state: JourneyState::Cancelled,
        },
    );
    assert!(
        !r.0.titles().iter().any(|t| t.contains("fix")),
        "{:?}",
        r.0.titles()
    );
    assert_eq!(r.0.selected(), Selected::Main);
    assert!(
        r.0.titles().iter().any(|t| t.contains("review")),
        "the others are left alone"
    );
}

#[test]
fn a_tab_of_a_journey_that_is_over_asks_too_and_stops_nothing() {
    let mut r = busy_rig();
    r.state(
        2,
        21,
        NOW,
        CliState::Ended {
            end: CliEnd::Exited { code: 0 },
        },
    );
    r.tell(
        2,
        NOW,
        Change::State {
            state: JourneyState::Completed,
        },
    );
    r.press(next_tab());
    r.press(next_tab());
    assert_eq!(r.0.selected(), Selected::Journey(id(2)));
    r.press(ch('w'));
    assert_eq!(r.0.closing(), Some(id(2)));
    assert!(frame_texts(&r, (80, 24)).contains("Close the tab of \"review\"?"));
    r.press(key(KeyCode::Right));
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert_eq!(r.0.closing(), None);
    assert!(!r.0.titles().iter().any(|t| t.contains("review")));
}

#[test]
fn a_read_only_tab_asks_stops_nothing_and_stays_closed() {
    let mut owned = busy_rig();
    let other = {
        let mut o = Rig::new();
        o.journey(9, "nightly");
        o.cli(9, 91, "scan", "claude");
        o.state(9, 91, T0 + 2_000, CliState::Working);
        o.snapshot()
    };
    owned.0.follow(other.clone());
    assert!(owned
        .0
        .titles()
        .iter()
        .any(|t| t.contains("nightly") && t.contains("(ro)")));
    for _ in 0..4 {
        owned.press(next_tab());
    }
    assert_eq!(owned.0.selected(), Selected::Journey(id(9)));
    assert_eq!(owned.press(ch('w')), Action::Nothing);
    owned.press(key(KeyCode::Right));
    assert_eq!(owned.press(key(KeyCode::Enter)), Action::Nothing);
    assert!(!owned.0.titles().iter().any(|t| t.contains("nightly")));
    owned.0.follow(other);
    assert!(
        !owned.0.titles().iter().any(|t| t.contains("nightly")),
        "it does not come back"
    );
    owned.0.follow(Vec::new());
    assert_eq!(owned.0.titles().len(), 5);
}

#[test]
fn a_read_only_tab_never_gives_the_keyboard() {
    let mut o = Rig::new();
    o.journey(9, "nightly");
    o.cli(9, 91, "scan", "claude");
    o.state(9, 91, T0 + 2_000, CliState::Idle);
    let mut r = Rig::new();
    r.0.follow(o.snapshot());
    r.press(next_tab());
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert_eq!(r.0.keyboard(), None);
}

fn launch() -> CliLaunch {
    CliLaunch {
        allowed_tools: Vec::new(),
        cli: id(11),
        session: SessionStart::New(id(7)),
        exe: PathBuf::from("/opt/claude"),
        cwd: PathBuf::from("/work/shop"),
        env: Vec::new(),
        model: None,
        permission_mode: PermissionMode::default(),
        tools: None,
        denied_tools: Vec::new(),
        instructions: String::new(),
        mcp_config: PathBuf::from("/state/mcp.json"),
        cols: 80,
        rows: 24,
    }
}

#[tokio::test]
async fn with_the_keyboard_given_every_key_but_ctrl_close_bracket_reaches_the_cli() {
    let host = FakeCliHost::new([vec![
        Play::Hook(json!({ "hook_event_name": "SessionStart", "source": "startup" })),
        Play::AwaitPerson,
    ]]);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let cli = host.start(launch(), tx).await.unwrap();
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    while let Some(event) = rx.recv().await {
        let idle = event
            == CliEvent::State {
                state: CliState::Idle,
            };
        r.tell(1, T0 + 2_000, Change::Cli { cli: id(11), event });
        if idle {
            break;
        }
    }
    r.press(next_tab());
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert_eq!(r.0.keyboard(), Some(id(11)));
    let shown = text(&draw(&r.0, (80, 24), Theme::recording()));
    assert!(shown.contains("Ctrl+]"), "{shown}");

    let typed = [
        ctrl('c'),
        key(KeyCode::Esc),
        key(KeyCode::Tab),
        key(KeyCode::Up),
        ch('w'),
        ch('q'),
        next_tab(),
        ctrl('w'),
        KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT),
        key(KeyCode::Enter),
        key(KeyCode::Backspace),
        ctrl('d'),
    ];
    let mut want = Vec::new();
    for k in typed {
        let Action::Type { cli: to, bytes } = r.press(k) else {
            panic!("{k:?} did not reach the CLI");
        };
        assert_eq!(to, id(11));
        assert_eq!(Some(bytes.clone()), encode(k));
        cli.person_typed(&bytes).await.unwrap();
        want.push(bytes);
    }
    assert_eq!(host.started()[0].keys(), want);
    assert_eq!(
        r.0.selected(),
        Selected::Journey(id(1)),
        "not even tab keys are kept"
    );

    for back in [ctrl(']'), ctrl('5')] {
        let mut again = Rig::new();
        again.journey(1, "fix");
        again.cli(1, 11, "build", "claude");
        again.state(1, 11, T0 + 2_000, CliState::Idle);
        again.press(next_tab());
        again.press(key(KeyCode::Enter));
        assert_eq!(again.0.keyboard(), Some(id(11)));
        assert_eq!(again.press(back), Action::Nothing);
        assert_eq!(again.0.keyboard(), None);
    }
    assert_eq!(r.press(ctrl(']')), Action::Nothing);
    assert_eq!(r.0.keyboard(), None);
    assert_eq!(host.started()[0].keys(), want, "Ctrl+] was not typed");

    for k in [
        ctrl('c'),
        key(KeyCode::Esc),
        ch('q'),
        ch('x'),
        key(KeyCode::Backspace),
    ] {
        let action = r.press(k);
        assert!(
            !matches!(action, Action::Type { .. }),
            "{k:?} reached a CLI without the keyboard"
        );
    }
    assert_eq!(host.started()[0].keys(), want);
    cli.stop(Duration::ZERO).await;
}

#[test]
fn the_keyboard_is_given_only_to_a_cli_that_waits_or_is_idle() {
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    r.press(next_tab());
    for state in [CliState::Starting, CliState::Working] {
        r.state(1, 11, T0 + 2_000, state);
        assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
        assert_eq!(r.0.keyboard(), None);
    }
    for state in [
        CliState::Idle,
        asks_permission(),
        CliState::Waiting {
            wait: Wait::Startup,
        },
        CliState::Waiting {
            wait: Wait::Question,
        },
    ] {
        r.state(1, 11, T0 + 3_000, state.clone());
        r.press(key(KeyCode::Enter));
        assert_eq!(r.0.keyboard(), Some(id(11)), "{state:?}");
        r.press(ctrl(']'));
    }
}

#[test]
fn a_cli_that_ends_takes_the_keyboard_back() {
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    r.state(1, 11, T0 + 2_000, CliState::Idle);
    r.press(next_tab());
    r.press(key(KeyCode::Enter));
    assert_eq!(r.0.keyboard(), Some(id(11)));
    r.state(
        1,
        11,
        T0 + 3_000,
        CliState::Ended {
            end: CliEnd::Exited { code: 1 },
        },
    );
    assert_eq!(r.0.keyboard(), None);
    assert!(!matches!(r.press(ch('a')), Action::Type { .. }));
}

#[test]
fn the_cli_list_is_chosen_with_the_arrows_and_the_keyboard_goes_to_the_chosen_one() {
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    r.state(1, 11, T0 + 2_000, CliState::Idle);
    r.tell(
        1,
        T0 + 2_500,
        Change::Cli {
            cli: id(11),
            event: CliEvent::State {
                state: CliState::Idle,
            },
        },
    );
    r.cli(1, 12, "test", "claude");
    r.state(1, 12, T0 + 3_000, CliState::Idle);
    r.press(next_tab());
    r.press(key(KeyCode::Down));
    r.press(key(KeyCode::Enter));
    assert_eq!(r.0.keyboard(), Some(id(12)));
    assert!(matches!(r.press(ch('x')), Action::Type { cli, .. } if cli == id(12)));
}

#[test]
fn a_paste_goes_to_the_cli_only_with_the_keyboard_and_cannot_end_itself() {
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    r.state(1, 11, T0 + 2_000, CliState::Idle);
    r.press(next_tab());
    assert_eq!(r.0.paste("hello"), Action::Nothing);
    r.press(key(KeyCode::Enter));
    let Action::Type { bytes, .. } = r.0.paste("a\x1b[201~b") else {
        panic!("no paste")
    };
    assert_eq!(bytes, b"\x1b[200~a[201~b\x1b[201~");
}

#[test]
fn keys_are_encoded_the_way_a_terminal_sends_them() {
    let table: [(KeyEvent, &[u8]); 16] = [
        (ch('a'), b"a"),
        (ch('é'), "é".as_bytes()),
        (ctrl('c'), &[3]),
        (ctrl('['), &[27]),
        (key(KeyCode::Esc), &[27]),
        (key(KeyCode::Enter), b"\r"),
        (key(KeyCode::Tab), b"\t"),
        (key(KeyCode::BackTab), b"\x1b[Z"),
        (key(KeyCode::Backspace), &[127]),
        (key(KeyCode::Up), b"\x1b[A"),
        (key(KeyCode::Left), b"\x1b[D"),
        (key(KeyCode::Delete), b"\x1b[3~"),
        (key(KeyCode::PageUp), b"\x1b[5~"),
        (key(KeyCode::F(5)), b"\x1b[15~"),
        (key(KeyCode::F(1)), b"\x1bOP"),
        (
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT),
            b"\x1bx",
        ),
    ];
    for (k, want) in table {
        assert_eq!(encode(k).as_deref(), Some(want), "{k:?}");
    }
    let mut released = ch('a');
    released.kind = crossterm::event::KeyEventKind::Release;
    assert_eq!(encode(released), None);
    assert_eq!(encode(key(KeyCode::Null)), None);
}

fn frame_texts(rig: &Rig, size: (u16, u16)) -> String {
    text(&draw(&rig.0, size, Theme::mono()))
}

#[test]
fn a_journey_that_needs_a_person_is_marked_without_relying_on_colour() {
    let r = needs_a_person_rig();
    let titles = r.0.titles();
    assert!(titles[1].contains('!'), "{titles:?}");
    assert!(!titles[2].contains('!'), "{titles:?}");

    let mut r = r;
    r.press(next_tab());
    let shown = frame_texts(&r, (80, 24));
    let tab_bar = shown.lines().next().unwrap();
    assert!(tab_bar.contains("fix !"), "{tab_bar}");
    assert!(!tab_bar.contains("review !"), "{tab_bar}");
    assert!(shown.contains("needs a person"), "{shown}");
    assert!(shown.contains("waiting: permission (Bash)"), "{shown}");
    assert!(shown.contains("Push the branch to origin?"), "{shown}");

    let styles = busfactory_testkit::tui::frame_of(&draw(&r.0, (80, 24), Theme::mono())).styles;
    assert!(
        !styles.contains("fg=#") && !styles.contains("bg=#"),
        "no colour was used: {styles}"
    );

    let mut calm = busy_rig();
    calm.press(next_tab());
    let calm_text = frame_texts(&calm, (80, 24));
    assert!(!calm_text.contains('!'), "{calm_text}");
    assert!(!calm_text.contains("needs a person"));
}

#[test]
fn the_scheduler_holding_a_stop_for_a_person_marks_the_tab_too() {
    let mut r = busy_rig();
    r.tell(
        2,
        NOW,
        Change::Stop {
            stop: "read".to_owned(),
            status: Status::WaitingApproval,
        },
    );
    assert!(r.0.titles()[2].contains('!'));
    r.tell(
        2,
        NOW,
        Change::State {
            state: JourneyState::Interrupted,
        },
    );
    r.press(next_tab());
    r.press(next_tab());
    let shown = frame_texts(&r, (80, 24));
    assert!(shown.contains("needs a person"), "{shown}");
    assert!(shown.contains("interrupted"), "{shown}");
}

fn linear(c: Color) -> [f64; 3] {
    let Color::Rgb(r, g, b) = c else {
        panic!("not rgb: {c:?}")
    };
    [r, g, b].map(|v| {
        let v = f64::from(v) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn ratio(a: Color, b: Color) -> f64 {
    let lum = |c| {
        let [r, g, b] = linear(c);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[test]
fn every_drawn_character_passes_aa_in_both_themes_at_both_widths() {
    let mut r = needs_a_person_rig();
    r.press(next_tab());
    r.0.set_screen(
        id(12),
        Screen {
            revision: 1,
            lines: vec!["Allow Bash: git push origin main? (y/n)".to_owned()],
            cursor: None,
        },
    );
    let mut asked = needs_a_person_rig();
    asked.press(next_tab());
    asked.press(key(KeyCode::Down));
    asked.press(ch('a'));
    asked
        .0
        .set_waiting(vec![(id(1), "ship".into(), "no slot is free".into())]);
    let mut all = needs_a_person_rig();
    all.0
        .set_waiting(vec![(id(1), "ship".into(), "no slot is free".into())]);
    for _ in 0..3 {
        all.press(next_tab());
    }
    assert_eq!(all.0.selected(), Selected::Overview);
    let shown = frame_texts(&all, (160, 40));
    assert!(shown.contains("ship waits: no slot is free"), "{shown}");
    assert!(shown.contains("asks: Push the branch"), "{shown}");
    assert!(frame_texts(&asked, (160, 40)).contains("answer to test: _"));
    let mut quits = busy_rig();
    assert!(quits.0.ask_to_quit());
    let mut drops = busy_rig();
    drops.press(next_tab());
    let state = JourneyState::Interrupted;
    drops.tell(1, NOW, Change::State { state });
    drops.press(ch('d'));
    let mut told = tour_rig(false);
    told.press(ch('a'));
    let why = "its cost is not known, start it anew".to_owned();
    told.0.set_refused(std::iter::once((id(1), why)).collect());
    let shown = frame_texts(&told, (160, 40));
    assert!(shown.contains("It did not go on: its cost is not known"));
    assert!(shown.contains("asks you nothing now"));
    let themes = [("dark", Theme::recording()), ("light", Theme::light())];
    for ((name, theme), r) in themes
        .into_iter()
        .flat_map(|theme| [&r, &asked, &all, &quits, &drops, &told].map(|r| (theme, r)))
    {
        for size in [(80, 24), (160, 40)] {
            let buf = draw(&r.0, size, theme);
            let mut lowest = f64::MAX;
            for y in 0..buf.area.height {
                for x in 0..buf.area.width {
                    let cell = &buf[(x, y)];
                    if cell.symbol().trim().is_empty() {
                        continue;
                    }
                    let got = ratio(cell.fg, cell.bg);
                    lowest = lowest.min(got);
                    assert!(
                        got >= 4.5,
                        "{name} {size:?} ({x},{y}) {:?}: {got:.2}",
                        cell.symbol()
                    );
                }
            }
            println!("{name} {size:?}: lowest text ratio {lowest:.2}");
        }
    }
}

#[test]
fn the_key_pairs_are_measured() {
    for (name, t) in [("dark", Theme::recording()), ("light", Theme::light())] {
        let pairs = [
            ("fg on panel", t.fg, t.panel, 4.5),
            ("fg on selected", t.fg, t.selected, 4.5),
            ("dim_text on panel", t.dim_text, t.panel, 4.5),
            ("dim_text on selected", t.dim_text, t.selected, 4.5),
            ("warn on panel (needs a person)", t.warn, t.panel, 4.5),
            ("warn on selected", t.warn, t.selected, 4.5),
            ("error on panel (failure)", t.error, t.panel, 4.5),
            ("ok on panel", t.ok, t.panel, 4.5),
            ("focus on panel (keyboard line, UI)", t.focus, t.panel, 3.0),
        ];
        for (label, fg, bg, min) in pairs {
            let got = ratio(fg, bg);
            println!("{name}: {label} = {got:.2}");
            assert!(got >= min, "{name}: {label} is {got:.2}");
        }
    }
}

#[test]
fn cost_is_an_estimate_and_a_missing_number_is_unknown() {
    let mut r = busy_rig();
    r.press(next_tab());
    let shown = frame_texts(&r, (80, 24));
    let build = shown.lines().find(|l| l.contains("build")).unwrap();
    assert!(build.contains("~$0.42"), "{build}");
    assert!(build.contains("45.1k"), "{build}");
    let test_row = shown
        .lines()
        .find(|l| l.contains("test") && l.contains("idle"))
        .unwrap();
    assert!(test_row.contains('?'), "{test_row}");
    assert!(
        !test_row.contains("$0") && !test_row.contains(" 0 "),
        "unknown is not zero: {test_row}"
    );
    assert!(shown.contains("cost~") || shown.contains("est"), "{shown}");

    r.usage(
        1,
        12,
        Usage {
            input_tokens: 5,
            ..Usage::default()
        },
    );
    let shown = frame_texts(&r, (80, 24));
    let row = shown
        .lines()
        .find(|l| l.contains("test") && l.contains("idle"))
        .unwrap();
    assert!(
        row.contains('5') && row.contains('?'),
        "tokens known, cost unknown: {row}"
    );
    assert!(!row.contains("$0"), "{row}");
}

#[test]
fn at_eighty_columns_the_table_keeps_what_a_person_needs_and_wide_adds_more() {
    let mut r = needs_a_person_rig();
    r.tell(
        1,
        NOW - 5_000,
        Change::Cli {
            cli: id(12),
            event: CliEvent::TurnEnded {
                failed: Some("rate_limit".to_owned()),
            },
        },
    );
    r.press(next_tab());
    let narrow = frame_texts(&r, (80, 24));
    for want in [
        "build",
        "test",
        "working",
        "waiting: permission",
        "~$0.42",
        "45.1k",
    ] {
        assert!(narrow.contains(want), "narrow lacks {want}\n{narrow}");
    }
    assert!(narrow.lines().all(|l| l.chars().count() <= 80));
    assert!(!narrow.contains("claude"), "the account is only for wide");
    assert!(!narrow.contains("rate_limit"));

    let wide = frame_texts(&r, (160, 40));
    for want in [
        "build",
        "test",
        "working",
        "waiting: permission",
        "~$0.42",
        "claude",
        "rate_limit",
        "in 41.2k",
        "out 3.9k",
    ] {
        assert!(wide.contains(want), "wide lacks {want}\n{wide}");
    }
    assert!(wide.lines().all(|l| l.chars().count() <= 160));
}

#[test]
fn the_screen_of_the_chosen_cli_is_plain_text() {
    let mut r = busy_rig();
    r.press(next_tab());
    let dirty = "ok \x1b[31mred\x07\u{9b}x done";
    r.0.set_screen(
        id(11),
        Screen {
            revision: 1,
            lines: vec![dirty.to_owned(), "second line".to_owned()],
            cursor: None,
        },
    );
    let theme = Theme::recording();
    let buf = draw(&r.0, (80, 24), theme);
    let shown = text(&buf);
    assert!(shown.contains("second line"), "{shown}");
    assert!(!shown.contains('\x1b') && !shown.contains('\x07') && !shown.contains('\u{9b}'));
    for y in 0..buf.area.height {
        let line: String = (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_owned())
            .collect();
        if let Some(at) = line.find("second line") {
            let cell = &buf[(at as u16, y)];
            assert_eq!(
                (cell.fg, cell.bg),
                (theme.fg, theme.panel),
                "no colour of the CLI's own"
            );
        }
    }
}

#[test]
fn drawing_into_a_tiny_or_empty_area_does_not_panic() {
    let mut r = needs_a_person_rig();
    r.press(next_tab());
    r.press(key(KeyCode::Enter));
    for size in [(0, 0), (1, 1), (10, 2), (20, 5), (30, 3), (200, 1)] {
        let mut buf = Buffer::empty(Rect::new(0, 0, size.0, size.1));
        r.0.render(buf.area, &mut buf, &Theme::light(), NOW);
    }
    r.press(ch('w'));
    let mut buf = Buffer::empty(Rect::new(0, 0, 12, 4));
    r.0.render(buf.area, &mut buf, &Theme::recording(), NOW);
}

#[test]
fn a_closed_event_removes_a_finished_journey_and_keeps_a_going_one() {
    let mut r = busy_rig();
    r.tell(1, NOW, Change::Closed);
    assert!(
        r.0.titles().iter().any(|t| t.contains("fix")),
        "still going"
    );
    r.state(
        1,
        11,
        NOW,
        CliState::Ended {
            end: CliEnd::Stopped,
        },
    );
    r.state(
        1,
        12,
        NOW,
        CliState::Ended {
            end: CliEnd::Stopped,
        },
    );
    r.tell(
        1,
        NOW,
        Change::State {
            state: JourneyState::Cancelled,
        },
    );
    r.tell(1, NOW, Change::Closed);
    assert!(!r.0.titles().iter().any(|t| t.contains("fix")));
}

mod frames {
    use super::*;
    use busfactory_testkit::assert_frame;

    #[test]
    fn narrow() {
        let mut r = busy_rig();
        r.press(next_tab());
        r.0.set_screen(
            id(11),
            Screen {
                revision: 1,
                lines: vec![
                    "> run the tests".to_owned(),
                    "Running cargo test".to_owned(),
                ],
                cursor: None,
            },
        );
        assert_frame!(
            busfactory_testkit::tui::frame_of(&draw(&r.0, (80, 24), Theme::recording())),
            "journeys_800_4_narrow"
        );
    }

    #[test]
    fn wide() {
        let mut r = needs_a_person_rig();
        r.tell(
            1,
            NOW - 5_000,
            Change::Cli {
                cli: id(12),
                event: CliEvent::TurnEnded {
                    failed: Some("rate_limit".to_owned()),
                },
            },
        );
        r.press(next_tab());
        r.0.set_screen(
            id(11),
            Screen {
                revision: 1,
                lines: vec![
                    "> run the tests".to_owned(),
                    "Running cargo test".to_owned(),
                ],
                cursor: None,
            },
        );
        assert_frame!(
            busfactory_testkit::tui::frame_of(&draw(&r.0, (160, 40), Theme::recording())),
            "journeys_800_4_wide"
        );
    }

    #[test]
    fn needs_a_person() {
        let mut r = needs_a_person_rig();
        r.press(next_tab());
        r.press(key(KeyCode::Down));
        r.0.set_screen(
            id(12),
            Screen {
                revision: 1,
                lines: vec![
                    "Allow Bash: git push origin main?".to_owned(),
                    "  1. Yes   2. No".to_owned(),
                ],
                cursor: None,
            },
        );
        assert_frame!(
            busfactory_testkit::tui::frame_of(&draw(&r.0, (80, 24), Theme::recording())),
            "journeys_800_4_needs_a_person"
        );
    }
}

#[test]
fn issue_800_text_of_a_route_cannot_hide_or_turn_what_the_tab_shows() {
    let mut r = Rig::new();
    r.journey(1, "f\u{e0041}ix\u{202e}\u{2066}\u{200b}\u{1b}[2Jit");
    r.press(next_tab());
    let shown = frame_texts(&r, (160, 40));
    assert!(shown.contains("fix[2Jit"), "{shown}");
    let mut hidden = shown
        .chars()
        .filter(|c| busfactory_core::shown::is_hidden(*c));
    assert!(hidden.all(|c| c == '\n'));
}

#[test]
fn issue_800_quitting_while_clis_work_asks_once_and_staying_is_the_default() {
    assert!(
        !Rig::new().0.ask_to_quit(),
        "nothing works, so nothing is asked"
    );
    let mut r = busy_rig();
    assert!(r.0.ask_to_quit());
    let shown = frame_texts(&r, (80, 24));
    for needle in ["Quit busfactory?", "[ Stay ]", "Stop and quit", "later"] {
        assert!(shown.contains(needle), "{needle}\n{shown}");
    }
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert!(!r.0.quit_agreed());
    assert_eq!(r.0.selected(), Selected::Main, "back where it was");
    assert!(r.0.ask_to_quit());
    r.press(key(KeyCode::Right));
    assert!(frame_texts(&r, (80, 24)).contains("[ Stop and quit ]"));
    r.press(key(KeyCode::Enter));
    assert!(r.0.quit_agreed());
}

#[test]
fn issue_800_ctrl_c_twice_on_the_tab_of_a_journey_quits() {
    let mut r = busy_rig();
    r.press(next_tab());
    assert_eq!(r.press(ctrl('c')), Action::Nothing);
    assert!(!r.0.quit_agreed());
    assert!(frame_texts(&r, (80, 24)).contains("Quit busfactory?"));
    r.press(ctrl('c'));
    assert!(r.0.quit_agreed());
}

#[test]
fn issue_800_an_interrupted_journey_is_discarded_only_by_choosing_it() {
    let mut r = busy_rig();
    r.press(next_tab());
    assert_eq!(r.press(ch('d')), Action::Nothing);
    assert_eq!(
        r.press(ch('d')),
        Action::Nothing,
        "a going one is not discarded"
    );
    let state = JourneyState::Interrupted;
    r.tell(1, NOW, Change::State { state });
    r.press(ch('d'));
    assert!(frame_texts(&r, (80, 24)).contains("Discard \"fix\" for good?"));
    assert_eq!(r.press(ch('d')), Action::Nothing);
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert!(!frame_texts(&r, (80, 24)).contains("Discard \"fix\""));
    r.press(ch('d'));
    r.press(key(KeyCode::Right));
    assert_eq!(
        r.press(key(KeyCode::Enter)),
        Action::Discard { journey: id(1) }
    );
}

fn tour_rig(asks: bool) -> Rig {
    let mut r = Rig::new();
    r.journey(1, "tour");
    r.cli(1, 11, "read", "claude");
    let end = CliEnd::Exited { code: 0 };
    r.state(1, 11, T0 + 2_000, CliState::Ended { end });
    let second = Change::CliStarted {
        cli: id(12),
        stop: "ask".to_owned(),
        attempt: 1,
        account: "claude".to_owned(),
    };
    r.tell(1, T0 + 2_500, second);
    r.state(1, 12, T0 + 3_000, CliState::Working);
    if asks {
        r.asks(12, Some("Which part?"));
    }
    r.press(next_tab());
    r
}

impl Rig {
    fn asks(&mut self, cli: u128, question: Option<&str>) {
        let question = question.map(str::to_owned);
        self.tell(
            1,
            T0 + 4_000,
            Change::Asks {
                cli: id(cli),
                question,
            },
        );
    }

    fn types(&mut self, text: &str) -> Vec<Action> {
        let keys = text.chars().map(|c| match c {
            '\n' => key(KeyCode::Enter),
            c => ch(c),
        });
        keys.collect::<Vec<_>>()
            .into_iter()
            .map(|k| self.press(k))
            .filter(|action| *action != Action::Nothing)
            .collect()
    }
}

#[test]
fn issue_800_a_answers_the_cli_that_asked_whichever_row_is_chosen() {
    for steps in [&[][..], &[KeyCode::Down], &[KeyCode::Down, KeyCode::Up]] {
        for open in [ch('a'), key(KeyCode::Enter)] {
            let mut r = tour_rig(true);
            for step in steps {
                r.press(key(*step));
            }
            r.press(open);
            let shown = frame_texts(&r, (80, 24));
            assert!(shown.contains("answer to ask: _"), "{shown}");
            assert!(shown.contains("screen of ask"), "{shown}");
            assert_eq!(
                r.types("what was the parser for\n"),
                [Action::Answer {
                    cli: id(12),
                    text: "what was the parser for".to_owned()
                }]
            );
        }
    }
}

#[test]
fn issue_800_the_oldest_question_comes_first_and_the_form_names_who_asked() {
    let mut r = tour_rig(false);
    r.tell(
        1,
        T0 + 2_600,
        Change::CliStarted {
            cli: id(13),
            stop: "late".to_owned(),
            attempt: 1,
            account: "claude".to_owned(),
        },
    );
    r.state(1, 13, T0 + 3_000, CliState::Working);
    r.asks(13, Some("First?"));
    r.asks(12, Some("Second?"));
    r.asks(13, Some("First?"));
    r.press(ch('a'));
    assert!(frame_texts(&r, (80, 24)).contains("answer to late: _"));
    r.press(key(KeyCode::Esc));
    r.press(key(KeyCode::Up));
    r.press(ch('a'));
    assert!(
        frame_texts(&r, (80, 24)).contains("answer to ask: _"),
        "the row a person chose comes before the oldest"
    );
    r.press(key(KeyCode::Esc));
    r.press(key(KeyCode::Down));
    r.asks(13, None);
    r.press(ch('a'));
    assert!(frame_texts(&r, (80, 24)).contains("answer to ask: _"));
}

#[test]
fn issue_800_a_says_so_when_nobody_asks() {
    let mut r = tour_rig(false);
    r.press(ch('a'));
    let shown = frame_texts(&r, (80, 24));
    assert!(shown.contains("asks you nothing now"), "{shown}");
    assert!(!shown.contains("answer to"), "{shown}");
    r.press(ch('h'));
    assert!(frame_texts(&r, (80, 24)).contains("asks you nothing now"));
    r.press(key(KeyCode::Down));
    assert!(!frame_texts(&r, (80, 24)).contains("asks you nothing now"));
}

fn tabs_without_an_answer_line() -> [(&'static str, Rig); 4] {
    let mut over = tour_rig(false);
    let end = CliEnd::Exited { code: 0 };
    over.state(1, 12, NOW, CliState::Ended { end });
    let state = JourneyState::Completed;
    over.tell(1, NOW, Change::State { state });
    let mut others = Rig::new();
    others.0.follow(tour_rig(false).snapshot());
    others.press(next_tab());
    let mut left = tour_rig(false);
    let state = JourneyState::Interrupted;
    left.tell(1, NOW, Change::State { state });
    [
        ("going", tour_rig(false)),
        ("over", over),
        ("read-only", others),
        ("interrupted", left),
    ]
}

#[test]
fn issue_800_a_sentence_typed_into_a_tab_stops_nothing_and_never_reaches_the_lead() {
    for text in [
        "what was the parser for\n",
        "add it, xx, off, dd, ff, ww\nwas\n",
        "fix all of it\nand then stop\n",
        "x\ns\nk\nd\n",
    ] {
        for (what, mut r) in tabs_without_an_answer_line() {
            let before = r.snapshot();
            let typed = r.types(text);
            assert_eq!(typed, [], "{what}: {text:?}");
            assert_eq!(r.0.selected(), Selected::Journey(id(1)), "{what}: {text:?}");
            assert_eq!(r.snapshot(), before, "{what}: {text:?}");
            assert_eq!(r.0.keyboard(), None, "{what}: {text:?}");
        }
    }
}

#[test]
fn issue_800_no_three_letters_and_enter_stop_or_close_anything() {
    let letters = "abdefkswxy0 .";
    for a in letters.chars() {
        for b in letters.chars() {
            for c in letters.chars() {
                for (what, mut r) in tabs_without_an_answer_line() {
                    let typed = r.types(&format!("{a}{b}{c}\n"));
                    let harmless = |action: &Action| matches!(action, Action::CarryOn { .. });
                    assert!(typed.iter().all(harmless), "{what} {a}{b}{c}: {typed:?}");
                    assert_eq!(r.0.selected(), Selected::Journey(id(1)));
                }
            }
        }
    }
}

#[test]
fn issue_800_each_question_that_ends_something_names_it_and_needs_a_chosen_button() {
    let (cli, journey) = (id(12), id(1));
    for (letter, says, ends) in [
        (
            'w',
            "Stop \"tour\" and close its tab?",
            Action::Stop { journey },
        ),
        (
            'f',
            "Fail stop \"ask\"?",
            Action::EndStop { cli, again: true },
        ),
        (
            'x',
            "Stop \"ask\" for good?",
            Action::EndStop { cli, again: false },
        ),
    ] {
        let mut r = tour_rig(false);
        r.press(key(KeyCode::Down));
        assert_eq!(r.press(ch(letter)), Action::Nothing);
        let shown = frame_texts(&r, (80, 24));
        assert!(
            shown.contains(says) && shown.contains("[ Keep ]"),
            "{shown}"
        );
        assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
        assert!(!frame_texts(&r, (80, 24)).contains(says), "Keep is chosen");
        r.press(ch(letter));
        r.press(key(KeyCode::Right));
        assert_eq!(r.press(key(KeyCode::Enter)), ends);
    }
    let mut r = tour_rig(false);
    r.press(ch('x'));
    let shown = frame_texts(&r, (80, 24));
    assert!(shown.contains("read has ended"), "{shown}");
}

#[test]
fn issue_800_a_letter_never_agrees_to_quit() {
    let mut r = tour_rig(false);
    r.press(ctrl('c'));
    r.types("was stop k");
    assert!(!r.0.quit_agreed());
    assert!(frame_texts(&r, (80, 24)).contains("[ Stay ]"));
}

#[test]
fn issue_800_a_question_goes_with_the_cli_that_asked_it() {
    let mut r = busy_rig();
    let question = Some("Which colour?".to_owned());
    r.tell(
        1,
        NOW,
        Change::Asks {
            cli: id(11),
            question,
        },
    );
    r.press(next_tab());
    assert!(frame_texts(&r, (160, 40)).contains("Which colour?"));
    let end = CliEnd::Stopped;
    r.state(1, 11, NOW, CliState::Ended { end });
    assert!(!frame_texts(&r, (160, 40)).contains("Which colour?"));
}
