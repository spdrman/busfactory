use busfactory_depot_core::journal_disk::{
    choose, describe, fsync_stats, judge, measure_fsync, parse_io_pressure, rank, DiskVerdict,
    FsyncStats, VolumeProbe,
};

fn probe(path: &str, p99: f64, io: f64, free_gib: u64, shared: &[&str]) -> VolumeProbe {
    VolumeProbe {
        path: path.into(),
        filesystem: "ext4".into(),
        free_bytes: free_gib << 30,
        shared_with: shared.iter().map(|s| s.to_string()).collect(),
        fsync: FsyncStats {
            p50_ms: p99 / 4.0,
            p99_ms: p99,
        },
        io_some_pct: io,
    }
}

#[test]
fn percentiles_use_nearest_rank() {
    let samples: Vec<f64> = (1..=100).map(f64::from).collect();
    let stats = fsync_stats(&samples).unwrap();
    assert_eq!(stats.p50_ms, 50.0);
    assert_eq!(stats.p99_ms, 99.0);
}

#[test]
fn no_samples_means_no_stats() {
    assert_eq!(fsync_stats(&[]), None);
}

#[test]
fn io_pressure_reads_the_some_line_avg60() {
    let text = "some avg10=1.50 avg60=41.25 avg300=3.00 total=123\nfull avg10=0.00 avg60=9.00 avg300=0.00 total=5\n";
    assert_eq!(parse_io_pressure(text), Some(41.25));
}

#[test]
fn io_pressure_garbage_is_none() {
    assert_eq!(parse_io_pressure("nothing here"), None);
    assert_eq!(parse_io_pressure(""), None);
}

#[test]
fn description_names_latency_pressure_and_room() {
    let line = describe(&probe("/volume2", 4.0, 2.0, 1200, &[]));
    assert_eq!(line, "/volume2: p99 fsync 4 ms, io some 2%, 1.2 TiB free");
}

#[test]
fn description_says_who_shares_the_volume() {
    let line = describe(&probe("/volume1", 180.0, 41.0, 300, &["iSCSI", "retnd"]));
    assert_eq!(
        line,
        "/volume1: p99 fsync 180 ms, io some 41%, 300.0 GiB free, shared with iSCSI, retnd"
    );
}

#[test]
fn the_fast_quiet_volume_ranks_first() {
    let probes = [
        probe("/volume1", 180.0, 41.0, 300, &["iSCSI"]),
        probe("/volume2", 4.0, 2.0, 1200, &[]),
        probe("/volume3", 4.0, 20.0, 1200, &[]),
    ];
    let ranked = rank(&probes);
    let order: Vec<&str> = ranked.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(order, ["/volume2", "/volume3", "/volume1"]);
    assert!(ranked[0].why.starts_with("/volume2: p99 fsync 4 ms"));
}

#[test]
fn a_pinned_path_wins_when_it_is_a_candidate() {
    let probes = [
        probe("/volume1", 180.0, 41.0, 300, &[]),
        probe("/volume2", 4.0, 2.0, 1200, &[]),
    ];
    let ranked = rank(&probes);
    assert_eq!(choose(&ranked, Some("/volume1")).unwrap().path, "/volume1");
    assert_eq!(choose(&ranked, None).unwrap().path, "/volume2");
    assert_eq!(choose(&ranked, Some("/nowhere")), None);
    assert_eq!(choose(&[], None), None);
}

#[test]
fn a_slow_disk_warns_on_p99() {
    let verdict = judge(
        FsyncStats {
            p50_ms: 20.0,
            p99_ms: 80.0,
        },
        Some(1.0),
    );
    assert!(matches!(verdict, DiskVerdict::Warn(m) if m.contains("p99 fsync 80 ms")));
}

#[test]
fn a_busy_disk_warns_on_io_pressure() {
    let verdict = judge(
        FsyncStats {
            p50_ms: 1.0,
            p99_ms: 5.0,
        },
        Some(35.0),
    );
    assert!(matches!(verdict, DiskVerdict::Warn(m) if m.contains("io pressure 35%")));
}

#[test]
fn a_quiet_fast_disk_is_fine_and_unknown_pressure_is_not_a_warning() {
    let stats = FsyncStats {
        p50_ms: 1.0,
        p99_ms: 5.0,
    };
    assert!(matches!(judge(stats, Some(2.0)), DiskVerdict::Ok(_)));
    assert!(matches!(judge(stats, None), DiskVerdict::Ok(_)));
}

#[test]
fn measuring_a_real_directory_gives_one_sample_per_round_and_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let samples = measure_fsync(dir.path(), 20).unwrap();
    assert_eq!(samples.len(), 20);
    assert!(samples.iter().all(|s| *s >= 0.0));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
