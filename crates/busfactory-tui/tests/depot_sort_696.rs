mod common;

use std::time::Instant;

use busfactory_core::*;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::{PassengerState, PassengerStatus, TripStatus};
use busfactory_tui::app::{terminal_events, CtrlC};
use busfactory_tui::depot::{Column, Depot, DepotView, Direction, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{
    Event, KeyCode as K, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

const T0: u64 = 1_000_000_000;

struct Spec {
    n: u32,
    ms: u64,
    state: PassengerState,
    bus: Option<&'static str>,
    started: Option<u64>,
    finished: Option<u64>,
}

fn passenger(s: &Spec) -> PassengerStatus {
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["cargo".into(), format!("task{}", s.n)],
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            idempotency_key: Some(format!("k{}", s.n)),
            project: Some("busfactory".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let id = format!("{:012x}7000800000000000{:04x}", s.ms, s.n)
        .parse()
        .unwrap();
    PassengerStatus {
        git_repo: None,
        id,
        state: s.state,
        reason: None,
        trip: TripStatus {
            id: format!("{:012x}7000800000000001{:04x}", s.ms, s.n)
                .parse()
                .unwrap(),
            number: 1,
            state: s.state,
            bus_id: s.bus.map(str::to_owned),
            created_at_ms: s.ms,
            started_at_ms: s.started,
            finished_at_ms: s.finished,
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
        created_at_ms: s.ms,
        updated_at_ms: s.ms,
        hint: None,
        placement: None,
        estimate: None,
        estimate_seconds: None,
        estimate_source: None,
        submitter: None,
        group: None,
        queue: None,
        target: None,
    }
}

fn fleet() -> DepotView {
    let t = T0;
    let specs = [
        Spec {
            n: 2,
            ms: t - 500_000,
            state: PassengerState::Succeeded,
            bus: Some("w2"),
            started: Some(t - 490_000),
            finished: Some(t - 400_000),
        },
        Spec {
            n: 5,
            ms: t - 100_000,
            state: PassengerState::Queued,
            bus: None,
            started: None,
            finished: None,
        },
        Spec {
            n: 1,
            ms: t - 900_000,
            state: PassengerState::Failed,
            bus: Some("w1"),
            started: Some(t - 880_000),
            finished: Some(t - 850_000),
        },
        Spec {
            n: 4,
            ms: t - 300_000,
            state: PassengerState::Running,
            bus: Some("w1"),
            started: Some(t - 300_000),
            finished: None,
        },
        Spec {
            n: 3,
            ms: t - 700_000,
            state: PassengerState::Succeeded,
            bus: Some("w2"),
            started: Some(t - 690_000),
            finished: Some(t - 680_000),
        },
    ];
    DepotView {
        passengers: specs.iter().map(passenger).collect(),
        more: false,
        buses: BusesResponse {
            observed_at_ms: T0,
            backend_healthy: true,
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    }
}

fn open(size: (u16, u16)) -> Rig {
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

fn key(d: &mut Depot, code: KeyCode) {
    d.key(busfactory_core::KeyEvent {
        code,
        ctrl: false,
        alt: false,
        shift: false,
    });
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

fn heading_at(r: &Rig, word: &str) -> (u16, u16) {
    let text = r.text();
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(" passenger ") && l.contains(word) && l.contains("bus"))
        .unwrap_or_else(|| panic!("no heading row with {word:?}:\n{text}"));
    let col = line[..line.find(word).unwrap()].chars().count();
    (col as u16 + 1, row as u16)
}

fn row_of(r: &Rig, id_tail: &str) -> String {
    let text = r.text();
    text.lines()
        .find(|l| l.contains(id_tail))
        .unwrap_or_else(|| panic!("no row for {id_tail}:\n{text}"))
        .to_owned()
}

#[test]
fn with_no_column_chosen_the_newest_uuid_v7_id_is_first_696() {
    let mut d = Depot::default();
    d.apply(Update::Fleet(Ok(fleet())));
    assert_eq!(d.sorted_by(), None);
    assert_eq!(order(&d), [5, 4, 2, 3, 1]);
}

#[test]
fn a_column_cycles_descending_ascending_then_none_696() {
    let mut d = Depot::default();
    d.apply(Update::Fleet(Ok(fleet())));
    d.cycle_sort(Column::State);
    assert_eq!(d.sorted_by(), Some((Column::State, Direction::Descending)));
    d.cycle_sort(Column::State);
    assert_eq!(d.sorted_by(), Some((Column::State, Direction::Ascending)));
    d.cycle_sort(Column::State);
    assert_eq!(d.sorted_by(), None);
    assert_eq!(order(&d), [5, 4, 2, 3, 1]);
}

#[test]
fn choosing_another_column_starts_it_descending_696() {
    let mut d = Depot::default();
    d.apply(Update::Fleet(Ok(fleet())));
    d.cycle_sort(Column::State);
    d.cycle_sort(Column::State);
    d.cycle_sort(Column::Bus);
    assert_eq!(d.sorted_by(), Some((Column::Bus, Direction::Descending)));
}

#[test]
fn the_passenger_column_sorts_by_the_id_time_696() {
    let mut d = Depot::default();
    d.apply(Update::Fleet(Ok(fleet())));
    d.cycle_sort(Column::Passenger);
    assert_eq!(order(&d), [5, 4, 2, 3, 1]);
    d.cycle_sort(Column::Passenger);
    assert_eq!(order(&d), [1, 3, 2, 4, 5]);
}

#[test]
fn the_duration_column_sorts_by_how_long_a_passenger_ran_and_puts_unstarted_last_696() {
    let mut r = open((120, 40));
    r.ui.depot.cycle_sort(Column::Duration);
    assert_eq!(order(&r.ui.depot), [4, 2, 1, 3, 5]);
    r.ui.depot.cycle_sort(Column::Duration);
    assert_eq!(order(&r.ui.depot), [3, 1, 2, 4, 5]);
}

#[test]
fn the_table_shows_duration_and_not_age_696() {
    let r = open((120, 40));
    let text = r.text();
    assert!(
        text.lines()
            .any(|l| l.contains(" dur") && l.contains("bus")),
        "{text}"
    );
    assert!(!text.lines().any(|l| l.contains(" age ")), "{text}");
    assert!(
        row_of(&r, "0001").contains(" 30s "),
        "{}",
        row_of(&r, "0001")
    );
    assert!(
        row_of(&r, "0002").contains("1m30s"),
        "{}",
        row_of(&r, "0002")
    );
    assert!(
        row_of(&r, "0004").contains("5m00s"),
        "{}",
        row_of(&r, "0004")
    );
    let queued = row_of(&r, "0005");
    assert!(queued.contains(" - "), "{queued}");
}

#[test]
fn a_click_on_a_heading_cycles_its_sort_and_the_heading_shows_it_696() {
    let mut r = open((120, 40));
    let (col, row) = heading_at(&r, "state");
    click(&mut r, col, row);
    assert_eq!(
        r.ui.depot.sorted_by(),
        Some((Column::State, Direction::Descending))
    );
    assert!(r.text().contains("state v"), "{}", r.text());
    click(&mut r, col, row);
    assert_eq!(
        r.ui.depot.sorted_by(),
        Some((Column::State, Direction::Ascending))
    );
    assert!(r.text().contains("state ^"), "{}", r.text());
    click(&mut r, col, row);
    assert_eq!(r.ui.depot.sorted_by(), None);
    assert_eq!(order(&r.ui.depot), [5, 4, 2, 3, 1]);
}

#[test]
fn a_click_lands_on_the_heading_whose_x_range_holds_it_696() {
    let mut r = open((120, 40));
    for (word, column) in [
        ("passenger", Column::Passenger),
        ("bus", Column::Bus),
        ("cpu/memory", Column::Resources),
        ("command", Column::Command),
    ] {
        let (col, row) = heading_at(&r, word);
        assert_eq!(r.ui.depot.column_at(col, row), Some(column), "{word}");
        click(&mut r, col, row);
        assert_eq!(
            r.ui.depot.sorted_by(),
            Some((column, Direction::Descending)),
            "{word}"
        );
        click(&mut r, col, row);
        click(&mut r, col, row);
    }
}

#[test]
fn a_click_off_the_headings_changes_nothing_696() {
    let mut r = open((120, 40));
    let (col, row) = heading_at(&r, "state");
    assert_eq!(r.ui.depot.column_at(col, row + 1), None);
    assert_eq!(r.ui.depot.column_at(0, 0), None);
    click(&mut r, col, row + 1);
    click(&mut r, 0, 0);
    assert_eq!(r.ui.depot.sorted_by(), None);
}

#[test]
fn the_keys_run_the_same_cycle_on_the_focused_column_696() {
    let mut d = Depot::default();
    d.apply(Update::Fleet(Ok(fleet())));
    key(&mut d, KeyCode::Right);
    key(&mut d, KeyCode::Char('s'));
    assert_eq!(d.sorted_by(), Some((Column::State, Direction::Descending)));
    key(&mut d, KeyCode::Char('s'));
    assert_eq!(d.sorted_by(), Some((Column::State, Direction::Ascending)));
    key(&mut d, KeyCode::Char('s'));
    assert_eq!(d.sorted_by(), None);
    key(&mut d, KeyCode::Left);
    key(&mut d, KeyCode::Char('s'));
    assert_eq!(
        d.sorted_by(),
        Some((Column::Passenger, Direction::Descending))
    );
}

#[test]
fn the_title_names_the_sort_696() {
    let mut r = open((120, 40));
    assert!(r.text().contains("sort: newest"), "{}", r.text());
    r.ui.depot.cycle_sort(Column::Bus);
    r.settle();
    assert!(r.text().contains("sort: bus desc"), "{}", r.text());
}

#[test]
fn the_column_keys_skip_headings_that_are_not_drawn_696() {
    let mut r = open((50, 24));
    for _ in 0..6 {
        r.ui.depot.key(busfactory_core::KeyEvent {
            code: KeyCode::Right,
            ctrl: false,
            alt: false,
            shift: false,
        });
    }
    r.ui.depot.key(busfactory_core::KeyEvent {
        code: KeyCode::Char('s'),
        ctrl: false,
        alt: false,
        shift: false,
    });
    assert_eq!(r.ui.depot.sorted_by().map(|s| s.0), Some(Column::Command));
    for _ in 0..2 {
        r.ui.depot.key(busfactory_core::KeyEvent {
            code: KeyCode::Left,
            ctrl: false,
            alt: false,
            shift: false,
        });
    }
    r.ui.depot.key(busfactory_core::KeyEvent {
        code: KeyCode::Char('s'),
        ctrl: false,
        alt: false,
        shift: false,
    });
    assert_eq!(r.ui.depot.sorted_by().map(|s| s.0), Some(Column::State));
}
