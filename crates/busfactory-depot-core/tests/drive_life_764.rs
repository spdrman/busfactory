use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::drive_life::{
    assemble, choose_rating, outlook, parse_smartctl, weekly_writes, Basis, DriveKind,
    DriveReading, Outlook, Rated, RatingSource, Sample, DAY_MS,
};
use busfactory_depot_core::io_attribution::disk_rates;

const TB: u64 = 1_000_000_000_000;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/data/smartctl/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn ssd(written_tb: u64, wear: Option<u32>, hours: Option<u64>) -> DriveReading {
    DriveReading {
        device: "nvme0n1".into(),
        kind: DriveKind::Nvme,
        model: None,
        read_bytes: Some(1),
        written_bytes: Some(written_tb * TB),
        read_ops: None,
        write_ops: None,
        wear_percent: wear,
        power_on_hours: hours,
        healthy: Some(true),
    }
}

fn rated(tbw_tb: f64) -> Rated {
    Rated {
        tbw_tb,
        source: RatingSource::Table,
        url: None,
    }
}

fn years(found: Outlook) -> (f64, Option<f64>, Basis, RatingSource) {
    match found {
        Outlook::Years {
            mean,
            sd,
            basis,
            rating,
        } => (mean, sd, basis, rating),
        other => panic!("expected years, got {other:?}"),
    }
}

fn near(found: f64, wanted: f64) {
    assert!((found - wanted).abs() < 0.001, "{found} is not {wanted}");
}

#[test]
fn an_nvme_drive_counts_in_units_of_512000_bytes_and_keeps_its_operations_764() {
    let reading = parse_smartctl(&fixture("nvme.json")).unwrap();
    assert_eq!(reading.device, "nvme0n1");
    assert_eq!(reading.kind, DriveKind::Nvme);
    assert_eq!(reading.model.as_deref(), Some("Samsung SSD 990 PRO 1TB"));
    assert_eq!(reading.read_bytes, Some(12_009_875_968_000));
    assert_eq!(reading.written_bytes, Some(6_320_987_136_000));
    assert_eq!(reading.read_ops, Some(345_678_901));
    assert_eq!(reading.write_ops, Some(234_567_890));
    assert_eq!(reading.wear_percent, Some(3));
    assert_eq!(reading.power_on_hours, Some(4321));
    assert_eq!(reading.healthy, Some(true));
}

#[test]
fn a_sata_ssd_counts_sectors_and_takes_wear_from_the_leveling_count_764() {
    let reading = parse_smartctl(&fixture("sata_ssd_lbas.json")).unwrap();
    assert_eq!(reading.device, "sda");
    assert_eq!(reading.kind, DriveKind::Ssd);
    assert_eq!(reading.written_bytes, Some(5_000_000_000_000));
    assert_eq!(reading.read_bytes, Some(10_000_000_000_000));
    assert_eq!(reading.read_ops, None);
    assert_eq!(reading.write_ops, None);
    assert_eq!(reading.wear_percent, Some(2));
    assert_eq!(reading.power_on_hours, Some(8760));
}

#[test]
fn a_vendor_that_counts_in_gibibytes_and_reports_life_left_is_converted_764() {
    let reading = parse_smartctl(&fixture("sata_ssd_gib.json")).unwrap();
    assert_eq!(reading.written_bytes, Some(1_073_741_824_000));
    assert_eq!(reading.read_bytes, Some(3_221_225_472_000));
    assert_eq!(reading.wear_percent, Some(10));
}

#[test]
fn a_vendor_that_counts_in_32_mebibyte_units_is_converted_764() {
    let reading = parse_smartctl(&fixture("sata_ssd_32mib.json")).unwrap();
    assert_eq!(reading.written_bytes, Some(1_073_741_824_000));
    assert_eq!(reading.read_bytes, Some(536_870_912_000));
    assert_eq!(reading.wear_percent, Some(3));
}

#[test]
fn a_hard_disk_has_totals_and_hours_but_no_wear_764() {
    let reading = parse_smartctl(&fixture("hdd.json")).unwrap();
    assert_eq!(reading.kind, DriveKind::Hdd);
    assert_eq!(reading.written_bytes, Some(20_480_000_000_000));
    assert_eq!(reading.read_bytes, Some(40_960_000_000_000));
    assert_eq!(reading.power_on_hours, Some(20000));
    assert_eq!(reading.wear_percent, None);
    assert_eq!(reading.healthy, Some(true));
}

#[test]
fn a_failing_health_check_is_kept_764() {
    let failing = fixture("hdd.json").replace("\"passed\": true", "\"passed\": false");
    assert_eq!(parse_smartctl(&failing).unwrap().healthy, Some(false));
    let nvme = fixture("nvme.json").replace("\"passed\": true", "\"passed\": false");
    assert_eq!(parse_smartctl(&nvme).unwrap().healthy, Some(false));
}

#[test]
fn virtual_disks_have_no_counters_and_no_verdict_764() {
    for name in ["virtual_virtio.json", "virtual_scsi.json"] {
        let reading = parse_smartctl(&fixture(name)).unwrap();
        assert_eq!(reading.kind, DriveKind::Virtual, "{name}");
        assert_eq!(reading.read_bytes, None, "{name}");
        assert_eq!(reading.written_bytes, None, "{name}");
        assert_eq!(reading.power_on_hours, None, "{name}");
        assert_eq!(reading.healthy, None, "{name}");
    }
}

#[test]
fn text_that_is_not_smartctl_output_is_refused_764() {
    assert!(parse_smartctl("not json").is_err());
    assert!(parse_smartctl("{}").is_err());
}

#[test]
fn a_serial_number_is_never_kept_or_shown_764() {
    for name in [
        "nvme.json",
        "sata_ssd_lbas.json",
        "hdd.json",
        "virtual_scsi.json",
    ] {
        let reading = parse_smartctl(&fixture(name)).unwrap();
        let life = assemble(&reading, None, &[], 1);
        let shown = format!(
            "{reading:?} {} {}",
            serde_json::to_string(&life).unwrap(),
            life.describe()
        );
        assert!(!shown.contains("TESTSERIAL"), "{name}: {shown}");
    }
}

#[test]
fn the_rating_comes_from_the_config_then_the_table_764() {
    let configured = choose_rating(Some(750.0), Some("Samsung SSD 990 PRO 1TB")).unwrap();
    assert_eq!(configured.source, RatingSource::Config);
    near(configured.tbw_tb, 750.0);
    let table = choose_rating(None, Some("Samsung SSD 990 PRO 1TB")).unwrap();
    assert_eq!(table.source, RatingSource::Table);
    near(table.tbw_tb, 600.0);
    assert!(table
        .url
        .as_deref()
        .is_some_and(|u| u.starts_with("https://")));
    let table = choose_rating(None, Some("Samsung SSD 870 EVO 1TB")).unwrap();
    near(table.tbw_tb, 600.0);
    assert!(choose_rating(None, Some("NoSuchMaker Disk 9000")).is_none());
    assert!(choose_rating(None, None).is_none());
}

#[test]
fn no_writes_at_all_gives_no_years_764() {
    let found = outlook(&ssd(0, None, Some(100)), Some(&rated(600.0)), &[0, 0, 0, 0]);
    assert_eq!(found, Outlook::NoWrites);
}

#[test]
fn one_week_of_history_uses_the_lifetime_average_without_a_deviation_764() {
    let found = outlook(&ssd(10, None, Some(1680)), Some(&rated(600.0)), &[2 * TB]);
    let (mean, sd, basis, rating) = years(found);
    near(mean, 11.307_323_75);
    assert_eq!(sd, None);
    assert_eq!(basis, Basis::Lifetime);
    assert_eq!(rating, RatingSource::Table);
}

#[test]
fn four_full_weeks_give_the_mean_and_the_spread_in_years_764() {
    let weeks = [TB, 2 * TB, 3 * TB, 2 * TB];
    let found = outlook(&ssd(100, None, Some(5000)), Some(&rated(600.0)), &weeks);
    let (mean, sd, basis, _) = years(found);
    near(mean, 4.791_238_877);
    near(sd.unwrap(), 1.956_015_081);
    assert_eq!(basis, Basis::Weekly);
}

#[test]
fn without_a_rating_the_wear_percentage_decides_what_is_left_764() {
    let weeks = [2 * TB; 4];
    let found = outlook(&ssd(100, Some(20), Some(5000)), None, &weeks);
    let (mean, sd, basis, rating) = years(found);
    near(mean, 3.832_991_102);
    near(sd.unwrap(), 0.0);
    assert_eq!(basis, Basis::Weekly);
    assert_eq!(rating, RatingSource::Wear);
}

#[test]
fn below_five_percent_wear_without_a_rating_says_it_is_too_early_764() {
    let found = outlook(&ssd(3, Some(4), Some(500)), None, &[TB; 4]);
    assert_eq!(found, Outlook::TooEarly);
    assert_eq!(
        outlook(&ssd(3, None, Some(500)), None, &[TB; 4]),
        Outlook::NoRating
    );
}

#[test]
fn a_rating_wins_over_the_wear_percentage_764() {
    let found = outlook(
        &ssd(100, Some(20), Some(5000)),
        Some(&rated(600.0)),
        &[2 * TB; 4],
    );
    let (mean, _, _, rating) = years(found);
    near(mean, 500.0 / 2.0 / (365.25 / 7.0));
    assert_eq!(rating, RatingSource::Table);
}

#[test]
fn a_drive_past_its_rating_has_no_years_left_764() {
    assert_eq!(
        outlook(&ssd(650, None, Some(9000)), Some(&rated(600.0)), &[TB; 4]),
        Outlook::PastRating
    );
    assert_eq!(
        outlook(&ssd(100, Some(100), Some(9000)), None, &[TB; 4]),
        Outlook::PastRating
    );
}

#[test]
fn hard_disks_and_virtual_disks_and_drives_without_counters_have_no_years_764() {
    let hdd = parse_smartctl(&fixture("hdd.json")).unwrap();
    assert_eq!(outlook(&hdd, None, &[TB; 4]), Outlook::HardDisk);
    let virtual_disk = parse_smartctl(&fixture("virtual_virtio.json")).unwrap();
    assert_eq!(outlook(&virtual_disk, None, &[]), Outlook::NotAvailable);
    let mut blind = ssd(1, None, Some(10));
    blind.written_bytes = None;
    assert_eq!(
        outlook(&blind, Some(&rated(600.0)), &[]),
        Outlook::NotAvailable
    );
}

fn daily(days: u64, per_day_tb: u64) -> Vec<Sample> {
    (0..=days)
        .map(|day| Sample {
            at_ms: 1_000 + day * DAY_MS,
            read_bytes: day * TB,
            written_bytes: day * per_day_tb * TB,
        })
        .collect()
}

#[test]
fn weekly_totals_come_from_the_daily_samples_764() {
    assert_eq!(weekly_writes(&daily(28, 1)), vec![7 * TB; 4]);
    assert_eq!(weekly_writes(&daily(20, 1)), vec![7 * TB; 2]);
    assert_eq!(weekly_writes(&daily(6, 1)), Vec::<u64>::new());
    assert_eq!(weekly_writes(&[]), Vec::<u64>::new());
}

#[test]
fn a_total_that_goes_down_means_a_new_drive_and_the_history_starts_again_764() {
    let mut samples = daily(20, 1);
    samples.extend((21..=24).map(|day| Sample {
        at_ms: 1_000 + day * DAY_MS,
        read_bytes: 0,
        written_bytes: (day - 20) * TB / 2,
    }));
    assert_eq!(weekly_writes(&samples), Vec::<u64>::new());
    samples.extend((25..=34).map(|day| Sample {
        at_ms: 1_000 + day * DAY_MS,
        read_bytes: 0,
        written_bytes: (day - 20) * TB / 2,
    }));
    assert_eq!(weekly_writes(&samples), vec![3_500_000_000_000]);
}

#[test]
fn a_drive_with_a_failing_check_or_under_a_year_left_warns_764() {
    let healthy = assemble(
        &ssd(100, None, Some(5000)),
        Some(&rated(600.0)),
        &[TB; 4],
        1,
    );
    assert_eq!(healthy.warning(), None);
    let mut failing = ssd(100, None, Some(5000));
    failing.healthy = Some(false);
    let life = assemble(&failing, Some(&rated(600.0)), &[TB; 4], 1);
    assert!(life.warning().unwrap().contains("health check"));
    let short = assemble(
        &ssd(590, None, Some(5000)),
        Some(&rated(600.0)),
        &[TB; 4],
        1,
    );
    assert!(
        short.warning().unwrap().contains("year"),
        "{:?}",
        short.warning()
    );
    let past = assemble(
        &ssd(650, None, Some(5000)),
        Some(&rated(600.0)),
        &[TB; 4],
        1,
    );
    assert!(past.warning().unwrap().contains("rated"));
    let hdd = assemble(&parse_smartctl(&fixture("hdd.json")).unwrap(), None, &[], 1);
    assert_eq!(hdd.warning(), None);
}

#[test]
fn the_years_read_as_average_plus_or_minus_deviation_764() {
    let weeks = [TB, 2 * TB, 3 * TB, 2 * TB];
    let life = assemble(&ssd(100, None, Some(5000)), Some(&rated(600.0)), &weeks, 1);
    assert_eq!(life.years_text(), "4.8 ± 2.0 years");
    let lifetime = assemble(&ssd(10, None, Some(1680)), Some(&rated(600.0)), &[], 1);
    assert_eq!(
        lifetime.years_text(),
        "11.3 years (lifetime average, no deviation yet)"
    );
    let hdd = assemble(&parse_smartctl(&fixture("hdd.json")).unwrap(), None, &[], 1);
    assert_eq!(hdd.years_text(), "no years for a hard disk");
    let virtual_disk = assemble(
        &parse_smartctl(&fixture("virtual_virtio.json")).unwrap(),
        None,
        &[],
        1,
    );
    assert_eq!(virtual_disk.years_text(), "not available");
}

#[test]
fn rates_come_from_two_diskstats_readings_and_skip_partitions_764() {
    let before =
        "259 0 nvme0n1 100 0 1000 0 50 0 0 0 0 0 0\n259 1 nvme0n1p1 100 0 1000 0 50 0 0 0 0 0 0\n";
    let after = "259 0 nvme0n1 120 0 5000 0 60 0 2000 0 0 0 0\n259 1 nvme0n1p1 120 0 5000 0 60 0 2000 0 0 0 0\n";
    let found = disk_rates(before, after, 2000, |name| name == "nvme0n1");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].device, "nvme0n1");
    assert_eq!(found[0].read_bytes_per_s, 1_024_000);
    assert_eq!(found[0].write_bytes_per_s, 512_000);
    assert_eq!(found[0].read_ops_per_s, 10);
    assert_eq!(found[0].write_ops_per_s, 5);
    assert!(disk_rates(before, after, 0, |_| true).is_empty());
}

#[test]
fn reading_drives_is_off_in_the_config_until_a_bus_switches_it_on_764() {
    let off = DepotConfig::parse("[buses.n1]\ngpus = 1\n").unwrap();
    assert!(!off.buses["n1"].drive_counters);
    assert!(off.buses["n1"].drive_tbw.is_empty());
    assert_eq!(off.fleet.smartctl_image, None);
    let on = DepotConfig::parse(
        &format!("[fleet]\nsmartctl_image = \"registry.local/smartctl@sha256:{}\"\n[buses.n1]\ndrive_counters = true\n[buses.n1.drive_tbw]\nnvme0n1 = 600.0\n", "a".repeat(64)),
    )
    .unwrap();
    assert!(on.buses["n1"].drive_counters);
    assert_eq!(on.buses["n1"].drive_tbw["nvme0n1"], 600.0);
    assert_eq!(
        on.fleet.smartctl_image.as_deref(),
        Some(format!("registry.local/smartctl@sha256:{}", "a".repeat(64)).as_str())
    );
}

#[test]
fn a_smartctl_image_without_a_digest_is_refused_with_a_clear_message_764() {
    for reference in [
        "registry.local/smartctl:latest",
        "registry.local/smartctl@sha256:aa",
        "registry.local/smartctl",
    ] {
        let text = format!("[fleet]\nsmartctl_image = \"{reference}\"\n");
        let refusal = DepotConfig::parse(&text).unwrap_err().to_string();
        assert!(refusal.contains("fleet.smartctl_image"), "{refusal}");
        assert!(refusal.contains("@sha256:"), "{refusal}");
    }
}
