mod common;

use std::time::Instant;

use busfactory_core::*;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::{PassengerState, PassengerStatus, TripStatus};
use busfactory_tui::app::{terminal_events, CtrlC};
use busfactory_tui::depot::{Depot, DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{
    Event, KeyCode as K, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

const T0: u64 = 1_000_000_000;

const LIVE: &str = "label bench, arm64 (1 bus)";

fn passenger(n: u32, bus: Option<&str>, target: Option<&str>) -> PassengerStatus {
    let state = if bus.is_some() {
        PassengerState::Running
    } else {
        PassengerState::Queued
    };
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["cargo".into(), format!("task{n}")],
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            idempotency_key: Some(format!("k{n}")),
            project: Some("busfactory".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let ms = T0 - 1_000_000 + u64::from(n) * 1000;
    PassengerStatus {
        id: format!("{ms:012x}7000800000000000{n:04x}").parse().unwrap(),
        state,
        reason: bus.is_none().then(|| {
            "waiting for room on a bus; colima: memory (wants 4GiB, free 2GiB)".to_owned()
        }),
        trip: TripStatus {
            id: format!("{ms:012x}7000800000000001{n:04x}").parse().unwrap(),
            number: 1,
            state,
            bus_id: bus.map(str::to_owned),
            created_at_ms: ms,
            started_at_ms: bus.map(|_| ms),
            finished_at_ms: None,
            outcome: None,
            freed_bytes: None,
            leftover_note: None,
            cache_start: None,
            reserved_memory_bytes: None,
            last_borrower_at_ms: None,
            cpu_usec: None,
            peak_memory_bytes: None,
            peak_anon_bytes: None,
        },
        request,
        principal: "local".into(),
        created_at_ms: ms,
        updated_at_ms: ms,
        hint: None,
        placement: None,
        estimate: None,
        estimate_seconds: None,
        estimate_source: None,
        submitter: None,
        git_repo: Some("spdrman/busfactory".into()),
        queue: None,
        target: target.map(str::to_owned),
        group: None,
    }
}

fn fleet() -> DepotView {
    DepotView {
        passengers: vec![
            passenger(1, None, Some("any")),
            passenger(2, None, Some(LIVE)),
            passenger(3, None, None),
            passenger(4, Some("w1"), Some("any")),
            passenger(5, None, Some("bus mars (1 bus)")),
        ],
        more: false,
        buses: BusesResponse {
            observed_at_ms: T0,
            backend_healthy: true,
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    }
}

fn open() -> Rig {
    open_at((160, 40))
}

fn open_at(size: (u16, u16)) -> Rig {
    let mut r = Rig::new(session(), size, Theme::recording());
    r.type_text("/depot");
    r.key(K::Enter);
    assert_eq!(modal(&r).as_deref(), Some("depot"));
    r.ui.depot.tick(T0);
    r.ui.depot.apply(Update::Fleet(Ok(fleet())));
    r.settle();
    r
}

fn order(d: &Depot) -> Vec<u32> {
    d.visible()
        .iter()
        .map(|j| {
            let s = j.id.to_string().replace('-', "");
            u32::from_str_radix(&s[s.len() - 4..], 16).unwrap()
        })
        .collect()
}

fn click(r: &mut Rig, col: u16, row: u16) {
    let mut ctrl_c = CtrlC::default();
    let mut step = |app: &mut App<busfactory_graph::mini::MiniGraph>, m: Msg| app.step(m);
    let ev = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    });
    terminal_events(
        vec![ev],
        &mut r.app,
        &mut r.ui,
        &mut r.input,
        &mut ctrl_c,
        true,
        Instant::now(),
        &mut step,
    )
    .unwrap();
    r.settle();
}

fn heading_of_bus(r: &Rig) -> (u16, u16) {
    let text = r.text();
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(" passenger ") && l.contains(" bus "))
        .unwrap_or_else(|| panic!("no heading row:\n{text}"));
    assert!(!line.contains("target"), "no TARGET column: {line}");
    let at = line.find(" bus ").unwrap() + 1;
    (line[..at].chars().count() as u16 + 1, row as u16)
}

fn row_of(r: &Rig, id_tail: &str) -> String {
    let text = r.text();
    text.lines()
        .find(|l| l.contains(id_tail))
        .unwrap_or_else(|| panic!("no row for {id_tail}:\n{text}"))
        .to_owned()
}

fn fg_of(r: &Rig, id_tail: &str, word: &str) -> ratatui::style::Color {
    let text = r.text();
    let (y, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(id_tail))
        .unwrap();
    let x = line[..line.find(word).unwrap()].chars().count();
    r.term.backend().buffer()[(x as u16, y as u16)].fg
}

#[test]
fn a_waiting_passenger_shows_where_it_can_go_in_the_bus_column_1034() {
    let r = open();
    heading_of_bus(&r);
    assert!(row_of(&r, "0002").contains(LIVE), "{}", row_of(&r, "0002"));
    assert!(
        row_of(&r, "0001").contains(" any "),
        "{}",
        row_of(&r, "0001")
    );
    assert!(
        row_of(&r, "0005").contains("bus mars (1 bus)"),
        "{}",
        row_of(&r, "0005")
    );
}

#[test]
fn a_running_passenger_keeps_its_bus_and_not_the_target_1034() {
    let r = open();
    let row = row_of(&r, "0004");
    assert!(row.contains("w1"), "{row}");
    assert!(!row.contains("any"), "{row}");
}

#[test]
fn a_passenger_reply_without_a_target_renders_a_dash_1034() {
    let r = open();
    let row = row_of(&r, "0003");
    assert!(row.contains(" - "), "{row}");
}

#[test]
fn the_target_is_drawn_in_the_waiting_colour_and_a_real_bus_is_not_1034() {
    let r = open();
    let waiting = Theme::recording().waiting;
    assert_eq!(fg_of(&r, "0002", "label bench"), waiting);
    assert_eq!(fg_of(&r, "0001", "any"), waiting);
    assert_ne!(fg_of(&r, "0004", "w1"), waiting);
}

fn contrast(a: ratatui::style::Color, b: ratatui::style::Color) -> f64 {
    let lum = |c: ratatui::style::Color| {
        let ratatui::style::Color::Rgb(r, g, b) = c else {
            panic!("not rgb: {c:?}")
        };
        let [r, g, b] = [r, g, b].map(|v| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[test]
fn the_waiting_colour_meets_4_5_on_every_table_background_in_both_themes_1034() {
    for (name, t) in [("recording", Theme::recording()), ("light", Theme::light())] {
        for (bg, on) in [
            ("bg", t.bg),
            ("panel", t.panel),
            ("highlight", t.highlight),
            ("hover", t.hover),
            ("pressed", t.pressed),
            ("selected", t.selected),
        ] {
            let ratio = contrast(t.waiting, on);
            println!("{name}: waiting on {bg} = {ratio:.2}");
            assert!(ratio >= 4.5, "{name}: waiting on {bg} is {ratio:.2}");
        }
    }
}

#[test]
fn the_bus_heading_sorts_real_buses_before_targets_1034() {
    let mut r = open();
    let (col, row) = heading_of_bus(&r);
    click(&mut r, col, row);
    assert_eq!(order(&r.ui.depot), [4, 3, 2, 5, 1]);
    click(&mut r, col, row);
    assert_eq!(order(&r.ui.depot), [3, 4, 1, 5, 2]);
}

#[test]
fn the_filter_finds_a_waiting_passenger_by_its_target_1034() {
    let mut d = Depot::default();
    d.apply(Update::Fleet(Ok(fleet())));
    for code in "/arm64".chars().map(KeyCode::Char) {
        d.key(busfactory_core::KeyEvent {
            code,
            ctrl: false,
            alt: false,
            shift: false,
        });
    }
    assert_eq!(order(&d), [2]);
}

#[test]
fn next_to_the_repo_column_the_selected_row_still_carries_the_whole_target_1034() {
    let mut r = open_at((100, 40));
    let mut reasons = Vec::new();
    for _ in 0..6 {
        r.ui.depot.key(busfactory_core::KeyEvent {
            code: KeyCode::Down,
            ctrl: false,
            alt: false,
            shift: false,
        });
        r.settle();
        let text = r.text();
        let line = text.lines().find(|l| l.contains("reason:"));
        reasons.push(line.unwrap_or_default().to_owned());
    }
    assert!(
        reasons
            .iter()
            .any(|l| l.contains("target: label bench, arm64 (1 bus)")),
        "{reasons:?}"
    );
}

#[test]
fn a_waiting_passenger_with_a_reason_still_shows_the_whole_target_on_the_selected_row_1034() {
    for width in [100, 110, 139, 140, 160] {
        let mut r = open_at((width, 40));
        let mut lines = Vec::new();
        for _ in 0..6 {
            r.ui.depot.key(busfactory_core::KeyEvent {
                code: KeyCode::Down,
                ctrl: false,
                alt: false,
                shift: false,
            });
            r.settle();
            let text = r.text();
            lines.extend(
                text.lines()
                    .filter(|l| l.contains("reason:"))
                    .map(str::to_owned),
            );
        }
        assert!(
            lines
                .iter()
                .any(|l| l.contains("target: label bench, arm64 (1 bus)")),
            "width {width}: {lines:?}"
        );
    }
}
