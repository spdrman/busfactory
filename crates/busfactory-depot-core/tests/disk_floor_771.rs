use busfactory_depot_core::bus::LoadReport;
use busfactory_depot_core::config::{DepotConfig, Limits};

const GIB: u64 = 1 << 30;

#[test]
fn the_default_byte_floor_is_a_quarter_of_a_small_disk_and_20gib_of_a_big_one_771() {
    let limits = Limits::default();
    assert_eq!(limits.floor_bytes(20 * GIB), 5 * GIB);
    assert_eq!(limits.floor_bytes(80 * GIB), 20 * GIB);
    assert_eq!(limits.floor_bytes(2000 * GIB), 20 * GIB);
    assert_eq!(limits.floor_bytes(0), 0);
}

#[test]
fn a_byte_floor_the_operator_sets_is_never_second_guessed_771() {
    let config = DepotConfig::parse("[limits]\ndisk_floor_bytes = \"30GiB\"\n").unwrap();
    assert_eq!(config.limits.floor_bytes(20 * GIB), 30 * GIB);
    assert!(DepotConfig::parse("[limits]\ndisk_floor_bytes = \"lots\"\n").is_err());
}

#[test]
fn a_load_report_and_a_bus_from_before_the_disk_figures_still_read_771() {
    let report: LoadReport =
        serde_json::from_str(r#"{"cpu_pct":1,"io_pct":2,"memory_pct":3,"load1_x100":4}"#).unwrap();
    assert_eq!(
        (report.disk_free_bytes, report.disk_total_bytes),
        (None, None)
    );
    let sent = serde_json::to_string(&report).unwrap();
    assert!(!sent.contains("disk"), "{sent}");
}
