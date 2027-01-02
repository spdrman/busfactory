//! #421: the depot screen. Buses and the queue as the fleet reports them, seat reservations that are
//! never called use, a connection state in words, and snapshots at three sizes
//! (`tests/snapshots/depot_421_*.txt`; `BUSFACTORY_UPDATE_SNAPSHOTS=1` rewrites them).

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_core::*;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, DepotError, ErrorCode, PassengerState, PassengerStatus, Platform,
    ResourceRequest, TripStatus,
};
use busfactory_tui::app::{terminal_events, CtrlC};
use busfactory_tui::depot::{fetch, spawn, Depot, DepotView, Effect, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};

const T0: u64 = 1_000_000_000;

fn res(cpu: &str, memory: &str) -> ResourceRequest {
    ResourceRequest::parse(cpu, memory).unwrap()
}

fn passenger(
    n: u32,
    state: PassengerState,
    argv: &[&str],
    bus: Option<&str>,
    reason: Option<&str>,
) -> PassengerStatus {
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: argv.iter().map(|a| (*a).to_owned()).collect(),
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            idempotency_key: Some(format!("k{n}")),
            project: Some("busfactory".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    let id = format!("019a000000007000800000000000{n:04}")
        .parse()
        .unwrap();
    let created = T0 - u64::from(100 - n) * 60_000;
    PassengerStatus {
        git_repo: None,
        id,
        state,
        reason: reason.map(str::to_owned),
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
        queue: None,
        target: None,
    }
}

fn bus(
    id: &str,
    host: &str,
    availability: Availability,
    reserved: Option<ResourceRequest>,
) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability,
        total: res("8", "16GiB"),
        reserved,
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

fn fleet() -> DepotView {
    DepotView {
        passengers: vec![
            passenger(
                5,
                PassengerState::PendingCapacity,
                &["cargo", "test", "--workspace"],
                None,
                Some("no bus has 2 cpu free"),
            ),
            passenger(
                4,
                PassengerState::Running,
                &["cargo", "build", "--release"],
                Some("w1"),
                None,
            ),
            passenger(
                3,
                PassengerState::OutcomeUnknown,
                &["make", "e2e"],
                Some("w2"),
                Some("the bus stopped answering"),
            ),
            passenger(
                2,
                PassengerState::Failed,
                &["cargo", "clippy"],
                Some("w1"),
                Some("exit status 101"),
            ),
            passenger(
                1,
                PassengerState::Succeeded,
                &["cargo", "fmt", "--check"],
                Some("w2"),
                None,
            ),
        ],
        more: false,
        buses: BusesResponse {
            buses: vec![
                bus("w1", "mars", Availability::Ready, Some(res("6", "8GiB"))),
                bus("w2", "nas", Availability::Ready, None),
                bus(
                    "w3",
                    "mercury",
                    Availability::Down,
                    Some(res("0.001", "6MiB")),
                ),
            ],
            observed_at_ms: T0,
            backend_healthy: true,
            backend_error: None,
            ..BusesResponse::default()
        },
        observed_at_ms: T0,
    }
}

/// A dashboard on the depot screen, opened the way a person does it.
fn open(size: (u16, u16), theme: Theme) -> Rig {
    let mut r = Rig::new(session(), size, theme);
    r.type_text("/depot");
    r.key(K::Enter);
    assert_eq!(modal(&r).as_deref(), Some("depot"));
    r.ui.depot.tick(T0);
    r
}

fn show(r: &mut Rig, fleet: DepotView) {
    r.ui.depot.apply(Update::Fleet(Ok(fleet)));
    r.settle();
}

fn key(d: &mut Depot, code: KeyCode) -> Option<Effect> {
    d.key(busfactory_core::KeyEvent {
        code,
        ctrl: false,
        alt: false,
        shift: false,
    })
}

fn luggage(r: &Rig, name: &str) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
    busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &r.text());
}

#[test]
fn the_screen_at_80x24_120x40_and_narrow() {
    for (size, name) in [
        ((80, 24), "depot_421_80x24"),
        ((120, 40), "depot_421_120x40"),
        ((50, 24), "depot_421_narrow"),
    ] {
        let mut r = open(size, Theme::recording());
        show(&mut r, fleet());
        luggage(&r, name);
    }
}

#[test]
fn a_host_label_and_a_pause_reason_are_on_the_bus_row() {
    let mut r = open((120, 40), Theme::recording());
    let mut p = fleet();
    p.buses.buses[0].host = Some("benchhost".into());
    p.buses.buses[0].availability_reason = Some("benchmark".into());
    let hostname = p.buses.buses[0].hostname.clone();
    show(&mut r, p);
    let text = r.text();
    assert!(text.contains("benchhost"), "{text}");
    assert!(text.contains(&format!("[{hostname}]")), "{text}");
    assert!(text.contains("(benchmark)"), "{text}");
}

#[test]
fn capacity_pending_passengers_assignments_reasons_and_ages_are_on_screen() {
    let mut r = open((120, 40), Theme::recording());
    show(&mut r, fleet());
    let text = r.text();
    // Eligible and ready: mars and nas; mercury is down. nas's seat reservations are unknown.
    for want in [
        "eligible 16 cpu 32GiB on 2 of 3 buses",
        "reserved on them: 6 cpu 8GiB (+ 1 unknown)",
        "passengers: 1 waiting, 1 running, 3 settled",
        "pending_capacity",
        "no bus has 2 cpu free",
        "mars",
        "6/8 cpu",
        "?/8 cpu",
        "down",
        "created 1h ago",
        "reserved",
    ] {
        assert!(text.contains(want), "{want:?} is not on screen:\n{text}");
    }
    assert!(
        text.contains("bars are declared seat reservations, not measured use"),
        "{text}"
    );
    for banned in ["utili", "usage", "load"] {
        assert!(
            !text.to_lowercase().contains(banned),
            "{banned:?} on screen:\n{text}"
        );
    }
}

#[test]
fn disconnected_stale_and_unhealthy_are_words_and_old_data_stays() {
    let mut r = open((120, 40), Theme::mono());
    assert!(r.text().contains("connecting"), "{}", r.text());
    r.ui.depot.apply(Update::Fleet(Err(DepotError::new(
        ErrorCode::CoordinatorUnavailable,
        "cannot reach the coordinator",
    ))));
    r.settle();
    assert!(
        r.text()
            .contains("DISCONNECTED: cannot reach the coordinator"),
        "{}",
        r.text()
    );
    assert!(
        !r.text().contains("eligible 0"),
        "no numbers before the fleet ever answered:\n{}",
        r.text()
    );

    show(&mut r, fleet());
    assert!(
        r.text().contains("connected, updated 0s ago"),
        "{}",
        r.text()
    );
    r.ui.depot.tick(T0 + 40_000);
    r.settle();
    assert!(
        r.text().contains("STALE: no answer for 40s"),
        "{}",
        r.text()
    );
    r.ui.depot.apply(Update::Fleet(Err(DepotError::new(
        ErrorCode::CoordinatorUnavailable,
        "gone",
    ))));
    r.settle();
    let text = r.text();
    assert!(
        text.contains("DISCONNECTED, data from 40s ago: gone"),
        "{text}"
    );
    assert!(text.contains("cargo build --release"), "{text}");

    let mut sick = fleet();
    sick.buses.backend_healthy = false;
    sick.buses.backend_error = Some("manager unreachable".into());
    show(&mut r, sick);
    assert!(r.text().contains("BACKEND UNHEALTHY"), "{}", r.text());
}

#[test]
fn filter_sort_and_show_change_the_table_and_the_selection_follows_the_passenger() {
    let mut d = Depot::default();
    d.apply(Update::Fleet(Ok(fleet())));
    let ids = |d: &Depot| {
        let tail = |s: String| s[s.len() - 4..].to_owned();
        d.visible()
            .iter()
            .map(|j| tail(j.id.to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&d), ["0005", "0004", "0003", "0002", "0001"]);
    key(&mut d, KeyCode::Down);
    let chosen = d.selected().unwrap();
    assert!(chosen.to_string().ends_with("0004"));

    key(&mut d, KeyCode::Char('s'));
    key(&mut d, KeyCode::Char('s'));
    assert_eq!(ids(&d), ["0001", "0002", "0003", "0004", "0005"]);
    assert_eq!(
        d.selected(),
        Some(chosen),
        "sorting keeps the passenger, not the row"
    );

    // A refresh that adds a newer passenger does not move the selection onto it.
    let mut newer = fleet();
    newer.passengers.insert(
        0,
        passenger(9, PassengerState::Queued, &["true"], None, None),
    );
    d.apply(Update::Fleet(Ok(newer)));
    assert_eq!(d.selected(), Some(chosen));

    key(&mut d, KeyCode::Char('f'));
    assert_eq!(ids(&d), ["0005", "0009"], "waiting only, oldest first");
    key(&mut d, KeyCode::Char('f'));
    assert_eq!(ids(&d), ["0004"]);
    key(&mut d, KeyCode::Char('f'));
    assert_eq!(ids(&d), ["0001", "0002", "0003"]);
    key(&mut d, KeyCode::Char('f'));

    key(&mut d, KeyCode::Char('/'));
    for c in "mars".chars() {
        key(&mut d, KeyCode::Char(c));
    }
    assert_eq!(ids(&d), ["0002", "0004"]);
    assert_eq!(key(&mut d, KeyCode::Enter), None);
    assert_eq!(
        key(&mut d, KeyCode::Esc),
        None,
        "the first Esc drops the filter"
    );
    assert_eq!(ids(&d).len(), 6);
    assert_eq!(key(&mut d, KeyCode::Esc), Some(Effect::Close));
    assert_eq!(key(&mut d, KeyCode::Char('r')), Some(Effect::Refresh));
}

#[test]
fn what_the_fleet_sends_cannot_drive_the_terminal() {
    let mut r = open((120, 40), Theme::recording());
    let mut p = fleet();
    p.passengers[0] = passenger(
        5,
        PassengerState::Queued,
        &["echo", "\u{1b}]0;pwned\u{7}\u{1b}[2J\u{202e}"],
        None,
        Some("\u{1b}[31mred"),
    );
    p.buses.buses[0].hostname = "ma\u{1b}[2Jrs".into();
    show(&mut r, p);
    let text = r.text();
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n'),
        "{text:?}"
    );
    assert!(!text.contains('\u{202e}'), "{text:?}");
    assert!(
        text.contains("\\u{1b}"),
        "the escape is shown, not obeyed:\n{text}"
    );
}

#[test]
fn ascii_draws_only_ascii_and_the_selection_has_a_mark() {
    let mut theme = Theme::mono();
    theme.ascii = true;
    let mut r = open((120, 40), theme);
    show(&mut r, fleet());
    let text = r.text();
    assert!(text.is_ascii(), "{text}");
    assert!(text.lines().any(|l| l.contains("> 00000005")), "{text}");
    assert!(
        text.contains("[====="),
        "seat_reservation bars survive ascii:\n{text}"
    );
}

#[test]
fn the_dashboard_loop_gives_the_screen_its_keys_and_esc_closes_it() {
    let mut r = open((120, 40), Theme::recording());
    show(&mut r, fleet());
    let mut ctrl_c = CtrlC::default();
    let mut send = |r: &mut Rig, ev: Event| {
        let mut step = |app: &mut App<busfactory_graph::mini::MiniGraph>, m: Msg| app.step(m);
        let done = terminal_events(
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
        done
    };
    let press = |c| Event::Key(KeyEvent::new(c, KeyModifiers::NONE));
    let first = r.ui.depot.selected();
    send(&mut r, press(K::Char('j')));
    assert_ne!(r.ui.depot.selected(), first);
    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    send(&mut r, Event::Mouse(wheel));
    assert_eq!(r.ui.depot.selected(), first);
    assert!(
        r.ui.prompt.text.is_empty(),
        "keys never reach the prompt: {}",
        r.ui.prompt.text
    );
    assert_eq!(send(&mut r, press(K::Char('r'))).depot, [Effect::Refresh]);
    send(&mut r, press(K::Esc));
    assert_eq!(modal(&r), None);
    assert!(!r.text().contains("bars are declared seat_reservations"));
}

#[test]
fn the_io_task_asks_only_while_the_screen_is_open_and_never_changes_a_passenger() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let client = Arc::new(FakeClient::default());
        let request = DepotConfig::default()
            .request(PassengerSpec { argv: vec!["cargo".into(), "test".into()], profile: Some("unit-test".into()), ..PassengerSpec::default() })
            .unwrap();
        let id = client.submit(&request).await.unwrap().ticket_id;
        let mut link = spawn(client.clone(), Duration::from_secs(2));
        let quiet = tokio::time::timeout(Duration::from_secs(30), link.updates.recv()).await;
        assert!(quiet.is_err(), "nothing is asked while the screen is closed");

        link.set_open(true);
        let Some(Update::Fleet(Ok(p))) = link.updates.recv().await else { panic!("no fleet") };
        assert_eq!(p.passengers.len(), 1);
        client.set_unavailable(true);
        link.send(Effect::Refresh);
        let mut said = link.updates.recv().await;
        while matches!(said, Some(Update::Fleet(Ok(_)) | Update::Queue(_))) {
            said = link.updates.recv().await;
        }
        assert!(matches!(said, Some(Update::Fleet(Err(ref e))) if e.code == ErrorCode::CoordinatorUnavailable), "{said:?}");

        client.set_unavailable(false);
        link.set_open(false);
        drop(link);
        assert_eq!(client.status(id).await.unwrap().state, PassengerState::Queued);
        assert_eq!(fetch(&*client).await.unwrap().passengers.len(), 1);
    });
}

#[test]
fn an_ineligible_bus_shows_why_next_to_the_word_and_a_degraded_fleet_shows_in_the_header_599() {
    let mut r = open((120, 40), Theme::recording());
    let mut p = fleet();
    p.buses.buses[1].eligible = false;
    p.buses.buses[1].ineligible_reasons = vec!["no bus label depot.enabled=true".into()];
    p.buses.degraded = vec![busfactory_depot_core::fleet_watch::Degraded {
        hostname: "nas".into(),
        why: vec!["no bus label depot.enabled=true".into()],
    }];
    show(&mut r, p);
    let text = r.text();
    assert!(text.contains("FLEET DEGRADED"), "{text}");
    assert!(text.contains("nas"), "{text}");
    let row = text
        .lines()
        .find(|l| l.contains("nas") && l.contains("ineligible"))
        .expect("a row for nas");
    assert!(row.contains("no bus label"), "{row}");
}

#[test]
fn a_fleet_with_nothing_degraded_has_no_banner_599() {
    let mut r = open((120, 40), Theme::recording());
    show(&mut r, fleet());
    assert!(!r.text().contains("FLEET DEGRADED"));
}

#[test]
fn every_memory_figure_is_whole_gib_and_kib_never_shows_582() {
    let mut r = open((120, 40), Theme::recording());
    let mut p = fleet();
    let sized = |id: &str, host: &str, cpu: &str, kib: &str, reserved: ResourceRequest| BusInfo {
        total: res(cpu, kib),
        ..bus(id, host, Availability::Ready, Some(reserved))
    };
    p.buses.buses = vec![
        sized("w1", "mars", "8", "28504420KiB", res("4", "26GiB")),
        sized("w2", "higara", "8", "28444264KiB", res("1", "6MiB")),
        sized("w3", "colima", "4", "8026004KiB", res("0.5", "6144KiB")),
    ];
    show(&mut r, p);
    let text = r.text();
    assert!(!text.contains("KiB"), "KiB on screen:\n{text}");
    assert!(!text.contains("MiB"), "MiB on screen:\n{text}");
    assert!(!text.contains("0B"), "0B on screen:\n{text}");
    for want in [
        "eligible 20 cpu 62GiB on 3 of 3 buses",
        "26GiB/27GiB",
        "0GiB/27GiB",
        "0GiB/8GiB",
    ] {
        assert!(text.contains(want), "{want:?} is not on screen:\n{text}");
    }
}
