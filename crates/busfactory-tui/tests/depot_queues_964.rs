mod common;

use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerState, PassengerStatus, Platform, ResourceRequest,
    TripStatus,
};
use busfactory_tui::depot::{DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const T0: u64 = 1_000_000_000;

fn passenger(
    n: u32,
    queue: Option<&str>,
    state: PassengerState,
    bus: Option<&str>,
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
        estimate_seconds: None,
        estimate_source: None,
        submitter: None,
        group: None,
        queue: queue.map(str::to_owned),
        target: None,
    }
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
            buses: vec![bus("w1", "mars"), bus("w2", "nas"), bus("w3", "colima")],
            observed_at_ms: T0,
            backend_healthy: true,
            backend_error: None,
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    }
}

fn three_queues() -> DepotView {
    view(vec![
        passenger(99, Some("arm64"), PassengerState::Queued, None),
        passenger(98, Some("bench"), PassengerState::Queued, None),
        passenger(97, Some("bench"), PassengerState::Running, Some("w1")),
        passenger(96, Some("bench"), PassengerState::Running, Some("w3")),
        passenger(95, Some("default"), PassengerState::Queued, None),
        passenger(94, Some("default"), PassengerState::Running, Some("w1")),
        passenger(93, None, PassengerState::Running, Some("w2")),
    ])
}

fn open(size: (u16, u16), theme: Theme, fleet: DepotView) -> Rig {
    let mut r = Rig::new(session(), size, theme);
    r.type_text("/depot");
    r.key(K::Enter);
    r.ui.depot.tick(T0);
    r.ui.depot.apply(Update::Fleet(Ok(fleet)));
    r.settle();
    r
}

fn at(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} is not on the screen:\n{text}"))
}

fn header<'a>(text: &'a str, queue: &str) -> &'a str {
    let from = at(text, &format!("queue {queue}"));
    text[from..].lines().next().unwrap()
}

#[test]
fn two_queues_render_two_groups_in_the_fixed_order_964() {
    let r = open((120, 40), Theme::recording(), three_queues());
    let text = r.text();
    let (default, arm64, bench) = (
        at(&text, "queue default"),
        at(&text, "queue arm64"),
        at(&text, "queue bench"),
    );
    assert!(default < arm64 && arm64 < bench, "{text}");
    assert!(
        default < at(&text, "00000095") && at(&text, "00000095") < arm64,
        "{text}"
    );
    assert!(
        default < at(&text, "00000094") && at(&text, "00000094") < arm64,
        "{text}"
    );
    assert!(
        arm64 < at(&text, "00000099") && at(&text, "00000099") < bench,
        "{text}"
    );
    assert!(bench < at(&text, "00000098"), "{text}");
    assert!(bench < at(&text, "00000096"), "{text}");
}

#[test]
fn a_passenger_with_no_queue_field_is_in_the_default_group_964() {
    let r = open((120, 40), Theme::recording(), three_queues());
    let text = r.text();
    assert!(at(&text, "queue default") < at(&text, "00000093"), "{text}");
    assert!(at(&text, "00000093") < at(&text, "queue arm64"), "{text}");
}

#[test]
fn the_header_row_has_counts_and_the_oldest_wait_964() {
    let r = open((120, 40), Theme::recording(), three_queues());
    let text = r.text();
    let bench = header(&text, "bench");
    assert!(bench.contains("1 waiting"), "{bench}");
    assert!(bench.contains("2 running"), "{bench}");
    assert!(bench.contains("oldest 2m"), "{bench}");
    let default = header(&text, "default");
    assert!(default.contains("1 waiting"), "{default}");
    assert!(default.contains("2 running"), "{default}");
    assert!(default.contains("oldest 5m"), "{default}");
}

#[test]
fn a_queue_with_nothing_waiting_has_no_oldest_wait_964() {
    let r = open(
        (120, 40),
        Theme::recording(),
        view(vec![
            passenger(97, Some("bench"), PassengerState::Running, Some("w1")),
            passenger(95, Some("default"), PassengerState::Queued, None),
        ]),
    );
    let text = r.text();
    let bench = header(&text, "bench");
    assert!(
        bench.contains("0 waiting") && !bench.contains("oldest"),
        "{bench}"
    );
}

#[test]
fn a_bus_carrying_two_queues_is_named_in_both_headers_964() {
    let r = open((120, 40), Theme::recording(), three_queues());
    let text = r.text();
    assert!(header(&text, "bench").contains("mars"), "{text}");
    assert!(header(&text, "default").contains("mars"), "{text}");
    assert!(!header(&text, "default").contains("colima"), "{text}");
    assert!(header(&text, "bench").contains("colima"), "{text}");
}

#[test]
fn one_queue_renders_as_today_964() {
    for queue in [None, Some("default")] {
        let r = open(
            (120, 40),
            Theme::recording(),
            view(vec![
                passenger(95, queue, PassengerState::Queued, None),
                passenger(94, queue, PassengerState::Running, Some("w1")),
            ]),
        );
        let text = r.text();
        assert!(!text.contains("queue default"), "{text}");
        assert!(
            text.contains("00000095") && text.contains("00000094"),
            "{text}"
        );
    }
}

#[test]
fn the_selection_walks_the_groups_in_the_order_they_are_drawn_964() {
    let mut r = open((120, 40), Theme::recording(), three_queues());
    let first = r.ui.depot.selected();
    assert_eq!(
        first.map(|t| t.to_string()[28..].to_owned()),
        Some("00000095".into())
    );
    for _ in 0..3 {
        r.ui.depot.key(busfactory_core::KeyEvent {
            code: busfactory_core::KeyCode::Down,
            ctrl: false,
            alt: false,
            shift: false,
        });
    }
    let fourth = r.ui.depot.selected().map(|t| t.to_string());
    assert_eq!(fourth.map(|t| t[28..].to_owned()), Some("00000099".into()));
}

#[test]
fn snapshots_of_the_header_rows_964() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
    for (size, name) in [
        ((80, 24), "depot_queues_964_80x24"),
        ((120, 40), "depot_queues_964_120x40"),
        ((50, 24), "depot_queues_964_narrow"),
    ] {
        let r = open(size, Theme::recording(), three_queues());
        busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &r.text());
    }
}

#[test]
fn the_mono_and_ascii_header_rows_are_words_not_colour_964() {
    let mut theme = Theme::mono();
    theme.ascii = true;
    let r = open((120, 40), theme, three_queues());
    let text = r.text();
    assert!(text.is_ascii(), "{text}");
    let bench = header(&text, "bench");
    assert!(
        bench.contains("waiting") && bench.contains("running") && bench.contains("oldest"),
        "{bench}"
    );
}

#[test]
fn with_no_load_in_the_reply_the_header_is_counts_and_oldest_wait_only_964() {
    let r = open((120, 40), Theme::recording(), three_queues());
    let text = r.text();
    for queue in ["default", "arm64", "bench"] {
        let line = header(&text, queue);
        for word in ["ok", "busy", "overloaded", "held"] {
            assert!(
                !line
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == word),
                "{line}"
            );
        }
    }
}
