mod common;

use std::time::Instant;

use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::drive_life::DriveLife;
use busfactory_depot_core::{BusInfo, ResourceRequest};
use busfactory_tui::app::{terminal_events, CtrlC};
use busfactory_tui::depot::{DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{
    Event, KeyCode as K, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::style::Color;
use serde_json::json;

const T0: u64 = 1_000_000_000;
const BOX: &str = "bench-box";

fn ratio(a: Color, b: Color) -> f64 {
    let lum = |c: Color| {
        let Color::Rgb(r, g, b) = c else {
            panic!("not rgb: {c:?}")
        };
        let lin = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn bus() -> BusInfo {
    serde_json::from_value(json!({
        "id": "w9",
        "hostname": BOX,
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 17_179_869_184u64},
        "reserved": null,
        "observed_at_ms": T0,
        "hardware": {
            "storage": [
                {"name": "nvme0n1", "kind": "nvme", "bytes": 1000204886016u64},
                {"name": "vda", "bytes": 68719476736u64}
            ]
        },
    }))
    .unwrap()
}

fn nvme(extra: serde_json::Value) -> DriveLife {
    let mut base = json!({
        "device": "nvme0n1",
        "kind": "nvme",
        "read_at_ms": T0,
        "read_bytes": 12_009_875_968_000u64,
        "written_bytes": 6_320_987_136_000u64,
        "read_ops": 345_678_901u64,
        "write_ops": 234_567_890u64,
        "wear_percent": 3,
        "power_on_hours": 4321,
        "healthy": true,
        "rating_tbw_tb": 600.0,
        "outlook": {"state": "years", "mean": 6.2, "sd": 1.1, "basis": "weekly", "rating": "table"},
        "rate": {"device": "nvme0n1", "read_bytes_per_s": 1_500_000, "write_bytes_per_s": 2_500_000, "read_ops_per_s": 30, "write_ops_per_s": 40},
    });
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    serde_json::from_value(base).unwrap()
}

fn virtual_disk() -> DriveLife {
    serde_json::from_value(json!({
        "device": "vda", "kind": "virtual", "read_at_ms": T0,
        "outlook": {"state": "not_available"},
    }))
    .unwrap()
}

fn fleet(life: Vec<DriveLife>) -> DepotView {
    let mut buses = BusesResponse {
        buses: vec![bus()],
        observed_at_ms: T0,
        backend_healthy: true,
        fleet_now: ResourceRequest::default(),
        fleet_peak_24h: ResourceRequest::default(),
        ..BusesResponse::default()
    };
    if !life.is_empty() {
        buses.drive_life.insert("w9".into(), life);
    }
    DepotView {
        passengers: Vec::new(),
        more: false,
        buses,
        observed_at_ms: T0,
    }
}

fn opened(life: Vec<DriveLife>, theme: Theme) -> Rig {
    let mut r = Rig::new(session(), (140, 50), theme);
    r.type_text("/depot");
    r.key(K::Enter);
    r.ui.depot.tick(T0);
    r.ui.depot.apply(Update::Fleet(Ok(fleet(life))));
    r.settle();
    let (x, y) = r.find(BOX).expect("the bus is listed");
    for _ in 0..2 {
        press(&mut r, x, y);
    }
    r
}

fn send(r: &mut Rig, ev: Event) {
    let mut ctrl_c = CtrlC::default();
    let mut step = |app: &mut busfactory_core::App<busfactory_graph::mini::MiniGraph>,
                    m: busfactory_core::Msg| app.step(m);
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

fn press(r: &mut Rig, x: u16, y: u16) {
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        send(
            r,
            Event::Mouse(MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            }),
        );
    }
}

fn storage(mut r: Rig) -> Rig {
    for _ in 0..4 {
        send(
            &mut r,
            Event::Key(crossterm::event::KeyEvent::new(K::Down, KeyModifiers::NONE)),
        );
    }
    assert!(r.text().contains("Storage detail"), "{}", r.text());
    r
}

#[test]
fn the_storage_detail_shows_lifetime_wear_rates_and_years_left_per_disk_764() {
    let r = storage(opened(
        vec![nvme(json!({})), virtual_disk()],
        Theme::recording(),
    ));
    let text = r.text();
    for wanted in [
        "nvme0n1 lifetime",
        "6.3 TB",
        "12.0 TB",
        "234567890",
        "wear",
        "3%",
        "4321 h",
        "health",
        "years left",
        "6.2 ± 1.1 years",
        "600 TB",
        "1.5 MB/s",
        "2.5 MB/s",
        "vda lifetime",
        "not available",
    ] {
        assert!(text.contains(wanted), "{wanted}:\n{text}");
    }
    assert!(!text.contains("TESTSERIAL"), "{text}");
}

#[test]
fn a_bus_that_did_not_switch_it_on_shows_no_lifetime_section_764() {
    let r = storage(opened(Vec::new(), Theme::recording()));
    let text = r.text();
    assert!(!text.contains("lifetime"), "{text}");
    assert!(!text.contains("years left"), "{text}");
}

#[test]
fn a_failing_check_and_under_a_year_left_are_a_warning_in_the_warning_colour_764() {
    for theme in [Theme::recording(), Theme::light()] {
        let warn = theme.warn;
        let r = storage(opened(
            vec![nvme(json!({
                "healthy": false,
                "outlook": {"state": "years", "mean": 0.4, "sd": 0.1, "basis": "weekly", "rating": "table"},
            }))],
            theme,
        ));
        let text = r.text();
        assert!(text.contains("failing health check"), "{text}");
        assert!(text.contains("less than a year left"), "{text}");
        assert_eq!(r.cell_of("failing health check").fg, warn);
    }
}

#[test]
fn every_new_text_pair_is_at_least_4_5_to_1_in_both_themes_764() {
    for (name, theme) in [("recording", Theme::recording()), ("light", Theme::light())] {
        let r = storage(opened(
            vec![nvme(json!({
                "healthy": false,
                "outlook": {"state": "years", "mean": 0.4, "sd": 0.1, "basis": "weekly", "rating": "table"},
            }))],
            theme,
        ));
        for needle in [
            "nvme0n1 lifetime",
            "written",
            "6.3 TB",
            "years left",
            "0.4 ± 0.1 years",
            "failing health check",
            "1.5 MB/s",
        ] {
            let cell = r.cell_of(needle);
            let pane = if cell.bg == Color::Reset {
                theme.bg
            } else {
                cell.bg
            };
            let measured = ratio(cell.fg, pane);
            println!(
                "{name}: {needle:?} {:?} on {:?} = {measured:.2}",
                cell.fg, pane
            );
            assert!(measured >= 4.5, "{name}: {needle:?} is {measured:.2}");
        }
    }
}
