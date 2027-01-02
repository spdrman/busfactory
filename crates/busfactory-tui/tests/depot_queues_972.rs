mod common;

use busfactory_depot_core::api::{BusesResponse, QueueBlock, QueueResponse};
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::stats::{Load, State};
use busfactory_depot_core::{BusInfo, PassengerState, PassengerStatus, TripStatus};
use busfactory_tui::depot::{DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;
use serde_json::{json, Value};

const T0: u64 = 1_000_000_000;

fn passenger(n: u32, queue: &str, state: PassengerState, bus: Option<&str>) -> PassengerStatus {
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
        reason: None,
        trip: TripStatus {
            id: format!("019b000000007000800000000000{n:04}")
                .parse()
                .unwrap(),
            number: 1,
            state,
            bus_id: bus.map(str::to_owned),
            created_at_ms: created,
            started_at_ms: bus.map(|_| created + 5_000),
            finished_at_ms: state.is_terminal().then_some(created + 65_000),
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
        estimate: None,
        submitter: None,
        group: None,
        queue: Some(queue.to_owned()),
        target: None,
        estimate_seconds: None,
        estimate_source: None,
    }
}

fn bus(id: &str, host: &str) -> BusInfo {
    serde_json::from_value(json!({
        "id": id,
        "hostname": host,
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 16u64 << 30},
        "observed_at_ms": T0,
    }))
    .unwrap()
}

fn fleet() -> DepotView {
    DepotView {
        passengers: vec![
            passenger(98, "bench", PassengerState::Queued, None),
            passenger(96, "bench", PassengerState::Running, Some("w3")),
            passenger(95, "default", PassengerState::Queued, None),
            passenger(94, "default", PassengerState::Running, Some("w1")),
        ],
        more: false,
        buses: BusesResponse {
            buses: vec![bus("w1", "mars"), bus("w2", "nas"), bus("w3", "colima")],
            observed_at_ms: T0,
            backend_healthy: true,
            backend_error: None,
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    }
}

fn row(bus: &str, host: &str, standing: &str, lent_by: Option<&str>, free_cpu: u64) -> Value {
    let mut row = json!({
        "bus": bus, "hostname": host, "arch": "amd64", "availability": "ready",
        "standing": standing,
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 16u64 << 30},
        "free": {"nano_cpus": free_cpu * 1_000_000_000, "memory_bytes": 12u64 << 30},
        "running": 1,
    });
    if let Some(by) = lent_by {
        row["lent_by"] = json!(by);
    }
    row
}

fn block(name: &str, buses: Vec<Value>) -> QueueBlock {
    serde_json::from_value(json!({
        "name": name, "priority": 50, "queued": 1, "running": 1, "buses": buses,
    }))
    .unwrap()
}

fn queue_reply(states: Option<[State; 2]>) -> QueueResponse {
    let load = states.map(|[default, bench]| {
        let mut load = Load::default();
        load.queues.insert(
            "default".into(),
            Load {
                state: default,
                ..Load::default()
            },
        );
        load.queues.insert(
            "bench".into(),
            Load {
                state: bench,
                ..Load::default()
            },
        );
        load
    });
    QueueResponse {
        load,
        queues: vec![
            block(
                "default",
                vec![
                    row("w1", "mars", "member", None, 6),
                    row("w2", "nas", "member", None, 8),
                    row("w3", "colima", "lent", Some("bench"), 2),
                ],
            ),
            block("bench", vec![row("w3", "colima", "member", None, 2)]),
        ],
        ..QueueResponse::default()
    }
}

fn open(size: (u16, u16), theme: Theme, reply: Option<QueueResponse>) -> Rig {
    let mut r = Rig::new(session(), size, theme);
    r.type_text("/depot");
    r.key(K::Enter);
    r.ui.depot.tick(T0);
    r.ui.depot.apply(Update::Fleet(Ok(fleet())));
    if let Some(reply) = reply {
        r.ui.depot.apply(Update::Queue(Ok(Box::new(reply))));
    }
    r.settle();
    r
}

fn header<'a>(text: &'a str, queue: &str) -> &'a str {
    let prefix = format!("queue {queue}  ");
    text.lines()
        .find(|l| l.contains(&prefix) && l.contains(" waiting"))
        .unwrap_or_else(|| panic!("no header for {queue}:\n{text}"))
}

fn bus_lines<'a>(text: &'a str, host: &str) -> Vec<&'a str> {
    text.lines()
        .filter(|l| l.contains(&format!("  bus {host}  ")))
        .collect()
}

#[test]
fn the_header_row_carries_the_state_word_from_the_load_972() {
    let r = open(
        (120, 40),
        Theme::recording(),
        Some(queue_reply(Some([State::Ok, State::Overloaded]))),
    );
    let text = r.text();
    assert!(header(&text, "bench").contains("overloaded"), "{text}");
    assert!(header(&text, "default").contains("ok"), "{text}");
}

#[test]
fn an_overloaded_queue_is_a_word_in_the_mono_and_ascii_frames_972() {
    let mut theme = Theme::mono();
    theme.ascii = true;
    let r = open(
        (120, 40),
        theme,
        Some(queue_reply(Some([State::Held, State::Overloaded]))),
    );
    let text = r.text();
    assert!(text.is_ascii(), "{text}");
    assert!(header(&text, "bench").contains("overloaded"), "{text}");
    assert!(header(&text, "default").contains("held"), "{text}");
}

#[test]
fn with_no_load_the_header_is_counts_and_oldest_wait_only_972() {
    let with = open((120, 40), Theme::recording(), Some(queue_reply(None)));
    let without = open((120, 40), Theme::recording(), None);
    let text = with.text();
    for queue in ["default", "bench"] {
        assert_eq!(
            header(&text, queue),
            header(&without.text(), queue),
            "{queue}"
        );
    }
}

#[test]
fn buses_are_grouped_under_the_queue_they_serve_972() {
    let r = open((120, 40), Theme::recording(), Some(queue_reply(None)));
    let text = r.text();
    assert_eq!(bus_lines(&text, "mars").len(), 1, "{text}");
    assert_eq!(bus_lines(&text, "nas").len(), 1, "{text}");
    assert!(bus_lines(&text, "mars")[0].contains("member"), "{text}");
}

#[test]
fn a_lent_bus_renders_in_both_groups_with_its_mark_972() {
    let r = open((120, 40), Theme::recording(), Some(queue_reply(None)));
    let text = r.text();
    let colima = bus_lines(&text, "colima");
    assert_eq!(colima.len(), 2, "{text}");
    assert!(colima[0].contains("lent by bench"), "{text}");
    assert!(colima[1].contains("member"), "{text}");
    assert!(colima[1].contains("free shown under default"), "{text}");
}

#[test]
fn a_bus_row_shows_its_free_cpu_and_memory_972() {
    let r = open((120, 40), Theme::recording(), Some(queue_reply(None)));
    let text = r.text();
    assert!(
        bus_lines(&text, "mars")[0].contains("free 6 of 8 cpu, 12GiB of 16GiB"),
        "{text}"
    );
}

#[test]
fn one_queue_renders_the_bus_panel_as_today_972() {
    let mut one = queue_reply(None);
    one.queues.truncate(1);
    let with = open((120, 40), Theme::recording(), Some(one));
    let without = open((120, 40), Theme::recording(), None);
    assert_eq!(with.text(), without.text());
}

#[test]
fn the_bus_rows_read_the_same_words_as_the_cli_972() {
    let reply = queue_reply(Some([State::Ok, State::Ok]));
    let r = open((120, 40), Theme::recording(), Some(reply.clone()));
    let text = r.text();
    for block in &reply.queues {
        for row in &block.buses {
            let said = block.bus_text(&reply.queues, row);
            assert!(text.contains(&said), "{said}\n{text}");
        }
    }
}

#[test]
fn snapshots_of_the_grouped_screen_972() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
    for (size, name) in [
        ((80, 24), "depot_queues_972_80x24"),
        ((120, 40), "depot_queues_972_120x40"),
    ] {
        let r = open(
            size,
            Theme::recording(),
            Some(queue_reply(Some([State::Ok, State::Overloaded]))),
        );
        busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &r.text());
    }
    let before = open((120, 40), Theme::recording(), None);
    busfactory_testkit::tui::check_snapshot(
        dir,
        "depot_queues_972_before_120x40",
        ".txt",
        &before.text(),
    );
}

fn three_queues() -> QueueResponse {
    QueueResponse {
        queues: vec![
            block("default", vec![row("w3", "colima", "member", None, 2)]),
            block("bench", vec![row("w1", "mars", "member", None, 6)]),
            block("arm64", vec![row("w2", "nas", "member", None, 8)]),
        ],
        ..QueueResponse::default()
    }
}

fn scrolled(size: (u16, u16), downs: usize) -> Rig {
    let mut r = open(size, Theme::recording(), Some(three_queues()));
    r.key(K::Tab);
    for _ in 0..downs {
        r.key(K::Down);
    }
    r.settle();
    r
}

#[test]
fn the_grouped_panel_scrolls_to_its_later_groups_whatever_the_fleet_order_972() {
    let text = scrolled((80, 24), 12).text();
    assert!(text.contains("queue bench"), "{text}");
    assert!(text.contains("bus mars  "), "{text}");
    assert!(text.contains("3-6 of 6"), "{text}");
}

#[test]
fn a_short_terminal_still_reaches_the_last_bus_row_972() {
    let text = scrolled((80, 20), 12).text();
    assert!(text.contains("bus mars  "), "{text}");
    assert!(text.contains("bus nas  "), "{text}");
}

#[test]
fn enter_opens_the_bus_of_the_first_bus_row_on_screen_972() {
    let mut r = scrolled((80, 24), 2);
    let before = r.text();
    assert!(
        before.contains("3-6 of 6") || before.contains("3-"),
        "{before}"
    );
    r.key(K::Enter);
    r.settle();
    let text = r.text();
    assert!(!text.contains("queue default"), "{text}");
    assert!(text.contains("nas"), "{text}");
    assert!(!text.contains("colima"), "{text}");
}

#[test]
fn the_selection_moves_by_displayed_rows_not_fleet_index_972() {
    let top = |downs: usize| {
        let text = scrolled((120, 40), downs).text();
        text.lines()
            .find(|l| l.contains("buses"))
            .unwrap_or_default()
            .to_owned()
    };
    let one = top(1);
    let two = top(2);
    assert_ne!(one, two, "each Down moves the window");
}

fn head_block(name: &str, buses: Vec<Value>, n: u32) -> QueueBlock {
    serde_json::from_value(json!({
        "name": name, "priority": 50, "queued": 1, "running": 1, "buses": buses,
        "head": {
            "ticket_id": format!("019a0000-0000-7000-8000-00000000{n:04}"),
            "profile": "unit-test",
            "waited_ms": 120_000,
            "reason": "waits for cpu on mars",
            "target": "mars",
        },
    }))
    .unwrap()
}

#[test]
fn each_grouped_queue_shows_its_head_with_the_reason_972() {
    let reply = QueueResponse {
        queues: vec![
            head_block("default", vec![row("w1", "mars", "member", None, 6)], 95),
            head_block("bench", vec![row("w3", "colima", "member", None, 2)], 98),
        ],
        ..QueueResponse::default()
    };
    let text = open((140, 40), Theme::recording(), Some(reply)).text();
    for n in ["0095", "0098"] {
        let want = format!(
            "  head 019a0000-0000-7000-8000-00000000{n}  unit-test  waited 120s  waits for cpu on mars  target mars"
        );
        assert!(text.contains(&want), "{want}\n{text}");
    }
}

#[test]
fn the_startable_warning_reads_the_same_as_the_cli_972() {
    let reply = QueueResponse {
        queued: 30,
        startable_within_timeout: 4,
        queue_timeout_seconds: 1_800,
        ..queue_reply(None)
    };
    let warning = reply.warning().expect("a warning");
    let text = open((240, 40), Theme::recording(), Some(reply)).text();
    assert!(
        text.contains(&format!("warning: {warning}")),
        "{warning}\n{text}"
    );
}

#[test]
fn a_held_fleet_warns_on_the_screen_with_one_queue_too_972() {
    let reply = QueueResponse {
        held: Some("new passengers are held by an operator".into()),
        queues: vec![block("default", vec![row("w1", "mars", "member", None, 6)])],
        ..QueueResponse::default()
    };
    let text = open((140, 40), Theme::recording(), Some(reply)).text();
    assert!(
        text.contains("warning: new passengers are held by an operator"),
        "{text}"
    );
}
