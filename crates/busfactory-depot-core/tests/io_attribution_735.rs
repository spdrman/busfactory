use std::path::Path;

use busfactory_depot_core::bus::{BusLoad, LoadReport};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::io_attribution::{
    disk_totals, group_totals, read_snapshot, IoSnapshot, IoTop, Plateau, PlateauChange,
};

const MIN: u64 = 60_000;

const DISKSTATS: &str = "   8       0 sda 100 0 2000 10 50 0 4000 20 0 30 40\n   8       1 sda1 90 0 1800 9 40 0 3000 15 0 25 35\n   7       0 loop0 5 0 999 1 0 0 0 0 0 1 1\n";

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn snapshot(
    at_ms: u64,
    read: u64,
    written: u64,
    groups: Option<&[(&str, u64, u64)]>,
) -> IoSnapshot {
    IoSnapshot {
        at_ms,
        disk_read_bytes: read,
        disk_write_bytes: written,
        groups: groups.map(|g| {
            g.iter()
                .map(|(n, r, w)| ((*n).to_string(), (*r, *w)))
                .collect()
        }),
    }
}

#[test]
fn issue_735_diskstats_totals_count_sectors_of_512_bytes_for_the_devices_asked_for() {
    let whole = disk_totals(DISKSTATS, |name| name == "sda");
    assert_eq!(whole, (2000 * 512, 4000 * 512));
    let all = disk_totals(DISKSTATS, |_| true);
    assert_eq!(all, ((2000 + 1800 + 999) * 512, (4000 + 3000) * 512));
}

#[test]
fn issue_735_a_short_or_garbled_diskstats_line_is_skipped() {
    assert_eq!(disk_totals("8 0 sda 1 2\nnot a line\n", |_| true), (0, 0));
}

#[test]
fn issue_735_io_stat_sums_read_and_written_bytes_over_every_device() {
    let text = "8:0 rbytes=1000 wbytes=2000 rios=1 wios=2 dbytes=0 dios=0\n259:0 rbytes=10 wbytes=20 rios=1 wios=1 dbytes=0 dios=0\n";
    assert_eq!(group_totals(text), (1010, 2020));
    assert_eq!(group_totals(""), (0, 0));
}

#[test]
fn issue_735_the_snapshot_skips_partitions_loop_devices_and_devices_under_another_device() {
    let dir = tempfile::tempdir().unwrap();
    let (proc, sys) = (dir.path().join("proc"), dir.path().join("sys"));
    write(&proc.join("diskstats"), "8 0 sda 1 0 100 0 1 0 200 0\n8 1 sda1 1 0 50 0 1 0 50 0\n9 0 md0 1 0 10 0 1 0 20 0\n7 0 loop0 1 0 999 0 1 0 999 0\n");
    std::fs::create_dir_all(sys.join("block/sda/holders/md0")).unwrap();
    std::fs::create_dir_all(sys.join("block/md0/holders")).unwrap();
    std::fs::create_dir_all(sys.join("block/loop0/holders")).unwrap();
    let taken = read_snapshot(5, &proc, &sys, &dir.path().join("host/cgroup")).unwrap();
    assert_eq!(
        (taken.disk_read_bytes, taken.disk_write_bytes),
        (10 * 512, 20 * 512)
    );
    assert_eq!(taken.groups, None);
}

#[test]
fn issue_735_the_snapshot_reads_every_io_stat_under_the_cgroup_mount_by_relative_path() {
    let dir = tempfile::tempdir().unwrap();
    let (proc, sys, cgroup) = (
        dir.path().join("proc"),
        dir.path().join("sys"),
        dir.path().join("host/cgroup"),
    );
    write(&proc.join("diskstats"), "8 0 sda 1 0 100 0 1 0 200 0\n");
    write(&cgroup.join("cgroup.controllers"), "io memory\n");
    write(
        &cgroup.join("system.slice/ssh.service/io.stat"),
        "8:0 rbytes=5 wbytes=7 rios=0 wios=0\n",
    );
    write(
        &cgroup.join("system.slice/io.stat"),
        "8:0 rbytes=5 wbytes=9 rios=0 wios=0\n",
    );
    let taken = read_snapshot(5, &proc, &sys, &cgroup).unwrap();
    let groups = taken.groups.unwrap();
    assert_eq!(groups.get("system.slice/ssh.service"), Some(&(5, 7)));
    assert_eq!(groups.get("system.slice"), Some(&(5, 9)));
}

#[test]
fn issue_735_a_disk_whose_partition_carries_another_device_is_not_counted_twice() {
    let dir = tempfile::tempdir().unwrap();
    let (proc, sys) = (dir.path().join("proc"), dir.path().join("sys"));
    write(
        &proc.join("diskstats"),
        "8 0 sda 1 0 100 0 1 0 200 0\n8 3 sda3 1 0 100 0 1 0 200 0\n253 0 dm-0 1 0 90 0 1 0 190 0\n",
    );
    std::fs::create_dir_all(sys.join("block/sda/holders")).unwrap();
    std::fs::create_dir_all(sys.join("block/sda/sda3/holders/dm-0")).unwrap();
    std::fs::create_dir_all(sys.join("block/dm-0/holders")).unwrap();
    let taken = read_snapshot(5, &proc, &sys, &dir.path().join("host/cgroup")).unwrap();
    assert_eq!(
        (taken.disk_read_bytes, taken.disk_write_bytes),
        (90 * 512, 190 * 512)
    );
}

#[test]
fn issue_735_the_io_stat_of_the_root_cgroup_is_the_whole_host_and_no_user() {
    let dir = tempfile::tempdir().unwrap();
    let (proc, cgroup) = (dir.path().join("proc"), dir.path().join("host/cgroup"));
    write(&proc.join("diskstats"), "8 0 sda 1 0 100 0 1 0 200 0\n");
    write(&cgroup.join("cgroup.controllers"), "io memory\n");
    let stat = |written: u64| {
        let text = format!("8:0 rbytes=0 wbytes={written} rios=0 wios=0\n");
        write(&cgroup.join("io.stat"), &text);
        write(&cgroup.join("system.slice/ssh.service/io.stat"), &text);
    };
    let taken = |at_ms: u64| read_snapshot(at_ms, &proc, &dir.path().join("sys"), &cgroup).unwrap();
    stat(0);
    let before = taken(0);
    stat(5000);
    let users = IoTop::between(&before, &taken(1000))
        .unwrap()
        .users
        .unwrap();
    let said: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(said, ["system.slice/ssh.service"]);
}

#[test]
fn issue_735_counters_without_an_earlier_reading_are_not_taken_for_a_rate() {
    let before = snapshot(0, 0, 0, None);
    let after = snapshot(1000, 0, 0, Some(&[("a.service", 0, 9_000_000_000)]));
    assert_eq!(IoTop::between(&before, &after).unwrap().users, None);
}

#[test]
fn issue_735_a_directory_that_is_not_a_cgroup_mount_gives_no_attribution() {
    let dir = tempfile::tempdir().unwrap();
    let (proc, cgroup) = (dir.path().join("proc"), dir.path().join("host/cgroup"));
    write(&proc.join("diskstats"), "8 0 sda 1 0 100 0 1 0 200 0\n");
    write(
        &cgroup.join("system.slice/io.stat"),
        "8:0 rbytes=5 wbytes=7\n",
    );
    let taken = read_snapshot(5, &proc, &dir.path().join("sys"), &cgroup).unwrap();
    assert_eq!(taken.groups, None);
}

#[test]
fn issue_735_rates_are_bytes_per_second_over_the_time_between_snapshots() {
    let before = snapshot(0, 0, 0, Some(&[("a.service", 0, 0)]));
    let after = snapshot(
        10_000,
        50_000_000,
        100_000_000,
        Some(&[("a.service", 0, 100_000_000)]),
    );
    let top = IoTop::between(&before, &after).unwrap();
    assert_eq!(
        (top.read_bytes_per_s, top.write_bytes_per_s),
        (5_000_000, 10_000_000)
    );
    let users = top.users.unwrap();
    assert_eq!(users.len(), 1);
    assert_eq!(
        (users[0].name.as_str(), users[0].write_bytes_per_s),
        ("a.service", 10_000_000)
    );
}

#[test]
fn issue_735_no_time_between_snapshots_gives_no_rate() {
    let same = snapshot(7, 0, 0, None);
    assert_eq!(IoTop::between(&same, &same), None);
}

#[test]
fn issue_735_only_the_top_three_users_are_named_busiest_first() {
    let names = ["a", "b", "c", "d", "e"];
    let before = snapshot(0, 0, 0, Some(&names.map(|n| (n, 0, 0))));
    let after = snapshot(
        1000,
        0,
        0,
        Some(&[
            ("a", 0, 10),
            ("b", 0, 50),
            ("c", 30, 0),
            ("d", 0, 20),
            ("e", 0, 0),
        ]),
    );
    let users = IoTop::between(&before, &after).unwrap().users.unwrap();
    let said: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(said, ["b", "c", "d"]);
}

#[test]
fn issue_735_a_parent_cgroup_is_left_out_when_a_child_under_it_moved_the_bytes() {
    let before = snapshot(
        0,
        0,
        0,
        Some(&[
            ("system.slice", 0, 0),
            ("system.slice/docker-x.scope", 0, 0),
        ]),
    );
    let after = snapshot(
        1000,
        0,
        0,
        Some(&[
            ("system.slice", 0, 900),
            ("system.slice/docker-x.scope", 0, 800),
        ]),
    );
    let users = IoTop::between(&before, &after).unwrap().users.unwrap();
    let said: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(said, ["system.slice/docker-x.scope"]);
}

#[test]
fn issue_735_a_cgroup_that_appeared_between_snapshots_counts_from_zero() {
    let before = snapshot(0, 0, 0, Some(&[]));
    let after = snapshot(1000, 0, 0, Some(&[("new.scope", 0, 4000)]));
    let users = IoTop::between(&before, &after).unwrap().users.unwrap();
    assert_eq!(users[0].write_bytes_per_s, 4000);
}

#[test]
fn issue_735_a_container_id_is_shortened_to_twelve_characters() {
    let id = "0123456789abcdef".repeat(4);
    let before = snapshot(0, 0, 0, Some(&[]));
    let after = snapshot(
        1000,
        0,
        0,
        Some(&[(format!("system.slice/docker-{id}.scope").as_str(), 0, 1)]),
    );
    let users = IoTop::between(&before, &after).unwrap().users.unwrap();
    assert_eq!(users[0].name, "system.slice/docker-0123456789ab.scope");
}

#[test]
fn issue_735_without_the_cgroup_mount_the_line_says_what_is_missing() {
    let top = IoTop::between(
        &snapshot(0, 0, 0, None),
        &snapshot(1000, 30_000_000, 12_000_000, None),
    )
    .unwrap();
    assert_eq!(top.users, None);
    assert_eq!(
        top.describe(),
        "io 42.0 MB/s, attribution needs the guard's cgroup mount"
    );
}

#[test]
fn issue_735_with_the_mount_the_line_names_each_user_with_its_rates() {
    let before = snapshot(0, 0, 0, Some(&[("a.service", 0, 0)]));
    let after = snapshot(
        1000,
        0,
        41_000_000,
        Some(&[("a.service", 1_000_000, 40_000_000)]),
    );
    let said = IoTop::between(&before, &after).unwrap().describe();
    assert_eq!(
        said,
        "io 41.0 MB/s, top: a.service read 1.0 write 40.0 MB/s"
    );
}

#[test]
fn issue_735_a_plateau_starts_only_after_the_pressure_stayed_over_the_percent_for_the_minutes() {
    let mut plateau = Plateau::default();
    assert_eq!(plateau.observe(0, 20, 15, 5), None);
    assert_eq!(plateau.observe(4 * MIN, 20, 15, 5), None);
    assert!(!plateau.active());
    assert_eq!(
        plateau.observe(5 * MIN, 20, 15, 5),
        Some(PlateauChange::Started { above_since_ms: 0 })
    );
    assert!(plateau.active());
    assert_eq!(plateau.observe(6 * MIN, 20, 15, 5), None);
}

#[test]
fn issue_735_the_percent_itself_does_not_count_as_over() {
    let mut plateau = Plateau::default();
    assert_eq!(plateau.observe(0, 15, 15, 5), None);
    assert_eq!(plateau.observe(10 * MIN, 15, 15, 5), None);
    assert!(!plateau.active());
}

#[test]
fn issue_735_a_dip_before_the_minutes_are_up_restarts_the_count() {
    let mut plateau = Plateau::default();
    plateau.observe(0, 20, 15, 5);
    plateau.observe(3 * MIN, 5, 15, 5);
    assert_eq!(plateau.observe(5 * MIN, 20, 15, 5), None);
    assert_eq!(plateau.observe(9 * MIN, 20, 15, 5), None);
    assert_eq!(
        plateau.observe(10 * MIN, 20, 15, 5),
        Some(PlateauChange::Started {
            above_since_ms: 5 * MIN
        })
    );
}

#[test]
fn issue_735_a_plateau_ends_after_the_pressure_stayed_under_for_the_minutes_and_says_when_it_dropped(
) {
    let mut plateau = Plateau::default();
    plateau.observe(0, 20, 15, 5);
    plateau.observe(5 * MIN, 20, 15, 5);
    assert_eq!(plateau.observe(40 * MIN, 3, 15, 5), None);
    assert!(plateau.active());
    assert_eq!(
        plateau.observe(45 * MIN, 3, 15, 5),
        Some(PlateauChange::Ended {
            started_ms: 5 * MIN,
            ended_ms: 40 * MIN
        })
    );
    assert!(!plateau.active());
}

#[test]
fn issue_735_a_short_dip_inside_a_plateau_does_not_end_it() {
    let mut plateau = Plateau::default();
    plateau.observe(0, 20, 15, 5);
    plateau.observe(5 * MIN, 20, 15, 5);
    plateau.observe(20 * MIN, 3, 15, 5);
    assert_eq!(plateau.observe(22 * MIN, 30, 15, 5), None);
    assert_eq!(plateau.observe(30 * MIN, 3, 15, 5), None);
    assert!(plateau.active());
}

#[test]
fn issue_735_the_fleet_defaults_are_fifteen_percent_for_five_minutes() {
    let fleet = DepotConfig::default().fleet;
    assert_eq!(
        (fleet.io_attribution_percent, fleet.io_attribution_minutes),
        (15, 5)
    );
    let set =
        DepotConfig::parse("[fleet]\nio_attribution_percent = 25\nio_attribution_minutes = 10\n")
            .unwrap()
            .fleet;
    assert_eq!(
        (set.io_attribution_percent, set.io_attribution_minutes),
        (25, 10)
    );
}

#[test]
fn issue_735_a_percent_outside_1_to_100_and_zero_minutes_are_refused() {
    for text in [
        "[fleet]\nio_attribution_percent = 0\n",
        "[fleet]\nio_attribution_percent = 101\n",
        "[fleet]\nio_attribution_minutes = 0\n",
    ] {
        let said = DepotConfig::parse(text).unwrap_err().to_string();
        assert!(said.contains("io_attribution"), "{said}");
    }
}

#[test]
fn issue_735_the_load_report_carries_io_top_and_an_old_report_still_parses() {
    let old: LoadReport =
        serde_json::from_str(r#"{"cpu_pct":1,"io_pct":2,"memory_pct":3,"load1_x100":4}"#).unwrap();
    assert_eq!(old.io_top, None);
    assert!(!serde_json::to_string(&old).unwrap().contains("io_top"));
    let report = LoadReport {
        load: BusLoad::default(),
        io_top: Some(IoTop {
            read_bytes_per_s: 1,
            write_bytes_per_s: 2,
            users: None,
        }),
        ..LoadReport::default()
    };
    let again: LoadReport = serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
    assert_eq!(again, report);
}
