use std::path::PathBuf;
use std::time::Duration;

use busfactory_core::live::{
    Change, CliEnd, CliEvent, CliHost, CliLaunch, CliState, Journey, JourneyEvent, PermissionMode,
    Screen, SessionStart, Usage, Wait,
};
use busfactory_core::route::cost_words::{stops_once, CostOf};
use busfactory_core::route::host::CostSoFar;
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
fn stop_and_close_stops_the_journey_and_the_ended_tab_goes_when_i_leave_it() {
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
    assert_eq!(r.0.titles()[1], "fix (ended)");
    assert_eq!(r.0.selected(), Selected::Journey(id(1)));
    assert!(frame_texts(&r, (80, 24)).contains("The tab goes when you leave it"));
    r.press(next_tab());
    assert_eq!(r.0.selected(), Selected::Journey(id(2)), "not one too far");
    assert_eq!(r.0.titles(), ["main", "review", "release", "all"]);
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
    for k in [key(KeyCode::Enter), ctrl(']')] {
        assert_eq!(r.press(k), Action::Nothing);
        assert_eq!(r.0.keyboard(), None);
    }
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
    assert_eq!(r.0.keyboard(), None, "a second line must not reach a CLI");
    assert_eq!(r.press(ctrl(']')), Action::Nothing);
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
        again.press(back);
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
        assert_eq!(r.press(ctrl(']')), Action::Nothing);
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
        r.press(ctrl(']'));
        assert_eq!(r.0.keyboard(), Some(id(11)), "{state:?}");
        r.press(ctrl(']'));
    }
}

#[test]
fn issue_800_when_the_cli_with_the_keyboard_ends_the_keys_go_nowhere_until_i_take_it_back() {
    let mut r = Rig::new();
    r.journey(1, "fix");
    r.cli(1, 11, "build", "claude");
    r.state(1, 11, T0 + 2_000, CliState::Idle);
    r.press(next_tab());
    r.press(ctrl(']'));
    assert_eq!(r.0.keyboard(), Some(id(11)));
    r.state(
        1,
        11,
        T0 + 3_000,
        CliState::Ended {
            end: CliEnd::Exited { code: 1 },
        },
    );
    assert!(frame_texts(&r, (80, 24)).contains("build has ended and your keys go nowhere"));
    assert_eq!(r.types("was the parser\nyes\n"), []);
    assert_eq!(r.0.paste("yes\n"), Action::Nothing);
    assert_eq!(r.press(key(KeyCode::Esc)), Action::Nothing);
    assert_eq!(r.0.selected(), Selected::Journey(id(1)));
    assert_eq!(r.0.closing(), None);
    assert_eq!(r.press(ctrl(']')), Action::Nothing);
    assert_eq!(r.0.keyboard(), None);
    r.press(ch('w'));
    assert_eq!(r.0.closing(), Some(id(1)), "the keys work again");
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
    r.press(ctrl(']'));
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
    assert_eq!(r.0.paste("hello\nyes\n"), Action::Nothing);
    assert_eq!(r.0.keyboard(), None);
    r.press(ctrl(']'));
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
    told.types("ll of it");
    let why = "its cost is not known, start it anew".to_owned();
    told.0.set_refused(std::iter::once((id(1), why)).collect());
    let shown = frame_texts(&told, (160, 40));
    assert!(shown.contains("It did not go on: its cost is not known"));
    assert!(shown.contains("asks you nothing now"));
    assert!(shown.contains("Nothing here takes text"));
    let mut goes_on = tour_rig(false);
    let state = JourneyState::Interrupted;
    goes_on.tell(1, NOW, Change::State { state });
    goes_on.press(ch('y'));
    let mut stays = left_rig(Some(CostSoFar {
        refused: Some("its cost is not known".to_owned()),
        ..CostSoFar::default()
    }));
    stays.press(ch('y'));
    assert!(frame_texts(&stays, (160, 40)).contains("It can't go on."));
    let end = || CliEnd::Exited { code: 0 };
    let mut unsent = tour_rig(true);
    unsent.press(ch('a'));
    unsent.types("the part about");
    unsent.state(1, 12, NOW, CliState::Ended { end: end() });
    let mut lost = tour_rig(false);
    lost.press(key(KeyCode::Down));
    lost.state(1, 12, NOW, CliState::Idle);
    lost.press(ctrl(']'));
    lost.state(1, 12, NOW, CliState::Ended { end: end() });
    let mut left = Rig::new();
    left.0.follow(tour_rig(false).snapshot());
    left.press(next_tab());
    left.0.follow(Vec::new());
    let themes = [("dark", Theme::recording()), ("light", Theme::light())];
    for ((name, theme), r) in themes.into_iter().flat_map(|theme| {
        [
            &r, &asked, &all, &quits, &drops, &told, &goes_on, &stays, &unsent, &lost, &left,
        ]
        .map(|r| (theme, r))
    }) {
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
    r.press(key(KeyCode::Down));
    r.press(ctrl(']'));
    for size in [(0, 0), (1, 1), (10, 2), (20, 5), (30, 3), (200, 1)] {
        let mut buf = Buffer::empty(Rect::new(0, 0, size.0, size.1));
        r.0.render(buf.area, &mut buf, &Theme::light(), NOW);
    }
    r.press(ctrl(']'));
    r.press(ch('w'));
    let mut buf = Buffer::empty(Rect::new(0, 0, 12, 4));
    r.0.render(buf.area, &mut buf, &Theme::recording(), NOW);
}

#[test]
fn a_closed_event_marks_a_finished_journey_as_ended_and_keeps_a_going_one() {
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
    assert!(r.0.titles().iter().any(|t| t == "fix (ro) (ended)"));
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
    r.press(key(KeyCode::Esc));
    let state = JourneyState::Interrupted;
    r.tell(1, NOW, Change::State { state });
    r.press(ch('d'));
    assert!(frame_texts(&r, (80, 24)).contains("Discard \"fix\" for good?"));
    assert_eq!(r.press(ch('d')), Action::Nothing);
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert!(!frame_texts(&r, (80, 24)).contains("Discard \"fix\""));
    r.press(key(KeyCode::Esc));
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
        let mut r = tour_rig(true);
        for step in steps {
            r.press(key(*step));
        }
        r.press(ch('a'));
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
                    assert_eq!(typed, [], "{what} {a}{b}{c}");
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

fn once(usd: f64) -> String {
    let stops = ["a-long-name-of-a-stop-1", "a-long-name-of-a-stop-2"];
    let stops = stops.map(|key| serde_json::json!({ "key": key }));
    let plan = serde_json::json!({ "stops": stops });
    stops_once(&format!("~${usd:.2}"), &CostOf::LiveOnly(&plan))
}

fn left_rig(cost: Option<CostSoFar>) -> Rig {
    let mut r = busy_rig();
    r.press(next_tab());
    let state = JourneyState::Interrupted;
    r.tell(1, NOW, Change::State { state });
    r.0.set_costs(cost.map(|cost| (id(1), cost)).into_iter().collect());
    r
}

fn words(rig: &Rig, size: (u16, u16)) -> String {
    let shown = frame_texts(rig, size);
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn issue_800_y_asks_with_the_cost_and_the_approval_and_letters_do_nothing() {
    let over = "each working CLI can go over by one message";
    let spent = || Some(std::iter::once(("build".to_owned(), 0.84)).collect());
    let own = |n: usize| (0..n).map(|i| (format!("s{i}"), 0.5)).collect();
    let cost = |limit: Option<f64>, stop_limits, spent| CostSoFar {
        stops_once: limit.map(once),
        stop_limits,
        spent,
        ..CostSoFar::default()
    };
    for (cost, says) in [
        (
            Some(cost(Some(1.0), own(0), spent())),
            format!("{} ~$0.84 spent so far.", once(1.0)),
        ),
        (
            Some(cost(None, own(0), spent())),
            "No cost limit. ~$0.84 spent so far.".to_owned(),
        ),
        (
            Some(cost(None, own(0), None)),
            "No cost limit. At least ~$0.42 spent so far.".to_owned(),
        ),
        (
            Some(cost(None, own(1), spent())),
            format!("No cost limit for all of it. Limits of its drivers: s0 ~$0.50, {over}."),
        ),
        (
            Some(cost(Some(1.0), own(5), spent())),
            format!("{} Limits of its drivers: s0 ~$0.50, s1 ~$0.50, s2 ~$0.50, 2 more. ~$0.84 spent so far.", once(1.0)),
        ),
        (
            None,
            "Its cost limit is not known. At least ~$0.42 spent so far.".to_owned(),
        ),
    ] {
        let mut r = left_rig(cost);
        assert_eq!(r.press(ch('y')), Action::Nothing);
        for size in [(80, 24), (76, 24), (76, 16)] {
            let shown = words(&r, size);
            assert!(shown.contains("Go on with \"fix\"?"), "{shown}");
            assert!(shown.contains(&says), "{says}: {shown}");
            assert!(shown.contains("Runs only what was approved."), "{shown}");
            assert!(shown.contains("[ Not now ]"), "{shown}");
            assert!(!shown.contains("at most"), "{shown}");
        }
        assert_eq!(r.types("yes\n"), []);
        r.press(key(KeyCode::Esc));
        r.press(ch('y'));
        r.press(key(KeyCode::Right));
        assert_eq!(
            r.press(key(KeyCode::Enter)),
            Action::CarryOn { journey: id(1) }
        );
    }
}

#[test]
fn issue_800_y_says_why_and_offers_nothing_when_the_cost_is_not_known() {
    let refused = || CostSoFar {
        stops_once: Some(once(1.0)),
        refused: Some("a CLI of stop test worked and never reported a cost".to_owned()),
        ..CostSoFar::default()
    };
    let mut r = left_rig(Some(refused()));
    assert!(!words(&r, (120, 24)).contains("y goes on"));
    assert_eq!(r.press(ch('y')), Action::Nothing);
    let says = "It can't go on. At least ~$0.42 spent so far. The reason: a CLI of stop test worked and never reported a cost";
    let shown = words(&r, (80, 24));
    assert!(shown.contains(says), "{shown}");
    assert!(!shown.contains("Go on with"), "{shown}");
    assert_eq!(r.press(key(KeyCode::Right)), Action::Nothing);
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    let mut r = left_rig(None);
    r.press(ch('y'));
    r.press(key(KeyCode::Right));
    r.0.set_costs(std::iter::once((id(1), refused())).collect());
    assert!(words(&r, (76, 24)).contains("It can't go on, y says why."));
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
    assert!(words(&r, (80, 24)).contains(says));
}

#[test]
fn issue_800_y_goes_on_only_where_the_whole_cost_can_be_read() {
    let cost = CostSoFar {
        stops_once: Some(once(1.0)),
        stop_limits: (0..5).map(|i| (format!("s{i}"), 0.5)).collect(),
        spent: Some(std::iter::once(("build".to_owned(), 0.84)).collect()),
        ..CostSoFar::default()
    };
    let bigger = "make the window bigger";
    for size in [(76, 8), (76, 9), (76, 10), (29, 30), (12, 30), (30, 14)] {
        let mut r = left_rig(Some(cost.clone()));
        r.press(ch('y'));
        r.press(key(KeyCode::Right));
        let shown = words(&r, size);
        assert!(
            shown.contains(&bigger[..size.0.min(11).into()]),
            "{size:?}: {shown}"
        );
        assert!(!shown.contains("[ Go on ]"), "{size:?}: {shown}");
        assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing, "{size:?}");
        let shown = words(&r, (76, 24));
        assert!(shown.contains("~$0.84 spent so far."), "{shown}");
        assert!(shown.contains("[ Go on ]"), "{size:?}: {shown}");
        let goes = Action::CarryOn { journey: id(1) };
        assert_eq!(r.press(key(KeyCode::Enter)), goes, "{size:?}");
        let mut r = left_rig(Some(cost.clone()));
        r.press(ch('y'));
        r.press(key(KeyCode::Right));
        words(&r, size);
        r.press(key(KeyCode::Esc));
        assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
        r.press(ch('d'));
        words(&r, size);
        r.press(key(KeyCode::Right));
        let discards = Action::Discard { journey: id(1) };
        assert_eq!(r.press(key(KeyCode::Enter)), discards, "{size:?}");
    }
}

#[test]
fn issue_800_a_long_answer_shows_its_end() {
    for (sentence, ends) in [
        (
            "keep the parser as it is and ".repeat(6) + "drop the old table",
            "drop the old table_",
        ),
        ("表を残す".repeat(30) + "END", "END_"),
    ] {
        let mut r = tour_rig(true);
        r.press(ch('a'));
        assert_eq!(r.types(&sentence), []);
        for size in [(80, 24), (60, 16), (40, 12)] {
            let shown = frame_texts(&r, size);
            assert!(shown.contains(ends), "{size:?}: {shown}");
            assert!(shown.contains("answer to ask: …"), "{size:?}: {shown}");
        }
        let sent = r.press(key(KeyCode::Enter));
        assert!(format!("{sent:?}").contains(&sentence), "{sent:?}");
    }
}

fn crowd(count: u128) -> Rig {
    let mut r = Rig::new();
    r.journey(1, "tour");
    r.journey(2, "other");
    for i in 0..count {
        r.cli(1, 20 + i, &format!("s{i}"), "claude");
        r.state(1, 20 + i, NOW, CliState::Working);
    }
    r.press(next_tab());
    r
}

#[test]
fn issue_800_what_my_keys_do_is_visible_on_a_small_screen_with_many_clis() {
    let ignored = "so what you type is ignored";
    for (count, size) in [(12, (80, 16)), (20, (80, 24)), (20, (60, 16))] {
        let last = 20 + count - 1;
        let mut r = crowd(count);
        r.types("the");
        let shown = words(&r, size);
        assert!(shown.contains(ignored), "{size:?}: {shown}");
        r.press(key(KeyCode::Esc));
        for _ in 0..count {
            r.press(key(KeyCode::Down));
        }
        let row = format!("> s{} ", count - 1);
        r.asks(last, Some("Which?"));
        r.press(ch('a'));
        r.types("zebra");
        let shown = frame_texts(&r, size);
        assert!(shown.contains(": zebra_"), "{size:?}: {shown}");
        assert!(shown.contains(&row), "{size:?}: {shown}");
        r.state(
            1,
            last,
            NOW,
            CliState::Ended {
                end: CliEnd::Stopped,
            },
        );
        let shown = frame_texts(&r, size);
        assert!(shown.contains("Nothing is sent to"), "{size:?}: {shown}");
        assert!(shown.contains(": zebra_"), "{size:?}: {shown}");
        let mut r = crowd(count);
        r.state(1, 20, NOW, CliState::Idle);
        r.press(ctrl(']'));
        let shown = frame_texts(&r, size);
        assert!(shown.contains("every key goes to s0"), "{size:?}: {shown}");
        let mut r = crowd(count);
        r.press(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT));
        assert_eq!(r.0.selected(), Selected::Overview);
        r.types("the");
        let shown = words(&r, size);
        assert!(shown.contains(ignored), "{size:?}: {shown}");
    }
}

#[test]
fn issue_800_a_pasted_line_break_becomes_a_space_in_the_answer() {
    for pasted in [
        "parser\nas it is",
        "parser\r\nas it is\n",
        "parser\ras it is\r",
    ] {
        let mut r = tour_rig(true);
        r.press(ch('a'));
        assert_eq!(r.0.paste(pasted), Action::Nothing);
        let text = "parser as it is".to_owned();
        let cli = id(12);
        assert_eq!(r.press(key(KeyCode::Enter)), Action::Answer { cli, text });
    }
}

#[test]
fn issue_800_a_journey_that_starts_again_keeps_its_place() {
    let mut r = busy_rig();
    r.press(next_tab());
    r.press(next_tab());
    let state = JourneyState::Interrupted;
    r.tell(2, NOW, Change::State { state });
    let before = r.0.titles().len();
    for closed in [false, true] {
        if closed {
            let end = CliEnd::Stopped;
            r.state(2, 21, NOW, CliState::Ended { end });
            r.tell(2, NOW, Change::State { state });
            r.tell(2, NOW, Change::Closed);
        }
        r.journey(2, "review");
        let titles = r.0.titles();
        assert_eq!(titles.len(), before);
        assert_eq!(titles[2], "review", "{titles:?}");
        assert_eq!(r.0.selected(), Selected::Journey(id(2)));
    }
}

#[test]
fn issue_800_a_notice_from_the_host_closes_no_dialog() {
    let mut r = tour_rig(false);
    r.press(ch('w'));
    r.press(key(KeyCode::Right));
    r.0.say("That CLI asks nothing any more, so nothing was sent.".to_owned());
    assert!(frame_texts(&r, (80, 24)).contains("[ Stop and close ]"));
    let journey = id(1);
    assert_eq!(r.press(key(KeyCode::Enter)), Action::Stop { journey });
}

#[test]
fn issue_800_a_dialog_whose_reason_is_over_does_nothing() {
    for letter in ['f', 'x'] {
        let mut r = tour_rig(false);
        r.press(key(KeyCode::Down));
        r.press(ch(letter));
        r.press(key(KeyCode::Right));
        let end = CliEnd::Exited { code: 0 };
        r.state(1, 12, NOW, CliState::Ended { end });
        assert!(frame_texts(&r, (80, 24)).contains("over by itself"));
        assert_eq!(r.press(key(KeyCode::Enter)), Action::Nothing);
        assert!(frame_texts(&r, (80, 24)).contains("nothing was done"));
    }
}

#[test]
fn issue_800_the_answer_line_stays_when_its_cli_ends_and_the_next_question_needs_a_new_a() {
    let mut r = tour_rig(true);
    let other = Change::CliStarted {
        cli: id(13),
        stop: "other".to_owned(),
        attempt: 1,
        account: "claude".to_owned(),
    };
    r.tell(1, T0 + 2_600, other);
    r.state(1, 13, T0 + 3_000, CliState::Working);
    r.asks(13, Some("Drop the table?"));
    r.press(ch('a'));
    assert_eq!(r.types("keep th"), []);
    let end = CliEnd::Signalled { signal: 9 };
    r.state(1, 12, NOW, CliState::Ended { end });
    assert_eq!(r.types("at parser"), []);
    let shown = frame_texts(&r, (100, 24));
    assert!(
        shown.contains("answer to ask: keep that parser_"),
        "{shown}"
    );
    assert!(
        shown.contains("Nothing is sent to ask: its CLI has ended"),
        "{shown}"
    );
    assert_eq!(r.types("\nand all\n"), [], "closed, and not another answer");
    assert!(!frame_texts(&r, (100, 24)).contains("answer to"));
    r.press(key(KeyCode::Esc));
    r.press(ch('a'));
    assert!(frame_texts(&r, (100, 24)).contains("answer to other: _"));
    r.asks(13, Some("Drop the index?"));
    assert!(frame_texts(&r, (100, 24)).contains("it asks something else now"));
    assert_eq!(r.types("yes\n"), []);
}

#[test]
fn issue_800_a_question_that_comes_in_the_middle_of_a_sentence_gets_no_part_of_it() {
    let mut r = tour_rig(false);
    assert_eq!(r.types("try th"), []);
    r.asks(12, Some("Which part?"));
    assert_eq!(r.types("at again\nand the rest as well\n"), []);
    assert!(!frame_texts(&r, (80, 24)).contains("answer to"));
    r.press(key(KeyCode::Esc));
    assert_eq!(r.0.selected(), Selected::Journey(id(1)));
    r.press(ch('a'));
    assert!(frame_texts(&r, (80, 24)).contains("answer to ask: _"));
}

#[test]
fn issue_800_the_overview_stays_when_nothing_is_left_and_every_ended_tab_goes_when_i_leave_it() {
    let mut r = Rig::new();
    r.journey(1, "own");
    r.0.follow(vec![(id(9), tour_rig(false).snapshot().remove(0).1)]);
    r.press(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(r.0.selected(), Selected::Overview);
    r.0.follow(Vec::new());
    assert_eq!(r.0.selected(), Selected::Overview);
    assert_eq!(r.0.titles(), ["main", "own", "tour (ro) (ended)", "all"]);
    let alt = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT);
    r.press(alt('3'));
    r.press(alt('1'));
    assert_eq!(r.0.titles(), ["main", "own"]);
    assert_eq!(r.0.selected(), Selected::Main);
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Goes {
    First,
    Own,
    Others,
    Overview,
    Line,
    Keyboard,
    Dialog,
}

#[derive(Debug)]
enum Place {
    First,
    Ignored {
        fresh: bool,
    },
    Tab {
        fresh: bool,
    },
    Dialog {
        does: &'static str,
        keep: bool,
        typed: bool,
    },
    Line {
        cli: u128,
        question: String,
        text: String,
    },
    Keyboard {
        cli: u128,
    },
}

struct World {
    rig: Rig,
    seed: u64,
    going: Vec<(u128, u128)>,
    asks: Vec<(u128, u128, String)>,
    others: Vec<(Uuid, Journey)>,
    over: Vec<u128>,
    size: (u16, u16),
    next: u128,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut world = Self {
            rig: Rig::new(),
            seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
            going: Vec::new(),
            asks: Vec::new(),
            others: vec![(id(9), tour_rig(false).snapshot().remove(0).1)],
            over: Vec::new(),
            size: (120, 60),
            next: 100,
        };
        world.rig.journey(1, "new1");
        world.start(1);
        world.start(1);
        world.rig.0.follow(world.others.clone());
        world
    }

    fn roll(&mut self, sides: usize) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        usize::try_from(self.seed % sides as u64).unwrap()
    }

    fn start(&mut self, journey: u128) {
        self.next += 1;
        let cli = self.next;
        let change = Change::CliStarted {
            cli: id(cli),
            stop: format!("s{cli}"),
            attempt: 1,
            account: "claude".to_owned(),
        };
        self.rig.tell(journey, T0 + self.next as u64, change);
        let state = [CliState::Idle, CliState::Working, asks_permission()][self.roll(3)].clone();
        self.rig.state(journey, cli, NOW, state);
        self.going.push((journey, cli));
    }

    fn end(&mut self, journey: u128, cli: u128) {
        let end = CliEnd::Exited { code: 0 };
        self.rig.state(journey, cli, NOW, CliState::Ended { end });
        self.going.retain(|(_, other)| *other != cli);
        self.asks.retain(|(_, other, _)| *other != cli);
    }

    fn ask(&mut self, journey: u128, cli: u128, question: Option<String>) {
        let known = self.asks.iter().position(|(_, other, _)| *other == cli);
        match (known, &question) {
            (Some(at), Some(question)) => self.asks[at].2.clone_from(question),
            (Some(at), None) => drop(self.asks.remove(at)),
            (None, Some(question)) => self.asks.push((journey, cli, question.clone())),
            (None, None) => {}
        }
        let change = Change::Asks {
            cli: id(cli),
            question,
        };
        self.rig.tell(journey, NOW, change);
    }

    fn event(&mut self) -> String {
        let at = self.roll(self.going.len().max(1));
        let picked = self.going.get(at).copied();
        let kind = self.roll(15);
        match (kind, picked) {
            (0 | 1, Some((journey, cli))) => {
                self.next += 1;
                let question = format!("Question {}?", self.next);
                self.ask(journey, cli, Some(question));
            }
            (2, Some((journey, cli))) => self.ask(journey, cli, None),
            (3, Some((journey, cli))) => self.end(journey, cli),
            (4, Some((journey, _))) => {
                for (_, cli) in self
                    .going
                    .clone()
                    .into_iter()
                    .filter(|(j, _)| *j == journey)
                {
                    self.end(journey, cli);
                }
                let state = [JourneyState::Completed, JourneyState::Interrupted][self.roll(2)];
                self.rig.tell(journey, NOW, Change::State { state });
                if self.roll(2) == 0 {
                    self.rig.tell(journey, NOW, Change::Closed);
                }
                self.over.push(journey);
            }
            (5, Some((journey, _))) => self.start(journey),
            (6, _) => {
                self.next += 1;
                let journey = self.next;
                self.rig.journey(journey, &format!("new{journey}"));
                self.start(journey);
            }
            (7, _) => {
                self.next += 1;
                let other = self.others.first().cloned();
                let mut journey = tour_rig(false).snapshot().remove(0).1;
                journey.route = format!("other{}", self.next);
                self.others = [vec![(id(self.next), journey)], Vec::new()][self.roll(2)].clone();
                self.others.extend(other.filter(|_| self.next % 2 == 0));
                self.rig.0.follow(self.others.clone());
            }
            (9 | 10, _) if !self.over.is_empty() => {
                let at = self.roll(self.over.len());
                let journey = self.over.remove(at);
                self.rig.journey(journey, &format!("new{journey}"));
                self.start(journey);
            }
            (11, _) => self.rig.0.say("The host says something.".to_owned()),
            (12, _) => {
                let why = || "the host says so".to_owned();
                let ids = [id(1), id(self.next)];
                self.rig
                    .0
                    .set_waiting(vec![(ids[0], "s1".to_owned(), why())]);
                self.rig
                    .0
                    .set_refused(ids.map(|id| (id, why())).into_iter().collect());
            }
            (13, _) => {
                let refused =
                    [None, Some("its cost is not known".to_owned())][self.roll(2)].clone();
                let cost = CostSoFar {
                    stops_once: Some(once(1.0)),
                    refused,
                    ..CostSoFar::default()
                };
                let ids = self.over.iter().map(|journey| (id(*journey), cost.clone()));
                self.rig.0.set_costs(ids.collect());
            }
            (14, _) => self.size = [(120, 60), (80, 24), (80, 16), (60, 20)][self.roll(4)],
            (_, Some((journey, cli))) => {
                let state = [CliState::Idle, CliState::Working][self.roll(2)].clone();
                self.rig.state(journey, cli, NOW, state);
            }
            _ => {}
        }
        format!("event {kind} for {picked:?}")
    }

    fn tabs(&self) -> Vec<String> {
        let titles = self.rig.0.titles();
        let names = titles.iter().filter_map(|t| t.split(' ').next());
        names.filter(|t| *t != "all").map(str::to_owned).collect()
    }

    fn asker(&self) -> Option<(u128, String)> {
        let Selected::Journey(at) = self.rig.0.selected() else {
            return None;
        };
        let shown = self.rig.0.shown_cli();
        let mut here = self.asks.iter().filter(|(journey, ..)| id(*journey) == at);
        let chosen = here.clone().find(|(_, cli, _)| Some(id(*cli)) == shown);
        let (_, cli, question) = chosen.or_else(|| here.next())?;
        Some((*cli, question.clone()))
    }

    fn alt(&mut self, tab: usize) {
        let digit = char::from_digit(u32::try_from(tab).unwrap(), 10).unwrap();
        let key = KeyEvent::new(KeyCode::Char(digit), KeyModifiers::ALT);
        assert_eq!(self.rig.press(key), Action::Nothing);
    }

    fn go(&mut self, to: Goes) -> Option<Place> {
        match to {
            Goes::First => return Some(Place::First),
            Goes::Own => self.alt(2),
            Goes::Others => self.alt(3),
            Goes::Overview => {
                self.alt(self.rig.0.titles().len());
                assert_eq!(self.rig.0.selected(), Selected::Overview);
                return Some(Place::Ignored { fresh: true });
            }
            Goes::Dialog => {
                self.alt(2);
                assert_eq!(self.rig.press(ch('w')), Action::Nothing);
                return Some(self.opened());
            }
            Goes::Line => {
                self.alt(2);
                let (journey, cli) = self.going.iter().find(|(j, _)| *j == 1).copied()?;
                self.ask(journey, cli, Some("First of all?".to_owned()));
                let (cli, question) = self.asker()?;
                assert_eq!(self.rig.press(ch('a')), Action::Nothing);
                return Some(Place::Line {
                    cli,
                    question,
                    text: String::new(),
                });
            }
            Goes::Keyboard => {
                self.alt(2);
                let shown = self.rig.0.shown_cli();
                let (_, cli) = *self.going.iter().find(|(_, cli)| Some(id(*cli)) == shown)?;
                self.rig.state(1, cli, NOW, CliState::Idle);
                assert_eq!(self.rig.press(ctrl(']')), Action::Nothing);
                assert_eq!(self.rig.0.keyboard(), Some(id(cli)));
                return Some(Place::Keyboard { cli });
            }
        }
        Some(Place::Tab { fresh: true })
    }

    fn dialog(&self) -> Option<(&'static str, bool)> {
        let shown = frame_texts(&self.rig, (80, 24));
        let does = [
            "Stop and close",
            "Close",
            "Fail it",
            "Stop it",
            "Discard",
            "Go on",
        ];
        does.into_iter().find_map(|does| {
            let stays = shown.contains(&format!(" ]    {does}"));
            let ends = shown.contains(&format!("    [ {does} ]"));
            (stays || ends).then_some((does, stays))
        })
    }

    fn opened(&self) -> Place {
        match self.dialog() {
            Some((does, keep)) => Place::Dialog {
                does,
                keep,
                typed: false,
            },
            None => Place::Tab {
                fresh: !frame_texts(&self.rig, (120, 60)).contains("Nothing here takes text"),
            },
        }
    }

    fn presses(&self, place: Place, code: KeyCode) -> (Action, Place) {
        let moves = matches!(code, KeyCode::Up | KeyCode::Down);
        let next = match place {
            Place::First => return (Action::Pass, place),
            Place::Keyboard { cli } => {
                let going = self.going.iter().any(|(_, other)| *other == cli);
                let bytes = encode(key(code)).filter(|_| going);
                let cli = id(cli);
                let action = bytes.map_or(Action::Nothing, |bytes| Action::Type { cli, bytes });
                return (action, place);
            }
            Place::Line { .. } | Place::Dialog { .. } if code == KeyCode::Esc => {
                Place::Tab { fresh: true }
            }
            Place::Dialog { does, keep, typed } if !moves => Place::Dialog {
                does,
                keep: !keep,
                typed,
            },
            Place::Tab { fresh: true } | Place::Ignored { fresh: true } if code == KeyCode::Esc => {
                Place::First
            }
            Place::Tab { .. } if moves || code == KeyCode::Esc => Place::Tab { fresh: true },
            Place::Ignored { .. } if moves || code == KeyCode::Esc => {
                Place::Ignored { fresh: true }
            }
            same => same,
        };
        (Action::Nothing, next)
    }

    fn pastes(&self, mut place: Place) -> (Action, Place) {
        let action = match &mut place {
            Place::First => Action::Pass,
            Place::Keyboard { cli } if self.going.iter().any(|(_, other)| other == cli) => {
                Action::Type {
                    cli: id(*cli),
                    bytes: b"\x1b[200~x\ny\x1b[201~".to_vec(),
                }
            }
            Place::Line { text, .. } => {
                text.push_str("x y");
                Action::Nothing
            }
            _ => Action::Nothing,
        };
        (action, place)
    }

    fn types(&mut self, place: Place, c: char) -> (Action, Place) {
        let going = |cli: u128| self.going.iter().any(|(_, other)| *other == cli);
        match place {
            Place::First => (Action::Pass, place),
            Place::Ignored { .. } => (Action::Nothing, Place::Ignored { fresh: false }),
            Place::Dialog { does, keep, typed } => {
                let next = match c {
                    '\n' => Place::Tab { fresh: !typed },
                    _ => Place::Dialog {
                        does,
                        keep,
                        typed: true,
                    },
                };
                (Action::Nothing, next)
            }
            Place::Keyboard { cli } if going(cli) => {
                let bytes = if c == '\n' {
                    b"\r".to_vec()
                } else {
                    c.to_string().into_bytes()
                };
                (
                    Action::Type {
                        cli: id(cli),
                        bytes,
                    },
                    place,
                )
            }
            Place::Keyboard { .. } => (Action::Nothing, place),
            Place::Tab { fresh } => {
                let asker = self.asker().filter(|_| fresh && c == 'a');
                let next = match asker {
                    Some((cli, question)) => Place::Line {
                        cli,
                        question,
                        text: String::new(),
                    },
                    None => Place::Tab {
                        fresh: fresh && matches!(c, 'a' | '\n'),
                    },
                };
                (Action::Nothing, next)
            }
            Place::Line {
                cli,
                question,
                mut text,
            } => {
                let asked =
                    |(_, other, asks): &(u128, u128, String)| *other == cli && *asks == question;
                let open = self.asks.iter().any(asked);
                if c != '\n' || (open && text.is_empty()) {
                    text.extend(Some(c).filter(|c| *c != '\n'));
                    let line = Place::Line {
                        cli,
                        question,
                        text,
                    };
                    return (Action::Nothing, line);
                }
                let action = match open {
                    true => Action::Answer { cli: id(cli), text },
                    false => Action::Nothing,
                };
                (action, Place::Tab { fresh: open })
            }
        }
    }
}

fn typing_goes_where_i_last_chose(to: Goes) {
    let sentences = [
        "was the parser stopped",
        "and what about the rest",
        "again, all of it",
        "fix it and stop there",
        "x marks the spot, y does not",
        "yes do that",
        "drop it all",
        "try it again",
        "is that so",
        "a",
    ];
    let mut wrong = std::collections::BTreeMap::new();
    let mut typed = 0;
    for seed in 1..=1_000 {
        let mut world = World::new(seed);
        for _ in 0..world.roll(3) {
            world.event();
        }
        let Some(mut place) = world.go(to) else {
            continue;
        };
        let (first, second) = (world.roll(10), world.roll(10));
        let text = format!("{}\n{}\n", sentences[first], sentences[second]);
        let mut story = Vec::new();
        'typing: for (at, c) in text.char_indices() {
            while world.roll(5) == 0 {
                let was = (world.rig.0.selected(), world.rig.0.keyboard());
                let (row, tabs) = (world.rig.0.shown_cli(), world.tabs());
                let over = world.over.len();
                story.push(world.event());
                if let Place::Dialog { does, keep, .. } = &place {
                    assert_eq!(
                        world.dialog(),
                        Some((*does, *keep)),
                        "seed {seed}: {story:?}"
                    );
                }
                let again = world.over.len() < over;
                let now = (world.rig.0.selected(), world.rig.0.keyboard());
                let held = now == was
                    && world.tabs().starts_with(&tabs)
                    && (row.is_none()
                        || world.rig.0.shown_cli() == row
                        || (again && world.rig.0.shown_cli().is_none()));
                if !held {
                    let after = &text[..at];
                    wrong.entry("an event moved me").or_insert(format!(
                        "seed {seed}, after {after:?}: {story:?}: {was:?} {tabs:?} became {now:?} {:?}",
                        world.tabs()
                    ));
                    break 'typing;
                }
            }
            if c != '\n' && world.roll(8) == 0 {
                let was = world.rig.0.selected();
                let codes = [
                    KeyCode::Up,
                    KeyCode::Down,
                    KeyCode::Left,
                    KeyCode::Right,
                    KeyCode::Esc,
                ];
                let code = codes.get(world.roll(6)).copied();
                let (expected, next) = match code {
                    Some(code) => world.presses(place, code),
                    None => world.pastes(place),
                };
                let got = match code {
                    Some(code) => world.rig.press(key(code)),
                    None => world.rig.0.paste("x\ny"),
                };
                let now = match next {
                    Place::First => Selected::Main,
                    _ => was,
                };
                story.push(format!("{code:?}"));
                assert_eq!(got, expected, "seed {seed}: {story:?}");
                assert_eq!(world.rig.0.selected(), now, "seed {seed}: {story:?}");
                place = next;
            }
            if let Place::Dialog { keep, .. } = &mut place {
                if c == '\n' && !*keep {
                    *keep = true;
                    assert_eq!(world.rig.press(key(KeyCode::Left)), Action::Nothing);
                }
            }
            let opens = matches!(place, Place::Tab { fresh: true }) && "wfxyd".contains(c);
            let (expected, next) = world.types(place, c);
            let selected = world.rig.0.selected();
            let k = if c == '\n' {
                key(KeyCode::Enter)
            } else {
                ch(c)
            };
            let got = world.rig.press(k);
            typed += 1;
            if got != expected || world.rig.0.selected() != selected {
                wrong.entry("a key went elsewhere").or_insert(format!(
                    "seed {seed}, {c:?} after {:?}: {story:?}: wanted {expected:?}, got {got:?} in {:?}",
                    &text[..at],
                    world.rig.0.selected()
                ));
                break;
            }
            place = if opens { world.opened() } else { next };
            if !matches!(c, 'a' | '\n') {
                continue;
            }
            let line = frame_texts(&world.rig, world.size).contains("answer to ");
            assert_eq!(
                line,
                matches!(place, Place::Line { .. }),
                "seed {seed}, {c:?} after {:?}: {story:?}",
                &text[..at]
            );
        }
    }
    assert!(wrong.is_empty(), "{to:?}: {wrong:#?}");
    assert!(typed > 20_000, "{to:?}: only {typed} keys");
}

#[test]
fn issue_800_property_a_sentence_in_the_first_tab_stays_there() {
    typing_goes_where_i_last_chose(Goes::First);
}

#[test]
fn issue_800_property_a_sentence_in_the_tab_of_a_journey_stays_there() {
    typing_goes_where_i_last_chose(Goes::Own);
}

#[test]
fn issue_800_property_a_sentence_in_a_read_only_tab_stays_there() {
    typing_goes_where_i_last_chose(Goes::Others);
}

#[test]
fn issue_800_property_a_sentence_in_the_overview_stays_there() {
    typing_goes_where_i_last_chose(Goes::Overview);
}

#[test]
fn issue_800_property_an_answer_reaches_only_the_question_it_was_typed_for() {
    typing_goes_where_i_last_chose(Goes::Line);
}

#[test]
fn issue_800_property_the_keyboard_stays_with_the_cli_i_gave_it_to() {
    typing_goes_where_i_last_chose(Goes::Keyboard);
}

#[test]
fn issue_800_property_a_sentence_in_a_dialog_ends_nothing_and_no_event_closes_it() {
    typing_goes_where_i_last_chose(Goes::Dialog);
}
