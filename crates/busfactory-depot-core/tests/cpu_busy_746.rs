use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::config::DepotConfig;

const BEFORE: &str = "cpu  1000 0 500 8000 500 0 0 0 0 0\ncpu0 500 0 250 4000 250 0 0 0 0 0\ncpu1 500 0 250 4000 250 0 0 0 0 0\nintr 1\n";
const AFTER: &str = "cpu  1200 0 600 8800 600 0 0 0 0 0\ncpu0 600 0 300 4400 300 0 0 0 0 0\ncpu1 600 0 300 4400 300 0 0 0 0 0\nintr 2\n";

fn load(cpu_pct: u32, busy: Option<u32>, load1_x100: u32) -> BusLoad {
    BusLoad {
        cpu_pct,
        io_pct: 0,
        memory_pct: 0,
        load1_x100,
        cpu_busy_pct: busy,
    }
}

#[test]
fn the_busy_share_leaves_out_idle_and_iowait() {
    assert_eq!(BusLoad::busy_between(BEFORE, AFTER), Some(25));
}

#[test]
fn guest_time_is_not_counted_twice() {
    let with_guest = AFTER.replace(
        "cpu  1200 0 600 8800 600 0 0 0 0 0",
        "cpu  1200 0 600 8800 600 0 0 0 150 0",
    );
    assert_eq!(BusLoad::busy_between(BEFORE, &with_guest), Some(25));
}

#[test]
fn one_reading_alone_gives_no_figure() {
    assert_eq!(BusLoad::busy_between("", AFTER), None);
    assert_eq!(BusLoad::busy_between(BEFORE, ""), None);
    assert_eq!(BusLoad::busy_between(BEFORE, BEFORE), None);
    assert_eq!(BusLoad::busy_between("cpu  x y", "cpu  a b"), None);
}

#[test]
fn counters_that_went_backwards_give_no_figure() {
    assert_eq!(BusLoad::busy_between(AFTER, BEFORE), None);
}

#[test]
fn an_iowait_counter_that_drops_on_a_full_machine_still_gives_a_figure() {
    let full = "cpu  1900 0 600 8000 495 0 0 0 0 0\n";
    assert_eq!(BusLoad::busy_between(BEFORE, full), Some(100));
}

#[test]
fn an_old_report_without_the_busy_figure_still_parses() {
    let old: BusLoad =
        serde_json::from_str(r#"{"cpu_pct":92,"io_pct":0,"memory_pct":0,"load1_x100":700}"#)
            .unwrap();
    assert_eq!(old, load(92, None, 700));
    let text = serde_json::to_string(&old).unwrap();
    assert!(!text.contains("cpu_busy_pct"), "{text}");
}

#[test]
fn the_busy_figure_survives_a_round_trip() {
    let now = load(92, Some(29), 700);
    let back: BusLoad = serde_json::from_str(&serde_json::to_string(&now).unwrap()).unwrap();
    assert_eq!(back.cpu_busy_pct, Some(29));
}

#[test]
fn a_throttled_but_mostly_idle_bus_is_not_held_back() {
    let fleet = DepotConfig::default().fleet;
    assert_eq!(fleet.holds_back(&load(92, Some(29), 700), Some(28)), None);
}

#[test]
fn a_bus_that_is_really_busy_is_held_back_and_the_reason_has_both_numbers() {
    let fleet = DepotConfig::default().fleet;
    assert_eq!(
        fleet
            .holds_back(&load(92, Some(95), 700), Some(28))
            .as_deref(),
        Some("cpu 95% busy, pressure 92%")
    );
}

#[test]
fn an_old_guard_with_a_load_under_the_thread_count_takes_work() {
    let fleet = DepotConfig::default().fleet;
    assert_eq!(fleet.holds_back(&load(92, None, 2200), Some(28)), None);
}

#[test]
fn an_old_guard_with_a_load_over_the_thread_count_is_held_back() {
    let fleet = DepotConfig::default().fleet;
    let why = fleet.holds_back(&load(92, None, 3050), Some(28)).unwrap();
    assert!(why.starts_with("cpu pressure 92%"), "{why}");
    assert!(why.contains("30.50") && why.contains("28 threads"), "{why}");
}

#[test]
fn an_old_guard_with_pressure_under_the_limit_is_never_held_for_cpu() {
    let fleet = DepotConfig::default().fleet;
    assert_eq!(fleet.holds_back(&load(60, None, 9000), Some(28)), None);
}

#[test]
fn an_old_guard_on_a_bus_with_unknown_threads_is_not_held_for_cpu() {
    let fleet = DepotConfig::default().fleet;
    assert_eq!(fleet.holds_back(&load(92, None, 9000), None), None);
}

#[test]
fn the_busy_limit_is_the_same_setting_and_strictly_above() {
    let fleet = DepotConfig::default().fleet;
    assert_eq!(fleet.max_cpu_pressure, 80);
    assert_eq!(fleet.holds_back(&load(0, Some(80), 0), Some(28)), None);
    assert!(fleet.holds_back(&load(0, Some(81), 0), Some(28)).is_some());
}
