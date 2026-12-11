//! #517: the pop-up of a session log row shows the whole row, wrapped to the screen, and scrolls
//! under the wheel when it is taller than the screen. Real pointer events through the event layer,
//! the frame read back from a `TestBackend`.

mod common;

use busfactory_core::attach::Attachments;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::App;
use busfactory_graph::mini::MiniGraph;
use busfactory_graph::Graph;
use busfactory_tui::hit::HitId;
use busfactory_tui::{remote, Theme};
use common::*;
use crossterm::event::{KeyCode, MouseEventKind};

const SIZE: (u16, u16) = (80, 24);

/// A session whose newest log row says `text`.
fn rig(size: (u16, u16), text: &str) -> Rig {
    let mut app: App<MiniGraph> = session();
    log_row(&mut app, 1, "claude-code", text, Vec::new());
    Rig::new(app, size, Theme::recording())
}

/// The newest row of the log.
fn last_row(r: &Rig) -> HitId {
    HitId::LogRow(r.ui.drawn.log.total - 1)
}

/// Rests the pointer on `id` until its pop-up is up. Returns the frame from just before.
fn rest_on(r: &mut Rig, id: HitId) -> String {
    let (col, row) = r.centre(id);
    r.hover(col, row);
    let before = r.text();
    r.advance(500);
    before
}

/// The inside of the box that is on screen now and was not in `before`.
fn popup(r: &Rig, before: &str) -> Vec<String> {
    let old: Vec<Vec<char>> = before.lines().map(|l| l.chars().collect()).collect();
    let new: Vec<Vec<char>> = r.text().lines().map(|l| l.chars().collect()).collect();
    for (y, line) in new.iter().enumerate() {
        for (x, c) in line.iter().enumerate() {
            if *c != '┌' || old[y].get(x) == Some(&'┌') {
                continue;
            }
            let right = x + line[x..]
                .iter()
                .position(|c| *c == '┐')
                .expect("a closed box");
            return new[y + 1..]
                .iter()
                .take_while(|l| l[x] == '│')
                .map(|l| {
                    l[x + 2..right - 1]
                        .iter()
                        .collect::<String>()
                        .trim_end()
                        .to_owned()
                })
                .collect();
        }
    }
    panic!("no pop-up on screen:\n{}", r.text());
}

/// Without any white space, so that where a line broke does not matter.
fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn holds(lines: &[String], text: &str) -> bool {
    squash(&lines.concat()).contains(&squash(text))
}

/// `n` different words, 7 characters each with the space.
fn words(n: usize) -> String {
    (0..n)
        .map(|i| format!("w{i:05}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn j517_a_200_character_row_is_whole_in_the_pop_up() {
    let text = words(29);
    assert!(text.len() >= 200);
    let mut r = rig(SIZE, &text);
    let id = last_row(&r);
    let before = rest_on(&mut r, id);
    let lines = popup(&r, &before);
    assert!(holds(&lines, &text), "{lines:#?}");
    // Broken between words, not inside them.
    for w in text.split(' ') {
        assert!(
            lines.iter().any(|l| l.contains(w)),
            "{w} is split: {lines:#?}"
        );
    }
}

#[test]
fn j517_the_attach_row_from_the_report_is_whole() {
    let mut app: App<MiniGraph> = session();
    app.step(busfactory_core::Msg::Tick).unwrap();
    let mut r = Rig::new(app, SIZE, Theme::recording());
    r.ui.attach = Attachments::new(true, true);
    let client = "claude-code";
    let mut deliver = |event| {
        remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
            app.step(m)
        })
        .unwrap();
    };
    deliver(Remote::Connected {
        client: client.into(),
    });
    let (tx, _rx) = tokio::sync::oneshot::channel();
    deliver(Remote::Call {
        client: client.into(),
        ask: Ask::Present {
            claim: None,
            title: "t".into(),
            message: "three steps".into(),
            columns: vec![],
            rows: vec![],
            flow: None,
        },
        reply: tx,
    });
    // The connect request has its own box over the screen; put it away to get at the log.
    r.key(KeyCode::Esc);
    r.ui.attach = Attachments::new(true, true);
    r.settle();
    let row = (0..r.ui.drawn.log.total)
        .rev()
        .map(HitId::LogRow)
        .find(|id| {
            r.ui.drawn.hits.find(*id).is_some_and(|region| {
                r.text()
                    .lines()
                    .nth(usize::from(region.rect.y))
                    .is_some_and(|l| l.contains("show a panel"))
            })
        })
        .unwrap_or_else(|| panic!("a panel row:\n{}", r.text()));
    let before = rest_on(&mut r, row);
    let lines = popup(&r, &before);
    assert!(
        holds(&lines, "to allow it and later ones, /attach deny to refuse"),
        "{lines:#?}"
    );
}

#[test]
fn j517_a_word_longer_than_the_pop_up_is_broken_not_cut() {
    let text: String = (0..30).map(|i| format!("p{i:08}/")).collect();
    let mut r = rig(SIZE, &text);
    let id = last_row(&r);
    let before = rest_on(&mut r, id);
    let lines = popup(&r, &before);
    assert!(holds(&lines, &text), "{lines:#?}");
}

#[test]
fn j517_wide_characters_wrap_by_the_cells_they_take() {
    let text: String = ('\u{4e00}'..).take(120).collect();
    let mut r = rig(SIZE, &text);
    let id = last_row(&r);
    let before = rest_on(&mut r, id);
    let lines = popup(&r, &before);
    // The cells behind a wide character keep what the backend had there, so only the text's own
    // characters count.
    let shown: String = lines
        .concat()
        .chars()
        .filter(|c| text.contains(*c))
        .collect();
    assert_eq!(shown, text, "{lines:#?}");
}

#[test]
fn j517_a_row_with_several_lines_shows_them_all() {
    let mut r = rig(SIZE, "first line\nsecond line\nthird line");
    let id = last_row(&r);
    let before = rest_on(&mut r, id);
    let lines = popup(&r, &before);
    for want in ["first line", "second line", "third line"] {
        assert!(lines.iter().any(|l| l == want), "{want}: {lines:#?}");
    }
}

#[test]
fn j517_the_keyboard_pop_up_shows_the_whole_row_too() {
    let text = words(29);
    let mut r = rig(SIZE, &text);
    for _ in 0..8 {
        if r.app
            .graph
            .read_key(busfactory_core::state::FOCUS)
            .and_then(busfactory_core::state::value::as_str)
            == Some("log")
        {
            break;
        }
        r.key(KeyCode::Tab);
    }
    let before = r.text();
    r.press(' ');
    let lines = popup(&r, &before);
    assert!(holds(&lines, &text), "{lines:#?}");
}

#[test]
fn j517_a_row_taller_than_the_screen_says_so_and_scrolls_under_the_wheel() {
    // About 400 words, far more than 24 rows of 74 cells hold.
    let text = words(400);
    let mut r = rig(SIZE, &text);
    let id = last_row(&r);
    let (col, row) = r.centre(id);
    let before = rest_on(&mut r, id);
    let top = popup(&r, &before);
    assert!(holds(&top, "w00000"), "{top:#?}");
    assert!(!holds(&top, "w00399"), "{top:#?}");
    assert!(
        top.last().is_some_and(|l| l.contains("wheel to scroll")),
        "a hint, not a silent cut: {top:#?}"
    );
    let mut seen = top.concat();
    for _ in 0..40 {
        let msgs = r.mouse(MouseEventKind::ScrollDown, col, row);
        assert!(msgs.is_empty(), "the log stays put: {msgs:?}");
        seen.push_str(&popup(&r, &before).concat());
    }
    let end = popup(&r, &before);
    assert!(holds(&end, "w00399"), "{end:#?}");
    let seen = squash(&seen);
    for w in text.split(' ') {
        assert!(seen.contains(w), "{w} never showed");
    }
    // The wheel stops at the ends, and one notch back is enough to leave the bottom.
    r.mouse(MouseEventKind::ScrollUp, col, row);
    assert!(!holds(&popup(&r, &before), "w00399"));
    for _ in 0..40 {
        r.mouse(MouseEventKind::ScrollUp, col, row);
    }
    assert_eq!(popup(&r, &before), top);
}

#[test]
fn j517_a_pop_up_that_comes_back_starts_at_the_top() {
    let mut r = rig(SIZE, &words(400));
    let id = last_row(&r);
    let (col, row) = r.centre(id);
    let before = rest_on(&mut r, id);
    let top = popup(&r, &before);
    r.mouse(MouseEventKind::ScrollDown, col, row);
    assert_ne!(popup(&r, &before), top);
    r.hover(0, 0);
    rest_on(&mut r, id);
    assert_eq!(popup(&r, &before), top);
}
