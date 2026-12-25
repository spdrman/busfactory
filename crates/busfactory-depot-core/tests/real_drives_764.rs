use busfactory_depot_core::drive_life::{
    choose_rating, outlook, parse_smartctl, Basis, DriveKind, DriveReading, Outlook, RatingSource,
};
use serde_json::Value;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/data/smartctl/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn read(name: &str) -> DriveReading {
    parse_smartctl(&fixture(name)).unwrap()
}

fn estimate(reading: &DriveReading) -> Outlook {
    let rated = choose_rating(None, reading.model.as_deref());
    outlook(reading, rated.as_ref(), &[])
}

fn years(found: Outlook, wanted: f64) {
    match found {
        Outlook::Years {
            mean,
            sd,
            basis,
            rating,
        } => {
            assert!(
                (mean - wanted).abs() < wanted * 0.01,
                "{mean} is not {wanted}"
            );
            assert_eq!(sd, None);
            assert_eq!(basis, Basis::Lifetime);
            assert_eq!(rating, RatingSource::Table);
        }
        other => panic!("expected years, got {other:?}"),
    }
}

#[test]
fn the_exit_statuses_of_the_recordings_are_the_ones_smartctl_gave_though_the_data_is_good_764() {
    let wanted = [
        ("real_hdd_st500lm021.json", 160),
        ("real_ssd_850_evo.json", 0),
        ("real_ssd_870_evo.json", 0),
        ("real_iscsi_lun.json", 4),
        ("real_nvme_kingston.json", 4),
    ];
    for (name, status) in wanted {
        let doc: Value = serde_json::from_str(&fixture(name)).unwrap();
        assert_eq!(doc["smartctl"]["exit_status"], status, "{name}");
        assert!(parse_smartctl(&fixture(name)).is_ok(), "{name}");
    }
}

#[test]
fn a_laptop_hard_disk_counts_lbas_of_512_bytes_and_takes_its_hours_from_power_on_time_764() {
    let reading = read("real_hdd_st500lm021.json");
    assert_eq!(reading.device, "sda");
    assert_eq!(reading.kind, DriveKind::Hdd);
    assert_eq!(reading.written_bytes, Some(15_759_509_669 * 512));
    assert_eq!(reading.written_bytes, Some(8_068_868_950_528));
    assert_eq!(reading.read_bytes, Some(24_485_521_043 * 512));
    assert_eq!(reading.read_bytes, Some(12_536_586_774_016));
    assert_eq!(reading.power_on_hours, Some(13_435));
    assert_eq!(reading.wear_percent, None);
    assert_eq!(reading.healthy, Some(true));
    assert_eq!(estimate(&reading), Outlook::HardDisk);
}

#[test]
fn a_samsung_850_evo_counts_written_lbas_has_no_read_counter_and_wears_1_percent_764() {
    let reading = read("real_ssd_850_evo.json");
    assert_eq!(reading.device, "sdb");
    assert_eq!(reading.kind, DriveKind::Ssd);
    assert_eq!(reading.written_bytes, Some(3_277_400_691_200));
    assert_eq!(reading.read_bytes, None);
    assert_eq!(reading.wear_percent, Some(1));
    assert_eq!(reading.power_on_hours, Some(12_889));
    assert_eq!(reading.healthy, Some(true));
    years(estimate(&reading), 32.18);
}

#[test]
fn a_samsung_870_evo_ignores_attribute_252_and_wears_1_percent_764() {
    let reading = read("real_ssd_870_evo.json");
    assert_eq!(reading.device, "sdc");
    assert_eq!(reading.kind, DriveKind::Ssd);
    assert_eq!(reading.written_bytes, Some(3_281_817_719_808));
    assert_eq!(reading.read_bytes, None);
    assert_eq!(reading.wear_percent, Some(1));
    assert_eq!(reading.power_on_hours, Some(3_450));
    assert_eq!(reading.healthy, Some(true));
    years(estimate(&reading), 71.56);
}

#[test]
fn an_iscsi_lun_is_a_virtual_disk_with_nothing_available_764() {
    let reading = read("real_iscsi_lun.json");
    assert_eq!(reading.device, "sdd");
    assert_eq!(reading.kind, DriveKind::Virtual);
    assert_eq!(reading.read_bytes, None);
    assert_eq!(reading.written_bytes, None);
    assert_eq!(reading.read_ops, None);
    assert_eq!(reading.write_ops, None);
    assert_eq!(reading.wear_percent, None);
    assert_eq!(reading.power_on_hours, None);
    assert_eq!(reading.healthy, None);
    assert_eq!(estimate(&reading), Outlook::NotAvailable);
}

#[test]
fn a_kingston_nvme_counts_units_of_512000_bytes_and_is_healthy_though_exit_status_is_4_764() {
    let reading = read("real_nvme_kingston.json");
    assert_eq!(reading.device, "nvme0n1");
    assert_eq!(reading.kind, DriveKind::Nvme);
    assert_eq!(reading.written_bytes, Some(44_893_158 * 512_000));
    assert_eq!(reading.written_bytes, Some(22_985_296_896_000));
    assert_eq!(reading.read_bytes, Some(31_803_595_776_000));
    assert_eq!(reading.read_ops, Some(570_257_008));
    assert_eq!(reading.write_ops, Some(527_714_074));
    assert_eq!(reading.wear_percent, Some(4));
    assert_eq!(reading.power_on_hours, Some(3_496));
    assert_eq!(reading.healthy, Some(true));
    years(estimate(&reading), 5.153);
}

#[test]
fn no_serial_number_or_id_of_the_recordings_reaches_a_reading_764() {
    for name in [
        "real_hdd_st500lm021.json",
        "real_ssd_850_evo.json",
        "real_ssd_870_evo.json",
        "real_iscsi_lun.json",
        "real_nvme_kingston.json",
    ] {
        let reading = read(name);
        let shown = format!("{reading:?}");
        assert!(!shown.contains("EXAMPLE"), "{name}: {shown}");
    }
}
