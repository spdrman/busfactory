//! #274: a client of `busfactory mcp` drives the live session through the same `Msg` path a key takes.
//! `remote::msgs` is what Enter on the prompt line does with the same text, `remote::handle` steps
//! those messages (tagged `via: "mcp"`), and the screen says who sent them: an `mcp` badge on the
//! session log row and the client's name on the status bar while it is connected. A permission
//! prompt stays the keyboard's unless the session opted in, and `/login` with a key stays refused.

use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_list, as_str, get};
use busfactory_core::state::{shift_key, PERMISSIONS_OPEN, SHIFTS_ORDER};
use busfactory_core::{Command, Msg, ShiftId};
use busfactory_graph::{Graph, Value};
use busfactory_testkit::tui::shift_id;
use busfactory_tui::input::Context;
use busfactory_tui::{remote, Theme};
use crossterm::event::KeyCode as K;
use rig::*;
use serde_json::Value as Json;

const KEY: &str = "sk-test-REMOTE-0123456789abcdef";
const SIZE: (u16, u16) = (120, 40);

fn rig() -> Rig {
    Rig::new(session(), SIZE, Theme::recording())
}

/// What the loop does with one remote event: hand it to `remote::handle` with a plain step, draw,
/// and give back the answer a call got.
fn deliver(r: &mut Rig, event: Remote, permission: bool) {
    remote::handle(&mut r.app, &mut r.ui, event, permission, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
}

fn call(r: &mut Rig, ask: Ask, permission: bool) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask,
        reply: tx,
    };
    deliver(r, event, permission);
    rx.try_recv().expect("every call is answered at once")
}

fn send(text: &str) -> Ask {
    Ask::Send { text: text.into() }
}

fn command(line: &str) -> Ask {
    Ask::Command { line: line.into() }
}

fn runs(r: &Rig) -> Vec<String> {
    as_list(r.app.graph.read_key(SHIFTS_ORDER).unwrap())
        .iter()
        .filter_map(as_str)
        .map(str::to_owned)
        .collect()
}

fn meta(r: &Rig, run: &str, field: &str) -> Option<Value> {
    r.app
        .graph
        .read_key(&shift_key(run, "meta"))
        .and_then(|m| get(m, field))
        .cloned()
}

fn tagged_rows(r: &Rig) -> Vec<String> {
    r.app
        .store
        .log_rows(200)
        .iter()
        .filter(|row| get(row, "via").and_then(as_str) == Some("mcp"))
        .filter_map(|row| get(row, "text").and_then(as_str).map(str::to_owned))
        .collect()
}

#[test]
fn a_client_line_takes_the_same_msg_path_as_a_typed_one() {
    for line in [
        "fix the login bug",
        "/model haiku",
        "@driver-search find the call sites",
    ] {
        let mut typed = rig();
        typed.type_text(line);
        let by_hand = typed.key(K::Enter);
        assert!(!by_hand.is_empty(), "{line}");

        let mut sent = rig();
        let ask = if line.starts_with('/') {
            command(line)
        } else {
            send(line)
        };
        let by_client = remote::msgs(&ask, &Context::read(&sent.app.graph), false, None).unwrap();
        assert_eq!(names(&by_hand), names(&by_client), "{line}");

        // Stepped by `handle`, the session lands where the typed one did, plus the tag.
        call(&mut sent, ask, false).unwrap();
        assert_eq!(runs(&typed), runs(&sent), "{line}");
        for run in runs(&typed) {
            for field in ["driver", "prompt", "background"] {
                assert_eq!(
                    meta(&typed, &run, field),
                    meta(&sent, &run, field),
                    "{line}: {field}"
                );
            }
        }
        assert!(!tagged_rows(&sent).is_empty(), "{line}: no tagged row");
        assert!(
            tagged_rows(&typed).is_empty(),
            "{line}: a typed line is not tagged"
        );
    }
}

#[test]
fn a_run_a_client_starts_carries_the_tag_in_its_meta() {
    let mut r = rig();
    call(&mut r, send("@driver-search find the call sites"), false).unwrap();
    let new = runs(&r).last().cloned().unwrap();
    assert_eq!(meta(&r, &new, "via").as_ref().and_then(as_str), Some("mcp"));
    assert_eq!(
        meta(&r, &new, "client").as_ref().and_then(as_str),
        Some("editor")
    );
    // The lead the user started is untouched.
    assert_eq!(meta(&r, &runs(&r)[0], "via"), None);
}

#[test]
fn the_screen_shows_the_badge_and_who_is_connected() {
    for (name, theme) in [("recording", Theme::recording()), ("light", Theme::light())] {
        let mut r = Rig::new(session(), SIZE, theme);
        deliver(
            &mut r,
            Remote::Connected {
                client: "editor".into(),
            },
            false,
        );
        // The status bar names the client that holds the controller slot (#479), which its first
        // control call takes; connecting alone does not.
        deliver(
            &mut r,
            Remote::Controls {
                client: "editor".into(),
            },
            false,
        );
        assert!(
            r.text().contains("mcp editor"),
            "{name}: the status bar names the client:\n{}",
            r.text()
        );
        call(&mut r, send("fix the login bug"), false).unwrap();
        let log = r.ui.drawn.areas.log;
        let status = r.ui.drawn.areas.status;
        assert_crop(&r.frame(), log, &format!("remote_274_log_{name}"));
        assert_crop(&r.frame(), status, &format!("remote_274_status_{name}"));

        deliver(
            &mut r,
            Remote::Disconnected {
                client: "editor".into(),
            },
            false,
        );
        assert!(
            !r.text().contains("mcp editor"),
            "{name}: gone from the status bar:\n{}",
            r.text()
        );
        let rows = tagged_rows(&r);
        assert!(rows.iter().any(|t| t.contains("connected")), "{rows:?}");
        assert!(rows.iter().any(|t| t.contains("disconnected")), "{rows:?}");
    }
}

#[test]
fn a_client_name_cannot_put_control_characters_on_screen() {
    let mut r = rig();
    deliver(
        &mut r,
        Remote::Connected {
            client: "ed\u{1b}[31mitor\u{7}\n\u{200b}\u{202e}[x](http://e)".into(),
        },
        false,
    );
    call(&mut r, send("hello"), false).unwrap();
    let text = r.text();
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{7}'),
        "{text}"
    );
    for row in r.app.store.log_rows(200) {
        let Some(client) = get(&row, "client").and_then(as_str) else {
            continue;
        };
        assert!(
            client
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c)),
            "{client:?}"
        );
        assert!(!client.is_empty() && client.len() <= 32, "{client:?}");
    }
}

#[test]
fn a_permission_prompt_stays_the_keyboards_unless_the_session_opted_in() {
    let mut r = rig();
    let id = ask(&mut r.app, 1, "lead", 1, "cargo test");
    r.settle();
    let answer = Ask::Permission {
        id: id.to_string(),
        decision: "allow".into(),
    };
    let why = call(&mut r, answer.clone(), false).unwrap_err();
    assert!(why.contains("--control-permission"), "{why}");
    let open = as_list(r.app.graph.read_key(PERMISSIONS_OPEN).unwrap()).len();
    assert_eq!(open, 1, "the prompt is still open");

    // With the opt-in the answer is the one `y` gives, tagged.
    let msgs = remote::msgs(&answer, &Context::read(&r.app.graph), true, None).unwrap();
    assert_eq!(
        names(&msgs),
        names(&[Msg::Command(Command::Permission {
            id,
            decision: busfactory_core::Decision::Allow
        })])
    );
    call(&mut r, answer, true).unwrap();
    let open = as_list(r.app.graph.read_key(PERMISSIONS_OPEN).unwrap()).len();
    assert_eq!(open, 0, "answered");
    assert!(
        tagged_rows(&r).iter().any(|t| t.contains("permission")),
        "{:?}",
        tagged_rows(&r)
    );

    // An id that is not open, and a decision that is not one of the three, are refused.
    let none = Ask::Permission {
        id: busfactory_core::PermissionId::new().to_string(),
        decision: "allow".into(),
    };
    assert!(call(&mut r, none, true).is_err());
    let id = ask(&mut r.app, 1, "lead", 2, "rm -rf target");
    let odd = Ask::Permission {
        id: id.to_string(),
        decision: "maybe".into(),
    };
    assert!(call(&mut r, odd, true).is_err());
}

#[test]
fn login_with_a_key_stays_refused_and_login_without_one_is_for_the_keyboard() {
    let mut r = rig();
    let why = call(&mut r, command(&format!("/login anthropic {KEY}")), false).unwrap_err();
    assert!(why.contains("[redacted]"), "{why}");
    assert!(!why.contains(KEY) && !why.contains("sk-test"), "{why}");
    let why = call(&mut r, command("/login anthropic"), false).unwrap_err();
    assert!(why.contains("keyboard"), "{why}");
    assert!(
        r.jobs.is_empty() && modal(&r).is_none(),
        "no login flow started"
    );
    assert!(!r.text().contains(KEY));
    for row in r.app.store.log_rows(200) {
        assert!(!format!("{row:?}").contains(KEY), "{row:?}");
    }
    // The refusals are on screen, tagged.
    assert!(
        tagged_rows(&r).iter().any(|t| t.contains("refused")),
        "{:?}",
        tagged_rows(&r)
    );
}

#[test]
fn a_client_can_never_end_the_session() {
    for line in ["/quit", "/exit", "/q", "  /quit  ", "\t/q"] {
        let mut r = rig();
        // A modal is open: a quit would close it first, and it has to stay.
        let id = ask(&mut r.app, 1, "lead", 1, "cargo test");
        r.settle();
        let why = call(&mut r, command(line), false).unwrap_err();
        let word = line.trim();
        assert!(
            why.contains(word) && why.contains("keyboard"),
            "{line:?}: {why}"
        );
        assert!(!why.contains('\n'), "one line: {why}");
        assert!(!r.app.should_quit(), "{line:?}: the session ended");
        assert_eq!(
            modal(&r).as_deref(),
            Some("permission"),
            "{line:?}: the open modal was closed"
        );
        let open = as_list(r.app.graph.read_key(PERMISSIONS_OPEN).unwrap()).len();
        assert_eq!(open, 1, "{line:?}");
        let refused: Vec<String> = tagged_rows(&r)
            .into_iter()
            .filter(|t| t.contains("refused"))
            .collect();
        assert!(
            refused.iter().any(|t| t.contains(word)),
            "{line:?}: {refused:?}"
        );
        // And the session still takes the next line.
        call(&mut r, send("still here"), false).unwrap();
        assert!(!r.app.should_quit());
        let _ = id;
    }
}

fn with_account(r: &mut Rig, name: &str) {
    use busfactory_core::state::value::{list, map, s};
    busfactory_testkit::tui::poke(
        &mut r.app,
        busfactory_core::state::ACCOUNTS,
        list(vec![map([("name", s(name))])]),
    );
    r.settle();
}

fn removed(r: &Rig, account: &str) -> bool {
    use busfactory_tui::input::{AccountOp, Job};
    r.jobs
        .iter()
        .any(|j| matches!(j, Job::Account(AccountOp::Remove(a)) if a == account))
}

/// Review of #276, B1: a client never opens a confirmation, so no keystroke of the user's can
/// answer one it did not ask for. `/logout`, `/clear` and `/cancel` on the lead stay the keyboard's.
#[test]
fn a_client_cannot_open_a_confirmation_the_users_next_key_answers() {
    // The user is typing "why"; a client sends /logout work; the next `y` must not remove it.
    let mut r = rig();
    with_account(&mut r, "work");
    r.type_text("wh");
    let why = call(&mut r, command("/logout work"), false).unwrap_err();
    assert!(why.contains("/logout") && why.contains("keyboard"), "{why}");
    r.type_text("y did it fail");
    assert!(
        !removed(&r, "work"),
        "the user's typed y removed the account"
    );
    assert_eq!(modal(&r), None);
    // Even with nothing typed and nothing open, a confirmation is the keyboard's.
    let mut r = rig();
    with_account(&mut r, "work");
    assert!(call(&mut r, command("/logout work"), false).is_err());
    assert_eq!(modal(&r), None);
    r.type_text("y");
    assert!(!removed(&r, "work"));

    // /clear and then a typed y: the tagged rows of what the client did are still there.
    let mut r = rig();
    call(&mut r, send("do a thing"), false).unwrap();
    let before = tagged_rows(&r).len();
    r.type_text("an");
    let why = call(&mut r, command("/clear"), false).unwrap_err();
    assert!(why.contains("keyboard"), "{why}");
    r.type_text("y");
    assert!(
        tagged_rows(&r).len() >= before,
        "a client's /clear was confirmed by a typed y"
    );

    // Cancelling the lead asks first, so a client cannot do it at all; a driver it can.
    let mut r = rig();
    driver(&mut r.app, 2, "search", "maps the repo", 0.5, "running");
    r.settle();
    let why = call(
        &mut r,
        Ask::Cancel {
            shift: "lead".into(),
        },
        false,
    )
    .unwrap_err();
    assert!(why.contains("keyboard"), "{why}");
    assert_eq!(modal(&r), None);
    call(
        &mut r,
        Ask::Cancel {
            shift: "search".into(),
        },
        false,
    )
    .unwrap();
}

/// Review of #276, B1: whatever the user has open stays open. A client line that would open,
/// replace or close a screen is refused while one is.
#[test]
fn a_client_cannot_replace_or_close_a_modal_the_user_has_open() {
    let lines = [
        "/clear",
        "/rail",
        "/help",
        "/cost",
        "/status",
        "/login",
        "/logout work",
    ];
    for line in lines {
        let mut r = rig();
        with_account(&mut r, "work");
        ask(&mut r.app, 1, "lead", 1, "cargo test");
        r.settle();
        let got = call(&mut r, command(line), false);
        assert!(got.is_err(), "{line}: {got:?}");
        assert_eq!(
            modal(&r).as_deref(),
            Some("permission"),
            "{line}: the permission prompt was taken away"
        );
        let open = as_list(r.app.graph.read_key(PERMISSIONS_OPEN).unwrap()).len();
        assert_eq!(open, 1, "{line}");
    }
    // A picker the user opened at the keyboard stays theirs too.
    let mut r = rig();
    // What `/model` typed with no reference does: the picker for the lead.
    let open = busfactory_core::Screen::Models(busfactory_core::ModelTarget::Lead);
    r.app.step(Msg::Command(Command::OpenScreen(open))).unwrap();
    r.settle();
    let picker = modal(&r);
    assert!(
        picker.as_deref().is_some_and(|m| m.starts_with("models")),
        "{picker:?}"
    );
    for line in ["/help", "/cost"] {
        assert!(call(&mut r, command(line), false).is_err(), "{line}");
        assert_eq!(modal(&r), picker, "{line}");
    }
    // A read answers (#471) and leaves the user's picker where it was.
    for line in ["/drivers", "/accounts", "/model", "/route list"] {
        assert!(call(&mut r, command(line), false).is_ok(), "{line}");
        assert_eq!(modal(&r), picker, "{line}");
    }
}

/// Review of #276, B1: a screen a client opens lands under the user's keys when the user is in
/// the middle of something: text on the prompt line, a field being edited, the log filter.
#[test]
fn a_client_cannot_open_a_screen_while_the_user_is_typing() {
    let mut r = rig();
    r.type_text("wh");
    let why = call(&mut r, command("/help"), false).unwrap_err();
    assert!(why.contains("typing") || why.contains("prompt"), "{why}");
    assert_eq!(modal(&r), None);
    assert_eq!(r.ui.prompt.text, "wh", "the user's text is untouched");

    let mut r = rig();
    r.input.filter_edit = true;
    r.settle();
    assert!(call(&mut r, command("/help"), false).is_err());
    assert_eq!(modal(&r), None);

    // With nothing open and nothing typed, a screen is fine, and so is a line that opens none.
    let mut r = rig();
    call(&mut r, command("/help"), false).unwrap();
    assert_eq!(modal(&r).as_deref(), Some("help"));
    let mut r = rig();
    r.type_text("wh");
    call(&mut r, command("/model haiku"), false).unwrap();
    assert_eq!(r.ui.prompt.text, "wh");
}

/// Review of #276, round 2: with nothing open and nothing typed, a screen with live letter keys
/// is still refused, because the user's next word would drive it (`d` disables an account, `t`
/// tests it). Inert screens (help, cost, status) stay open to a client when the user is idle.
/// Since #471 the four menu-style ones are answered as data and never open (see remote_471.rs),
/// so what is left here are the screens that still have no answer.
#[test]
fn a_client_cannot_open_a_screen_with_live_keys_under_an_idle_user() {
    for line in ["/runs", "/sessions", "/depot"] {
        let mut r = rig();
        with_account(&mut r, "work");
        let why = call(&mut r, command(line), false).unwrap_err();
        assert!(why.contains("keyboard"), "{line}: {why}");
        assert_eq!(modal(&r), None, "{line}");
        r.type_text("do it");
        assert!(
            r.jobs.is_empty(),
            "{line}: the user's letters ran {:?}",
            r.jobs
        );
        assert_eq!(r.ui.prompt.text, "do it", "{line}");
    }
    for line in ["/help", "/cost"] {
        let mut r = rig();
        call(&mut r, command(line), false).unwrap();
        assert!(modal(&r).is_some(), "{line}");
    }
}

/// Review of #276, item 5: writing files is the keyboard's (and `busfactory mcp --allow write`'s for
/// its own tools), so a client line that would write one is refused.
#[test]
fn a_client_line_that_would_write_files_is_refused() {
    for line in [
        "/route save review --force",
        "/route save review --user",
        "/transfer",
        "/logbook goal ship it",
    ] {
        let mut r = rig();
        let why = call(&mut r, command(line), false).unwrap_err();
        assert!(
            why.contains("files") && why.contains("keyboard"),
            "{line}: {why}"
        );
        assert!(
            tagged_rows(&r).iter().any(|t| t.contains("refused")),
            "{line}"
        );
    }
}

/// Review of #276, item 4: a call the socket gave up on (its reply is gone) is dropped, never run
/// later, and the screen says so.
#[test]
fn a_call_that_timed_out_is_dropped_not_run_later() {
    let mut r = rig();
    let before = runs(&r);
    let (tx, rx) = tokio::sync::oneshot::channel();
    drop(rx);
    let event = Remote::Call {
        client: "editor".into(),
        ask: send("@driver-search find the call sites"),
        reply: tx,
    };
    deliver(&mut r, event, false);
    assert_eq!(runs(&r), before, "a timed-out call ran");
    assert!(
        tagged_rows(&r).iter().any(|t| t.contains("timed out")),
        "{:?}",
        tagged_rows(&r)
    );
}

/// Review of #276: every spelling the parser might take for quit, and some it should not.
#[test]
fn no_spelling_of_quit_ends_the_session() {
    for line in [
        "/QUIT",
        "/Quit",
        "/quit\u{00a0}",
        "\u{3000}/quit",
        "/q\u{200b}",
        "/quit now",
        "/exit --force",
        "/q;/quit",
        "/quit\n/quit",
        "\u{feff}/quit",
    ] {
        let mut r = rig();
        let _ = call(&mut r, command(line), false);
        assert!(!r.app.should_quit(), "{line:?} ended the session");
    }
}

/// Review of #276: what a client sends shows in the shift's transcript on screen with its badge.
#[test]
fn the_transcript_on_screen_badges_what_a_client_sent() {
    let mut r = rig();
    call(&mut r, send("and the tests too"), false).unwrap();
    r.app
        .step(Msg::Command(Command::OpenTranscript(shift_id(1))))
        .unwrap();
    r.settle();
    assert!(
        r.text().contains("[mcp editor] and the tests too"),
        "{}",
        r.text()
    );
    // A run a client starts shows its task the same way.
    let mut r = rig();
    call(&mut r, send("@driver-search find the call sites"), false).unwrap();
    let new: ShiftId = runs(&r).last().unwrap().parse().unwrap();
    busfactory_testkit::tui::start(
        &mut r.app,
        2,
        "search",
        busfactory_core::Role::Driver,
        "Haiku 5.5",
    );
    r.app
        .step(Msg::Command(Command::OpenTranscript(new)))
        .unwrap();
    r.settle();
    assert!(
        r.text().contains("[mcp editor] find the call sites"),
        "{}",
        r.text()
    );
}

#[test]
fn send_takes_no_slash_line_and_command_takes_only_one() {
    let mut r = rig();
    let why = call(&mut r, send("/model haiku"), false).unwrap_err();
    assert!(why.contains("session_command"), "{why}");
    let why = call(&mut r, command("fix the bug"), false).unwrap_err();
    assert!(why.contains("slash"), "{why}");
    assert!(call(&mut r, send("   "), false).is_err());
    // A command the parser refuses is refused with the parser's own words.
    let why = call(&mut r, command("/nosuch"), false).unwrap_err();
    assert!(why.contains("no command /nosuch"), "{why}");
}

#[test]
fn cancel_names_a_run_the_way_a_target_does() {
    let mut r = rig();
    driver(&mut r.app, 2, "search", "maps the repo", 0.5, "running");
    r.settle();
    let msgs = remote::msgs(
        &Ask::Cancel {
            shift: "search".into(),
        },
        &Context::read(&r.app.graph),
        false,
        None,
    )
    .unwrap();
    assert_eq!(
        names(&msgs),
        names(&[Msg::Command(Command::Cancel { shift: shift_id(2) })])
    );
    let by_id = remote::msgs(
        &Ask::Cancel {
            shift: shift_id(2).to_string(),
        },
        &Context::read(&r.app.graph),
        false,
        None,
    )
    .unwrap();
    assert_eq!(names(&by_id), names(&msgs));
    assert!(call(
        &mut r,
        Ask::Cancel {
            shift: "nobody".into()
        },
        false
    )
    .is_err());
    call(
        &mut r,
        Ask::Cancel {
            shift: "search".into(),
        },
        false,
    )
    .unwrap();
}

#[test]
fn status_and_transcript_are_what_the_screen_holds() {
    let mut r = rig();
    driver(&mut r.app, 2, "search", "maps the repo", 0.5, "running");
    text_stream(&mut r.app, 1, "I'll run the tests first.");
    let id = ask(&mut r.app, 1, "lead", 1, "cargo test");
    r.settle();
    deliver(
        &mut r,
        Remote::Connected {
            client: "editor".into(),
        },
        false,
    );
    deliver(
        &mut r,
        Remote::Controls {
            client: "editor".into(),
        },
        false,
    );

    let status = call(&mut r, Ask::Status, false).unwrap();
    let lead: ShiftId = shift_id(1);
    assert_eq!(status["lead"]["shift"], lead.to_string(), "{status}");
    assert_eq!(status["lead"]["driver"], "lead", "{status}");
    let cards = status["cards"].as_array().unwrap();
    assert!(
        cards
            .iter()
            .any(|c| c["driver"] == "search" && c["status"] == "running"),
        "{status}"
    );
    let asks = status["permissions"].as_array().unwrap();
    assert_eq!(asks.len(), 1, "{status}");
    assert_eq!(asks[0]["id"], id.to_string());
    assert_eq!(asks[0]["tool"], "bash");
    assert_eq!(status["client"], "editor");

    let read = call(
        &mut r,
        Ask::Transcript {
            shift: None,
            limit: None,
            since: None,
        },
        false,
    )
    .unwrap();
    assert_eq!(read["shift"], lead.to_string());
    assert!(
        read["transcript"]
            .as_str()
            .unwrap()
            .contains("I'll run the tests first."),
        "{read}"
    );
    assert!(read["log"].as_array().is_some(), "{read}");
    let other = call(
        &mut r,
        Ask::Transcript {
            shift: Some("search".into()),
            limit: None,
            since: None,
        },
        false,
    )
    .unwrap();
    assert_eq!(other["shift"], shift_id(2).to_string());
    assert!(call(
        &mut r,
        Ask::Transcript {
            shift: Some("nobody".into()),
            limit: None,
            since: None,
        },
        false
    )
    .is_err());
}

/// The parts of `tests/common` this file needs, kept here so the file stands on its own.
mod rig {
    use std::time::Instant;

    use busfactory_core::{
        App, Command, Isolation, Msg, PermissionId, PermissionRequest, Role, ToolCallId,
    };
    use busfactory_graph::mini::MiniGraph;
    use busfactory_graph::{Graph, Value};
    use busfactory_testkit::tui::{frame_of, poke, shift_id, start, Frame, NOW};
    use busfactory_tui::app::key_from_crossterm;
    use busfactory_tui::input::{Context, Input, Job, Out};
    use busfactory_tui::{Theme, Ui};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::Terminal;

    pub struct Rig {
        pub app: App<MiniGraph>,
        pub term: Terminal<TestBackend>,
        pub ui: Ui,
        pub input: Input,
        pub now: Instant,
        pub jobs: Vec<Job>,
    }

    impl Rig {
        pub fn new(mut app: App<MiniGraph>, size: (u16, u16), theme: Theme) -> Self {
            app.step(Msg::Resize {
                cols: size.0,
                rows: size.1,
            })
            .unwrap();
            let mut rig = Self {
                app,
                term: Terminal::new(TestBackend::new(size.0, size.1)).unwrap(),
                ui: Ui::new(theme),
                input: Input::default(),
                now: Instant::now(),
                jobs: Vec::new(),
            };
            rig.settle();
            rig
        }

        /// What the loop does after every step: tell the UI about the commit, draw.
        pub fn settle(&mut self) {
            self.input.settle(self.now);
            busfactory_tui::app::sync(&mut self.ui, &self.input);
            busfactory_tui::view::ensure_lines(&mut self.app.graph);
            self.ui.note_commit(&self.app.graph);
            self.ui.draw(&mut self.term, &self.app.graph).unwrap();
        }

        fn apply(&mut self, out: Out) -> Vec<Msg> {
            for m in out.msgs.iter().cloned() {
                self.app.step(m).unwrap();
            }
            self.jobs.extend(out.jobs);
            self.settle();
            out.msgs
        }

        pub fn key(&mut self, code: KeyCode) -> Vec<Msg> {
            let mods = match code {
                KeyCode::Char(c) if c.is_uppercase() => KeyModifiers::SHIFT,
                _ => KeyModifiers::NONE,
            };
            let ev = key_from_crossterm(KeyEvent::new(code, mods)).unwrap();
            let cx = Context::read(&self.app.graph);
            let out = self
                .input
                .key(ev, &cx, &self.ui.keys, &self.ui.drawn, &mut self.ui.prompt);
            self.apply(out)
        }

        pub fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                self.key(KeyCode::Char(c));
            }
        }

        pub fn frame(&self) -> Frame {
            frame_of(self.term.backend().buffer())
        }

        pub fn text(&self) -> String {
            self.frame().text
        }
    }

    /// `Msg`s as their Debug text, which is how they are compared.
    pub fn names(msgs: &[Msg]) -> Vec<String> {
        msgs.iter().map(|m| format!("{m:?}")).collect()
    }

    /// A session with the views registered and a running lead.
    pub fn session() -> App<MiniGraph> {
        let mut app = App::new(MiniGraph::new(), || NOW);
        let keys = busfactory_tui::register(&mut app.graph, app.store.clone());
        app.keys.extend(keys);
        app.set_session_view(
            Some("--model sonnet"),
            (Some("opus 5.5"), true),
            (Some("jev"), true),
        )
        .unwrap();
        app.step(Msg::SubmitPrompt {
            text: "edits + runs tests".into(),
        })
        .unwrap();
        start(&mut app, 1, "lead", Role::Lead, "Sonnet 5.5");
        app
    }

    /// Driver `seq` (2 and up) with its task, progress and status word.
    pub fn driver(
        app: &mut App<MiniGraph>,
        seq: u128,
        driver: &str,
        task: &str,
        progress: f64,
        status: &str,
    ) {
        app.step(Msg::Command(Command::AssignDriver {
            driver: driver.parse().unwrap(),
            prompt: task.into(),
            background: false,
            isolation: Isolation::None,
            parent: None,
            shift: None,
            model: None,
            account: None,
        }))
        .unwrap();
        start(app, seq, driver, Role::Driver, "Haiku 5.5");
        poke(
            app,
            &format!("model:shift:{}:progress", shift_id(seq)),
            Value::F64(progress),
        );
        poke(
            app,
            &format!("model:shift:{}:status", shift_id(seq)),
            Value::Str(status.into()),
        );
    }

    pub fn text_stream(app: &mut App<MiniGraph>, seq: u128, text: &str) {
        let chunks = vec![busfactory_provider::StreamChunk::TextDelta(text.into())];
        app.step(Msg::Stream {
            shift: shift_id(seq),
            chunks,
        })
        .unwrap();
    }

    pub fn ask(
        app: &mut App<MiniGraph>,
        seq: u128,
        driver: &str,
        n: u128,
        summary: &str,
    ) -> PermissionId {
        let id = PermissionId::new();
        let request = PermissionRequest {
            id,
            driver: driver.parse().unwrap(),
            shift: shift_id(seq),
            call: ToolCallId(ulid::Ulid::from_parts(NOW, n)),
            tool: "bash".into(),
            summary: summary.into(),
        };
        app.step(Msg::PermissionNeeded { request }).unwrap();
        id
    }

    pub fn modal(r: &Rig) -> Option<String> {
        r.app
            .graph
            .read_key("ctrl:modal")
            .and_then(busfactory_core::state::value::as_str)
            .map(str::to_owned)
    }

    /// Compares the part of `frame` inside `area` with `tests/snapshots/<name>.txt` and its style
    /// runs with `<name>.styles.txt`.
    pub fn assert_crop(frame: &Frame, area: Rect, name: &str) {
        let (x0, x1) = (usize::from(area.x), usize::from(area.right()));
        let rows = area.y..area.bottom();
        let text: String = frame
            .text
            .lines()
            .enumerate()
            .filter(|(y, _)| rows.contains(&(*y as u16)))
            .map(|(_, l)| {
                format!(
                    "{}\n",
                    l.chars()
                        .skip(x0)
                        .take(x1 - x0)
                        .collect::<String>()
                        .trim_end()
                )
            })
            .collect();
        let mut styles = String::new();
        for line in frame.styles.lines() {
            let (row, rest) = line.split_at(2);
            let y: u16 = row.parse().unwrap();
            if !rows.contains(&y) {
                continue;
            }
            let (span, style) = rest.trim_start().split_once(' ').unwrap();
            let (a, b) = span.split_once("..").unwrap();
            let (a, b) = (
                a.parse::<usize>().unwrap().max(x0),
                b.parse::<usize>().unwrap().min(x1),
            );
            if a < b {
                styles.push_str(&format!(
                    "{:02} {:02}..{:02} {style}\n",
                    y - area.y,
                    a - x0,
                    b - x0
                ));
            }
        }
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
        busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &text);
        busfactory_testkit::tui::check_snapshot(dir, name, ".styles.txt", &styles);
    }
}
