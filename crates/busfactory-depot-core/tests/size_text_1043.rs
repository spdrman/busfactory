use busfactory_depot_core::bus::DiskInfo;

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

fn disk(free: u64, total: u64) -> DiskInfo {
    DiskInfo {
        free: Some(free),
        total: Some(total),
        ..DiskInfo::default()
    }
}

#[test]
fn the_free_space_floor_message_from_the_screenshot_reads_in_gib_1043() {
    let why = disk(64_230_044 * KIB, 92_855_424 * KIB)
        .below_floor(99, 20_496_742 * KIB)
        .unwrap();
    assert_eq!(
        why,
        "disk below the free-space floor: 61GiB free of 89GiB (floor 99% or 20GiB)"
    );
    assert!(!why.contains("KiB"), "{why}");
}

#[test]
fn sixty_one_gib_free_of_eighty_eight_reads_in_whole_gib_1043() {
    let why = disk(61 * GIB, 88 * GIB).below_floor(80, 20 * GIB).unwrap();
    assert_eq!(
        why,
        "disk below the free-space floor: 61GiB free of 88GiB (floor 80% or 20GiB)"
    );
}

#[test]
fn a_size_under_ten_gib_keeps_one_decimal_1043() {
    let why = disk(GIB * 55 / 10, 100 * GIB)
        .below_floor(1, GIB * 95 / 10)
        .unwrap();
    assert_eq!(
        why,
        "disk below the free-space floor: 5.5GiB free of 100GiB (floor 1% or 9.5GiB)"
    );
}

#[test]
fn a_size_under_a_gib_reads_in_mib_and_under_a_mib_in_kib_1043() {
    let why = disk(700 * MIB + MIB / 2, 100 * GIB)
        .below_floor(1, 900 * MIB)
        .unwrap();
    assert!(why.contains("701MiB free of 100GiB"), "{why}");
    assert!(why.ends_with("or 900MiB)"), "{why}");
    let small = disk(300 * KIB, 100 * GIB)
        .below_floor(1, 512 * KIB)
        .unwrap();
    assert!(small.contains("300KiB free of 100GiB"), "{small}");
    assert!(small.ends_with("or 512KiB)"), "{small}");
}

#[test]
fn the_host_volume_message_reads_in_gib_too_1043() {
    let info = DiskInfo {
        host_free: Some(64_230_044 * KIB),
        host_total: Some(92_855_424 * KIB),
        ..DiskInfo::default()
    };
    assert_eq!(
        info.host_below_floor(99, 20_496_742 * KIB).unwrap(),
        "host volume below the free-space floor: 61GiB free of 89GiB (floor 99% or 20GiB)"
    );
}
