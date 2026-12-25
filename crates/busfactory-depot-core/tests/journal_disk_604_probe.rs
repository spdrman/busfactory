use busfactory_depot_core::journal_disk::{
    iscsi_backing_paths, parse_container_mounts, parse_probe_output, probe_from_reading,
    shared_with, ContainerMount, ProbeReading, PROBE_MOUNT, PROBE_SCRIPT,
};

#[test]
fn the_probe_script_times_fsync_inside_the_one_mounted_volume() {
    assert_eq!(PROBE_MOUNT, "/probe");
    assert!(PROBE_SCRIPT.contains("os.fsync"));
    assert!(PROBE_SCRIPT.contains("/probe"));
    assert!(PROBE_SCRIPT.contains("/proc/pressure/io"));
    assert!(!PROBE_SCRIPT.contains("docker.sock"));
}

#[test]
fn probe_output_is_read_line_by_line() {
    let out = "fsync_ms 1.500\nfsync_ms 2.250\nfree_bytes 1319413953331\nfilesystem ext4\nio_some_avg60 12.50\nnoise\n";
    let r = parse_probe_output(out);
    assert_eq!(r.samples_ms, [1.5, 2.25]);
    assert_eq!(r.free_bytes, Some(1_319_413_953_331));
    assert_eq!(r.filesystem.as_deref(), Some("ext4"));
    assert_eq!(r.io_some_pct, Some(12.5));
}

#[test]
fn missing_lines_stay_unknown() {
    let r = parse_probe_output("fsync_ms 3.0\n");
    assert_eq!(r.samples_ms, [3.0]);
    assert_eq!(r.free_bytes, None);
    assert_eq!(r.filesystem, None);
    assert_eq!(r.io_some_pct, None);
    assert_eq!(parse_probe_output(""), ProbeReading::default());
}

#[test]
fn a_reading_becomes_a_volume_probe_only_with_samples_and_room() {
    let reading = ProbeReading {
        samples_ms: (1..=100).map(f64::from).collect(),
        free_bytes: Some(5 << 30),
        filesystem: Some("btrfs".into()),
        io_some_pct: Some(7.0),
    };
    let probe = probe_from_reading("/volume2", &reading, vec!["retnd".into()]).unwrap();
    assert_eq!(probe.path, "/volume2");
    assert_eq!(probe.filesystem, "btrfs");
    assert_eq!(probe.free_bytes, 5 << 30);
    assert_eq!(probe.fsync.p99_ms, 99.0);
    assert_eq!(probe.io_some_pct, 7.0);
    assert_eq!(probe.shared_with, ["retnd"]);

    let empty = ProbeReading::default();
    assert_eq!(probe_from_reading("/x", &empty, vec![]), None);
}

#[test]
fn container_mounts_come_from_docker_inspect() {
    let json = r#"[
      {"Name": "/retnd", "Mounts": [{"Source": "/volume1/retnd", "Destination": "/data"}]},
      {"Name": "/web", "Mounts": [{"Source": "/volume2/web", "Destination": "/srv"}, {"Source": "/volume1/shared", "Destination": "/s"}]},
      {"Name": "/bare", "Mounts": []}
    ]"#;
    let mounts = parse_container_mounts(json).unwrap();
    assert_eq!(
        mounts,
        [
            ContainerMount {
                container: "retnd".into(),
                source: "/volume1/retnd".into()
            },
            ContainerMount {
                container: "web".into(),
                source: "/volume2/web".into()
            },
            ContainerMount {
                container: "web".into(),
                source: "/volume1/shared".into()
            },
        ]
    );
    assert!(parse_container_mounts("not json").is_err());
}

#[test]
fn iscsi_backing_files_come_from_the_target_config() {
    let json = r#"{"storage_objects": [
      {"name": "lun0", "dev": "/volume1/iscsi/lun0.img", "plugin": "fileio"},
      {"name": "lun1", "dev": "/dev/vg0/lun1", "plugin": "block"}
    ]}"#;
    assert_eq!(
        iscsi_backing_paths(json),
        ["/volume1/iscsi/lun0.img", "/dev/vg0/lun1"]
    );
    assert!(iscsi_backing_paths("garbage").is_empty());
}

#[test]
fn a_volume_lists_the_containers_and_luns_that_use_it_once_each() {
    let mounts = [
        ContainerMount {
            container: "retnd".into(),
            source: "/volume1/retnd".into(),
        },
        ContainerMount {
            container: "retnd".into(),
            source: "/volume1/other".into(),
        },
        ContainerMount {
            container: "web".into(),
            source: "/volume2/web".into(),
        },
        ContainerMount {
            container: "near".into(),
            source: "/volume10/x".into(),
        },
    ];
    let luns = ["/volume1/iscsi/lun0.img".to_string()];
    assert_eq!(shared_with("/volume1", &mounts, &luns), ["iSCSI", "retnd"]);
    assert_eq!(shared_with("/volume2", &mounts, &luns), ["web"]);
    assert!(shared_with("/volume3", &mounts, &luns).is_empty());
}
