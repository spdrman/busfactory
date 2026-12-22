use busfactory_core::workflow::timeline::{Kind, Row, Segment, Timeline, Totals};
use busfactory_tui::timeline::{bar, draw};
use busfactory_tui::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

fn seg(kind: Kind, attempt: u32, start_ms: u64, end_ms: u64, failed: bool) -> Segment {
    Segment {
        kind,
        attempt,
        start_ms,
        end_ms,
        open: false,
        failed,
    }
}

fn finished() -> Timeline {
    Timeline {
        rows: vec![
            Row {
                step: "a".into(),
                critical: true,
                segments: vec![
                    seg(Kind::Gate, 1, 0, 2000, false),
                    seg(Kind::Run, 1, 2000, 5000, false),
                    seg(Kind::Gate, 2, 9000, 9500, false),
                    seg(Kind::Run, 2, 9500, 12000, false),
                ],
                telemetry: None,
            },
            Row {
                step: "b".into(),
                critical: false,
                segments: vec![
                    seg(Kind::Gate, 1, 5000, 6000, false),
                    seg(Kind::Queue, 1, 6000, 6500, false),
                    seg(Kind::Run, 1, 6500, 9000, true),
                    seg(Kind::Gate, 2, 12000, 12500, false),
                    seg(Kind::Run, 2, 12500, 15000, false),
                ],
                telemetry: None,
            },
        ],
        totals: Totals {
            wall_ms: 15000,
            step_ms: 10500,
            parallel: 1,
            widest: 1,
        },
    }
}

fn line(buf: &Buffer, y: u16, from: u16, to: u16) -> String {
    (from..to)
        .map(|x| buf[(x, y)].symbol().to_owned())
        .collect()
}

#[test]
fn the_bars_sit_on_the_shared_clock() {
    let wall = 15000;
    assert_eq!(bar(&seg(Kind::Gate, 1, 0, 2000, false), wall, 30), (0, 4));
    assert_eq!(
        bar(&seg(Kind::Run, 1, 2000, 5000, false), wall, 30),
        (4, 10)
    );
    assert_eq!(
        bar(&seg(Kind::Queue, 1, 6000, 6500, false), wall, 30),
        (12, 13)
    );
    assert_eq!(
        bar(&seg(Kind::Gate, 2, 12000, 12000, false), wall, 30),
        (24, 25)
    );
    assert_eq!(
        bar(&seg(Kind::Run, 2, 12500, 15000, false), wall, 30),
        (25, 30)
    );
}

#[test]
fn a_finished_run_draws_gates_queue_retries_and_the_totals() {
    let area = Rect::new(0, 0, 34, 6);
    let mut buf = Buffer::empty(area);
    let th = Theme::recording();
    draw(&mut buf, area, &finished(), &th);
    assert_eq!(line(&buf, 0, 0, 4), "◆ a ");
    assert_eq!(line(&buf, 1, 0, 4), "  b ");
    assert_eq!(line(&buf, 0, 4, 34), "▒▒▒▒██████        ▒▓▓▓▓▓      ");
    assert_eq!(line(&buf, 1, 4, 34), "          ▒▒░█████      ▒▓▓▓▓▓");
    assert_eq!(buf[(4 + 13, 1)].fg, th.error);
    assert_eq!(buf[(4 + 4, 0)].fg, th.swarm);
    let wide = Rect::new(0, 0, 60, 6);
    let mut roomy = Buffer::empty(wide);
    draw(&mut roomy, wide, &finished(), &th);
    let totals = line(&roomy, 5, 0, 60);
    assert!(totals.contains("wall 15.0s"), "{totals}");
    assert!(totals.contains("steps 10.5s"), "{totals}");
    assert!(totals.contains("parallel 1 of 1"), "{totals}");
}

#[test]
fn an_attached_row_draws_its_telemetry_under_the_bars() {
    let mut tl = finished();
    tl.rows[0].telemetry = Some("tool calls 2, tokens 5 in, 6 out, cost not reported".into());
    let area = Rect::new(0, 0, 70, 6);
    let mut buf = Buffer::empty(area);
    draw(&mut buf, area, &tl, &Theme::recording());
    let text = line(&buf, 2, 0, 70);
    assert!(
        text.contains("a: tool calls 2, tokens 5 in, 6 out"),
        "{text}"
    );
    assert!(!line(&buf, 3, 0, 70).contains("b:"));
}

#[test]
fn a_running_run_marks_its_open_segment() {
    let mut tl = finished();
    tl.rows[0].segments.truncate(4);
    tl.rows[0].segments[3].open = true;
    tl.rows[0].segments[3].end_ms = 15000;
    let area = Rect::new(0, 0, 34, 6);
    let mut buf = Buffer::empty(area);
    draw(&mut buf, area, &tl, &Theme::recording());
    assert_eq!(buf[(4 + 29, 0)].symbol(), "▸");
}
