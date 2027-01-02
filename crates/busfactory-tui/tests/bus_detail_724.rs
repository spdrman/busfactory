mod common;

use std::time::Instant;

use busfactory_core::*;
use busfactory_depot_core::api::BusesResponse;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerState, PassengerStatus, Platform, ResourceRequest,
    TripStatus,
};
use busfactory_tui::app::{terminal_events, CtrlC};
use busfactory_tui::depot::{DepotView, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{
    Event, KeyCode as K, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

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
            peak_memory_bytes: None,
            peak_anon_bytes: None,
            cpu_usec: None,
            freed_bytes: None,
            leftover_note: None,
            cache_start: None,
            reserved_memory_bytes: None,
            last_borrower_at_ms: None,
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
        availability,
        total: res("8", "16GiB"),
        reserved,
        observed_at_ms: T0,
        ineligible_reasons: Vec::new(),
        guard: None,
        held_back: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        host: None,
        availability_reason: None,
        disk: None,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
    }
}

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

const BOX: &str = "bench-box";

fn with_bus() -> DepotView {
    let mut w = bus("w9", BOX, Availability::Ready, Some(res("2", "4GiB")));
    w.labels = vec!["bench".to_owned()];
    w.held_back = Some("waits for disk (io pressure 52%)".to_owned());
    w.ineligible_reasons = Vec::new();
    DepotView {
        passengers: vec![passenger(
            1,
            PassengerState::Succeeded,
            &["cargo", "test"],
            None,
            None,
        )],
        more: false,
        buses: BusesResponse {
            buses: vec![w],
            observed_at_ms: T0,
            backend_healthy: true,
            backend_error: None,
            gone: Vec::new(),
            fleet_now: ResourceRequest::default(),
            fleet_peak_24h: ResourceRequest::default(),
            degraded: Vec::new(),
            sweeps: Vec::new(),
            reapable: Vec::new(),
            limits: None,
            io_top: Default::default(),
            drive_life: Default::default(),
            seats: Default::default(),
            coordinator_version: None,
        },
        observed_at_ms: T0,
    }
}

fn shown_buses() -> Rig {
    let mut r = open((120, 40), Theme::recording());
    show(&mut r, with_bus());
    r
}

fn send(r: &mut Rig, ev: Event) {
    let mut ctrl_c = CtrlC::default();
    let mut step = |app: &mut App<busfactory_graph::mini::MiniGraph>, m: Msg| app.step(m);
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

fn type_key(r: &mut Rig, code: K) {
    send(
        r,
        Event::Key(crossterm::event::KeyEvent::new(code, KeyModifiers::NONE)),
    );
}

fn double_click_on(r: &mut Rig, needle: &str) {
    let (x, y) = r
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{}", r.text()));
    press(r, x, y);
    press(r, x, y);
}

#[test]
fn issue_724_a_double_click_on_a_bus_opens_its_detail() {
    let mut r = shown_buses();
    assert!(!r.text().contains("Bus detail"), "{}", r.text());
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("Bus detail"), "{text}");
    assert!(text.contains(BOX), "{text}");
}

#[test]
fn issue_724_the_detail_shows_labels_load_and_why_the_bus_is_held_back() {
    let mut r = shown_buses();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("labels"), "{text}");
    assert!(text.contains("bench"), "{text}");
    assert!(text.contains("waits for disk (io pressure 52%)"), "{text}");
    assert!(text.contains("no load report"), "{text}");
}

#[test]
fn issue_746_the_detail_shows_the_busy_share_of_the_cpus_next_to_their_pressure() {
    let shown = |busy: serde_json::Value| {
        let mut fleet = with_bus();
        fleet.buses.buses[0].load = serde_json::from_value(serde_json::json!({
            "cpu_pct": 92, "io_pct": 3, "memory_pct": 1, "load1_x100": 705, "cpu_busy_pct": busy,
        }))
        .unwrap();
        let mut r = open((140, 44), Theme::recording());
        show(&mut r, fleet);
        double_click_on(&mut r, BOX);
        r.text()
    };
    let text = shown(serde_json::json!(29));
    assert!(text.contains("cpu 29% busy, pressure 92%, io 3%"), "{text}");
    let old = shown(serde_json::Value::Null);
    assert!(old.contains("cpu pressure 92%, io 3%"), "{old}");
    assert!(!old.contains("busy"), "{old}");
}

#[test]
fn issue_724_a_field_the_bus_has_no_value_for_says_not_set() {
    let mut r = shown_buses();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("disk"), "{text}");
    assert!(text.contains("not set"), "{text}");
}

#[test]
fn issue_724_a_single_click_does_not_open_the_detail() {
    let mut r = shown_buses();
    let (x, y) = r.find(BOX).expect("the bus is listed");
    press(&mut r, x, y);
    assert!(!r.text().contains("Bus detail"), "{}", r.text());
}

#[test]
fn issue_724_escape_closes_the_detail() {
    let mut r = shown_buses();
    double_click_on(&mut r, BOX);
    assert!(r.text().contains("Bus detail"), "{}", r.text());
    type_key(&mut r, K::Esc);
    assert!(!r.text().contains("Bus detail"), "{}", r.text());
    assert_eq!(modal(&r).as_deref(), Some("depot"));
}

fn with_hardware(mut w: BusInfo) -> BusInfo {
    let mut value = serde_json::to_value(&w).unwrap();
    value["hardware"] = serde_json::json!({
        "cpu": {"model": "Intel i7-14700F", "cores": 20, "threads": 28},
        "memory": {"bytes": 34359738368u64, "kind": "DDR5", "mt_s": 5600},
        "gpus": [{"model": "NVIDIA RTX 4060", "vram_bytes": 8589934592u64}],
        "storage": [{"name": "nvme0n1", "kind": "nvme", "bytes": 1000204886016u64}],
    });
    w = serde_json::from_value(value).unwrap();
    w
}

fn shown_with_hardware() -> Rig {
    let mut fleet = with_bus();
    let w = fleet.buses.buses.remove(0);
    fleet.buses.buses.push(with_hardware(w));
    let mut r = open((140, 44), Theme::recording());
    show(&mut r, fleet);
    r
}

#[test]
fn issue_724_the_left_pane_is_a_tree_of_cpu_memory_gpu_and_storage() {
    let mut r = shown_with_hardware();
    double_click_on(&mut r, BOX);
    let text = r.text();
    for branch in ["CPU", "Memory", "GPU", "Storage"] {
        assert!(text.contains(branch), "{branch}:\n{text}");
    }
    assert!(text.contains("├─") && text.contains("└─"), "{text}");
}

#[test]
fn issue_724_leaves_name_the_memory_type_the_vram_and_the_storage_type() {
    let mut r = shown_with_hardware();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("20 cores"), "{text}");
    assert!(text.contains("DDR5"), "{text}");
    assert!(text.contains("NVIDIA RTX 4060"), "{text}");
    assert!(text.contains("8 GiB"), "{text}");
    assert!(text.contains("nvme0n1"), "{text}");
    assert!(text.contains("NVMe"), "{text}");
}

#[test]
fn issue_724_the_tree_is_on_the_left_and_the_detail_on_the_right() {
    let mut r = shown_with_hardware();
    double_click_on(&mut r, BOX);
    let (tree_x, _) = r.find("Storage").expect("the tree is shown");
    let (detail_x, _) = r.find("Eligibility").expect("the detail is shown");
    assert!(tree_x < detail_x, "tree at {tree_x}, detail at {detail_x}");
}

#[test]
fn issue_724_selecting_a_branch_shows_its_detail_on_the_right() {
    let mut r = shown_with_hardware();
    double_click_on(&mut r, BOX);
    let (x, y) = r.find("GPU").expect("the GPU branch is shown");
    press(&mut r, x, y);
    let text = r.text();
    assert!(text.contains("GPU detail"), "{text}");
    assert!(text.contains("VRAM"), "{text}");
}

#[test]
fn issue_724_hardware_the_probe_could_not_read_says_unknown() {
    let mut r = shown_buses();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("Memory"), "{text}");
    assert!(text.contains("unknown"), "{text}");
    assert!(!text.contains("DDR"), "{text}");
}

#[test]
fn issue_724_enter_on_the_buses_pane_opens_the_detail_and_the_arrows_walk_the_tree() {
    let mut r = shown_with_hardware();
    type_key(&mut r, K::Tab);
    type_key(&mut r, K::Enter);
    assert!(r.text().contains("Bus detail"), "{}", r.text());
    type_key(&mut r, K::Down);
    assert!(r.text().contains("CPU detail"), "{}", r.text());
    type_key(&mut r, K::Down);
    assert!(r.text().contains("Memory detail"), "{}", r.text());
    type_key(&mut r, K::Esc);
    assert!(!r.text().contains("Bus detail"), "{}", r.text());
    assert_eq!(modal(&r).as_deref(), Some("depot"));
}

#[test]
fn issue_724_enter_folds_and_unfolds_a_branch() {
    let mut r = shown_with_hardware();
    double_click_on(&mut r, BOX);
    for _ in 0..4 {
        type_key(&mut r, K::Down);
    }
    assert!(r.text().contains("Storage detail"), "{}", r.text());
    type_key(&mut r, K::Enter);
    assert!(!r.text().contains("└─ nvme0n1"), "{}", r.text());
    type_key(&mut r, K::Enter);
    assert!(r.text().contains("└─ nvme0n1"), "{}", r.text());
}

#[test]
fn issue_724_a_click_outside_the_pop_up_closes_it() {
    let mut r = shown_buses();
    double_click_on(&mut r, BOX);
    assert!(r.text().contains("Bus detail"), "{}", r.text());
    press(&mut r, 0, 0);
    assert!(!r.text().contains("Bus detail"), "{}", r.text());
    assert_eq!(modal(&r).as_deref(), Some("depot"));
}

#[test]
fn issue_724_a_bus_with_a_guard_shows_what_the_guard_holds() {
    let mut fleet = with_bus();
    fleet.buses.buses[0].guard = Some(res("1", "1GiB"));
    let mut r = open((120, 40), Theme::recording());
    show(&mut r, fleet);
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("1 cpu, 1 GiB held for the guard"), "{text}");
}

fn with_everything() -> DepotView {
    let mut fleet = with_bus();
    let w = fleet.buses.buses.remove(0);
    let mut value = serde_json::to_value(with_hardware(w)).unwrap();
    value["hardware"]["kernel"] = serde_json::json!("6.8.0-49-generic");
    value["hardware"]["arch"] = serde_json::json!("x86_64");
    value["engine"] = serde_json::json!({
        "version": "29.10.1", "os": "linux", "arch": "x86_64", "role": "worker",
        "state": "ready", "availability": "active", "addr": "10.0.0.2",
    });
    value["declared"] = serde_json::json!({
        "disk": "200GiB", "disk_slots": 2, "disk_group": "nas", "work_volume": "nfs",
        "engine_tunnel": true, "gpus": 1,
    });
    fleet
        .buses
        .buses
        .push(serde_json::from_value(value).unwrap());
    fleet.buses.limits = serde_json::from_value(serde_json::json!({
        "max_cpu_pressure": 81, "max_io_pressure": 55, "max_memory_pressure": 33,
        "unreported_max_passengers": 3,
    }))
    .unwrap();
    fleet
}

fn shown_with_everything() -> Rig {
    let mut r = open((140, 44), Theme::recording());
    show(&mut r, with_everything());
    r
}

fn line_with(text: &str, needle: &str) -> String {
    text.lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{text}"))
        .to_owned()
}

#[test]
fn issue_724_the_tree_has_network_and_runtime_from_the_engine() {
    let mut r = shown_with_everything();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(
        line_with(&text, "Runtime").contains("Docker 29.10.1"),
        "{text}"
    );
    assert!(line_with(&text, "Network").contains("10.0.0.2"), "{text}");
}

#[test]
fn issue_724_selecting_runtime_shows_the_engine_the_kernel_and_the_swarm_state() {
    let mut r = shown_with_everything();
    double_click_on(&mut r, BOX);
    let (x, y) = r.find("Runtime").expect("the Runtime branch is shown");
    press(&mut r, x, y);
    let text = r.text();
    assert!(text.contains("Runtime detail"), "{text}");
    assert!(
        line_with(&text, "kernel").contains("6.8.0-49-generic"),
        "{text}"
    );
    assert!(line_with(&text, "swarm role").contains("worker"), "{text}");
    assert!(line_with(&text, "swarm state").contains("ready"), "{text}");
    assert!(
        line_with(&text, "availability").contains("active"),
        "{text}"
    );
}

#[test]
fn issue_724_the_root_detail_shows_the_declared_bus_and_the_fleet_limits() {
    let mut r = shown_with_everything();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(line_with(&text, "disk slots").contains('2'), "{text}");
    assert!(line_with(&text, "disk group").contains("nas"), "{text}");
    assert!(line_with(&text, "work volume").contains("nfs"), "{text}");
    assert!(line_with(&text, "engine tunnel").contains("yes"), "{text}");
    assert!(line_with(&text, "cpu pressure").contains("81%"), "{text}");
    assert!(
        text.lines()
            .any(|l| l.contains("io pressure") && l.contains("55%")),
        "{text}"
    );
    assert!(line_with(&text, "unreported").contains('3'), "{text}");
}

#[test]
fn issue_724_an_old_coordinator_without_the_new_fields_says_unknown() {
    let mut r = shown_buses();
    double_click_on(&mut r, BOX);
    let text = r.text();
    for field in [
        "disk slots",
        "engine tunnel",
        "cpu pressure",
        "Runtime",
        "Network",
    ] {
        assert!(
            line_with(&text, field).contains("unknown"),
            "{field}:\n{text}"
        );
    }
}

#[test]
fn issue_724_a_virtual_machine_says_so_with_the_host_it_runs_on() {
    let mut fleet = with_bus();
    let w = fleet.buses.buses.remove(0);
    let mut value = serde_json::to_value(with_hardware(w)).unwrap();
    value["host"] = serde_json::json!("macbook");
    value["hardware"]["virtualized"] = serde_json::json!(true);
    fleet
        .buses
        .buses
        .push(serde_json::from_value(value).unwrap());
    let mut r = open((140, 44), Theme::recording());
    show(&mut r, fleet);
    double_click_on(&mut r, "macbook");
    let text = r.text();
    assert!(
        line_with(&text, "Memory").contains("virtual, on macbook"),
        "{text}"
    );
}

#[test]
fn issue_724_control_characters_in_reported_values_are_shown_escaped() {
    let mut fleet = with_everything();
    let mut value = serde_json::to_value(fleet.buses.buses.remove(0)).unwrap();
    value["hardware"]["cpu"]["model"] = serde_json::json!("Evil\u{1b}[2J CPU");
    value["engine"]["os"] = serde_json::json!("linux\u{1b}[31m");
    fleet
        .buses
        .buses
        .push(serde_json::from_value(value).unwrap());
    let mut r = open((140, 44), Theme::recording());
    show(&mut r, fleet);
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text}");
    assert!(
        line_with(&text, "Evil").contains("Evil\\u{1b}[2J"),
        "{text}"
    );
    assert!(
        line_with(&text, "Runtime").contains("Linux\\u{1b}[31m"),
        "{text}"
    );
}
