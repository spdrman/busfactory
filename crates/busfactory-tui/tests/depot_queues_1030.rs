mod common;

use std::time::Instant;

use busfactory_core::App;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerState, PassengerStatus, Placement, Platform,
    ResourceRequest, TripStatus,
};
use busfactory_tui::app::{terminal_events, CtrlC};
use busfactory_tui::depot::{DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{
    Event, KeyCode as K, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

const T0: u64 = 1_000_000_000;
const WAIT: &str = "waiting for room on a bus; cpu (wants 2, free 1)";

fn passenger(
    n: u32,
    queue: Option<&str>,
    state: PassengerState,
    bus: Option<&str>,
    reason: Option<String>,
) -> PassengerStatus {
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["cargo".into(), "test".into()],
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            idempotency_key: Some(format!("k{n}")),
            project: Some("busfactory".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let created = T0 - u64::from(100 - n) * 60_000;
    PassengerStatus {
        git_repo: None,
        id: format!("019a000000007000800000000000{n:04}")
            .parse()
            .unwrap(),
        state,
        reason,
        trip: TripStatus {
            id: format!("019b000000007000800000000000{n:04}")
                .parse()
                .unwrap(),
            number: 1,
            state,
            bus_id: bus.map(str::to_owned),
            created_at_ms: created,
            started_at_ms: bus.map(|_| created + 5_000),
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
        created_at_ms: created,
        updated_at_ms: created,
        hint: None,
        placement: None,
        queue: queue.map(str::to_owned),
        estimate: None,
        estimate_seconds: None,
        estimate_source: None,
        submitter: None,
        group: None,
        target: None,
    }
}

fn waiting(n: u32, queue: Option<&str>, number: u32) -> PassengerStatus {
    passenger(
        n,
        queue,
        PassengerState::Queued,
        None,
        Some(format!("number {number} in the queue, {WAIT}")),
    )
}

fn bus(id: &str, host: &str) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: Availability::Ready,
        total: ResourceRequest::parse("8", "16GiB").unwrap(),
        reserved: None,
        observed_at_ms: T0,
        host: None,
        availability_reason: None,
        disk: None,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        guard: None,
        held_back: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        load: None,
    }
}

fn view(passengers: Vec<PassengerStatus>) -> DepotView {
    DepotView {
        passengers,
        more: false,
        buses: BusesResponse {
            buses: vec![bus("w1", "mars")],
            observed_at_ms: T0,
            backend_healthy: true,
            backend_error: None,
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    }
}

fn open(size: (u16, u16), fleet: DepotView) -> Rig {
    open_in(size, Theme::recording(), fleet)
}

fn open_in(size: (u16, u16), theme: Theme, fleet: DepotView) -> Rig {
    let mut r = Rig::new(session(), size, theme);
    r.type_text("/depot");
    r.key(K::Enter);
    r.ui.depot.tick(T0);
    r.ui.depot.apply(Update::Fleet(Ok(fleet)));
    r.settle();
    r
}

fn heading_row(text: &str) -> &str {
    text.lines()
        .find(|l| l.contains(" passenger ") && l.contains("command"))
        .unwrap_or_else(|| panic!("no heading row:\n{text}"))
}

fn row_of<'a>(text: &'a str, id_tail: &str) -> &'a str {
    text.lines()
        .find(|l| l.contains(id_tail))
        .unwrap_or_else(|| panic!("no row for {id_tail}:\n{text}"))
}

fn cell(text: &str, id_tail: &str, heading: &str) -> String {
    let head = heading_row(text);
    let at = head
        .split(heading)
        .next()
        .filter(|before| before.len() < head.len())
        .unwrap_or_else(|| panic!("no {heading:?} heading in {head:?}"))
        .chars()
        .count();
    row_of(text, id_tail).chars().skip(at).take(10).collect()
}

fn one_queue() -> DepotView {
    view(vec![
        waiting(95, None, 1),
        waiting(94, None, 2),
        passenger(93, None, PassengerState::Running, Some("w1"), None),
    ])
}

fn two_queues() -> DepotView {
    view(vec![
        waiting(95, Some("bench"), 1),
        waiting(94, Some("bench"), 2),
        waiting(93, None, 1),
    ])
}

#[test]
fn the_passengers_table_has_a_queue_heading_1030() {
    let r = open((120, 40), one_queue());
    let text = r.text();
    assert!(
        heading_row(&text)
            .split_whitespace()
            .any(|word| word == "queue"),
        "{text}"
    );
}

#[test]
fn the_queue_number_is_in_the_queue_column_1030() {
    let r = open((120, 40), one_queue());
    let text = r.text();
    assert!(
        cell(&text, "00000095", "queue")
            .trim_start()
            .starts_with('1'),
        "{text}"
    );
    assert!(
        cell(&text, "00000094", "queue")
            .trim_start()
            .starts_with('2'),
        "{text}"
    );
}

#[test]
fn a_passenger_that_is_not_waiting_has_a_dash_in_the_queue_column_1030() {
    let r = open((120, 40), one_queue());
    let text = r.text();
    assert!(
        cell(&text, "00000093", "queue")
            .trim_start()
            .starts_with('-'),
        "{text}"
    );
}

#[test]
fn the_command_column_does_not_carry_the_queue_number_1030() {
    let r = open((120, 40), one_queue());
    let text = r.text();
    assert!(
        text.lines()
            .filter(|l| l.contains("in the queue"))
            .all(|l| l.contains("reason:")),
        "{text}"
    );
    assert!(!row_of(&text, "00000095").contains("number 1"), "{text}");
}

#[test]
fn the_wait_reason_stays_in_the_command_column_1030() {
    let r = open((120, 40), one_queue());
    let text = r.text();
    assert!(row_of(&text, "00000095").contains("(waiting"), "{text}");
}

#[test]
fn the_number_is_global_so_no_queue_name_stands_in_front_of_it_1030() {
    let r = open((120, 40), two_queues());
    let text = r.text();
    for (tail, number) in [("00000095", '1'), ("00000094", '2'), ("00000093", '1')] {
        let queue = cell(&text, tail, "queue");
        assert!(queue.trim_start().starts_with(number), "{queue:?}\n{text}");
        assert!(
            !queue.contains("bench") && !queue.contains("default"),
            "{queue:?}"
        );
    }
}

fn long_command(mut p: PassengerStatus) -> PassengerStatus {
    p.request.argv = ["cargo", "test", "--workspace", "--all-targets"]
        .map(str::to_owned)
        .to_vec();
    p
}

#[test]
fn at_80_columns_with_no_number_on_a_row_the_queue_column_is_not_drawn_1030() {
    let running = long_command(passenger(
        95,
        None,
        PassengerState::Running,
        Some("w1"),
        None,
    ));
    let r = open((80, 24), view(vec![running]));
    let text = r.text();
    assert!(
        !heading_row(&text)
            .split_whitespace()
            .any(|word| word == "queue"),
        "{text}"
    );
    assert!(
        row_of(&text, "00000095").contains("cargo test --workspa"),
        "{text}"
    );
}

#[test]
fn at_80_columns_the_queue_column_is_drawn_when_a_row_has_a_number_1030() {
    let r = open(
        (80, 24),
        view(vec![
            long_command(waiting(95, None, 3)),
            waiting(94, None, 12),
        ]),
    );
    let text = r.text();
    assert!(
        heading_row(&text)
            .split_whitespace()
            .any(|word| word == "queue"),
        "{text}"
    );
    assert!(
        cell(&text, "00000095", "queue")
            .trim_start()
            .starts_with('3'),
        "{text}"
    );
    assert!(
        cell(&text, "00000094", "queue")
            .trim_start()
            .starts_with("12"),
        "{text}"
    );
}

#[test]
fn a_reply_with_a_placement_and_no_reason_still_shows_the_number_1030() {
    let mut p = passenger(95, None, PassengerState::Queued, None, None);
    p.placement = Some(Placement {
        queue_position: Some(3),
        buses: Vec::new(),
    });
    let r = open((120, 40), view(vec![p]));
    let text = r.text();
    assert!(
        cell(&text, "00000095", "queue")
            .trim_start()
            .starts_with('3'),
        "{text}"
    );
}

#[test]
fn an_older_reply_with_neither_field_renders_a_dash_1030() {
    let p = passenger(95, None, PassengerState::Queued, None, None);
    let r = open((120, 40), view(vec![p]));
    let text = r.text();
    assert!(
        cell(&text, "00000095", "queue")
            .trim_start()
            .starts_with('-'),
        "{text}"
    );
}

fn click(r: &mut Rig, col: u16, row: u16) {
    let mut ctrl_c = CtrlC::default();
    let mut step =
        |app: &mut App<busfactory_graph::mini::MiniGraph>, m: busfactory_core::Msg| app.step(m);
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

#[test]
fn a_click_on_the_queue_heading_sorts_by_the_number_1030() {
    let mut r = open(
        (120, 40),
        view(vec![
            waiting(95, None, 3),
            waiting(94, None, 1),
            waiting(93, None, 2),
        ]),
    );
    let text = r.text();
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(" passenger ") && l.contains("command"))
        .unwrap();
    let col = line[..line.find("queue").expect("a queue heading")]
        .chars()
        .count();
    click(&mut r, col as u16 + 1, row as u16);
    let order: Vec<String> =
        r.ui.depot
            .visible()
            .iter()
            .map(|j| j.id.to_string()[28..].to_owned())
            .collect();
    assert_eq!(order, ["00000095", "00000093", "00000094"]);
    assert!(r.text().contains("sort: queue desc"), "{}", r.text());
}

fn state_fleet() -> DepotView {
    let states = [
        PassengerState::Staging,
        PassengerState::Queued,
        PassengerState::Submitted,
        PassengerState::PendingCapacity,
        PassengerState::Starting,
        PassengerState::Running,
        PassengerState::Collecting,
        PassengerState::Succeeded,
        PassengerState::Failed,
        PassengerState::Cancelled,
    ];
    view(
        states
            .into_iter()
            .zip(80..)
            .map(|(state, n)| passenger(n, None, state, None, None))
            .collect(),
    )
}

fn state_fg(r: &Rig, n: u32, word: &str) -> ratatui::style::Color {
    let text = r.text();
    let tail = format!("{n:08}");
    let (y, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(&tail))
        .unwrap_or_else(|| panic!("no row for {tail}:\n{text}"));
    let from = line.find(&tail).unwrap() + tail.len();
    let x = line[from..].find(word).unwrap() + from;
    r.cell(line[..x].chars().count() as u16, y as u16).fg
}

#[test]
fn waiting_states_are_yellow_and_going_states_are_green_in_both_themes_1035() {
    use ratatui::style::Color::Rgb;
    for (theme, yellow, green) in [
        (
            Theme::recording(),
            Rgb(0xf0, 0xd0, 0x60),
            Rgb(0x56, 0xd3, 0x64),
        ),
        (Theme::light(), Rgb(0x7a, 0x59, 0x00), Rgb(0x11, 0x63, 0x29)),
    ] {
        let r = open_in((120, 40), theme, state_fleet());
        for (n, word) in [
            (80, "staging"),
            (81, "queued"),
            (82, "submitted"),
            (83, "pending_capacity"),
        ] {
            assert_eq!(state_fg(&r, n, word), yellow, "{word}");
        }
        for (n, word) in [(84, "starting"), (85, "running"), (86, "collecting")] {
            assert_eq!(state_fg(&r, n, word), green, "{word}");
        }
    }
}

#[test]
fn settled_states_keep_their_colours_1035() {
    for theme in [Theme::recording(), Theme::light()] {
        let r = open_in((120, 40), theme, state_fleet());
        assert_eq!(state_fg(&r, 87, "succeeded"), theme.ok);
        assert_eq!(state_fg(&r, 88, "failed"), theme.error);
        assert_eq!(state_fg(&r, 89, "cancelled"), theme.dim_text);
    }
}

#[test]
fn the_mono_theme_stays_uncoloured_1035() {
    let r = open_in((120, 40), Theme::mono(), state_fleet());
    for (n, word) in [(81, "queued"), (85, "running")] {
        assert_eq!(
            state_fg(&r, n, word),
            ratatui::style::Color::Reset,
            "{word}"
        );
    }
}
