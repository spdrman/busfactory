use busfactory_depot_core::bus::DiskInfo;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::resources::parse_bytes;

#[test]
fn the_defaults_keep_a_few_images_and_cap_the_state_dir() {
    let c = DepotConfig::default().cleanup;
    assert_eq!(c.keep_last_images, 3);
    assert!(c.docker_hosts.is_empty());
    assert!(parse_bytes(&c.state_dir_ceiling).unwrap() >= 1 << 30);
}

#[test]
fn a_cleanup_section_overrides_them() {
    let c = DepotConfig::parse("[cleanup]\nkeep_last_images = 1\nstate_dir_ceiling = \"10GiB\"\n")
        .unwrap()
        .cleanup;
    assert_eq!(c.keep_last_images, 1);
    assert_eq!(parse_bytes(&c.state_dir_ceiling).unwrap(), 10 << 30);
}

#[test]
fn there_is_no_second_floor_the_free_space_floor_is_the_limits_one() {
    for gone in [
        "free_floor_percent = 20",
        "build_cache_max_age_hours = 72",
        "helper_image = \"alpine:3.20\"",
    ] {
        let e = DepotConfig::parse(&format!("[cleanup]\n{gone}\n")).unwrap_err();
        assert!(e.message.contains("unknown field"), "{gone}: {}", e.message);
    }
    assert!(DepotConfig::parse("[limits]\ndisk_floor_percent = 20\n").is_ok());
}

#[test]
fn a_docker_host_is_a_unix_socket_or_a_loopback_address_and_nothing_that_would_cross_a_network_in_plain(
) {
    for good in [
        "unix:///var/run/docker.sock",
        "tcp://127.0.0.1:2375",
        "tcp://localhost:2375",
        "http://[::1]:2375",
    ] {
        let text = format!("[cleanup.docker_hosts]\nmars = \"{good}\"\n");
        assert!(DepotConfig::parse(&text).is_ok(), "{good}");
    }
    for bad in [
        "tcp://10.0.0.5:2375",
        "http://mars:2375",
        "tcp://0.0.0.0:2375",
        "https://mars:2376",
        "ssh://mars",
    ] {
        let e =
            DepotConfig::parse(&format!("[cleanup.docker_hosts]\nmars = \"{bad}\"\n")).unwrap_err();
        assert!(
            e.message.contains("cleanup.docker_hosts.mars"),
            "{bad}: {}",
            e.message
        );
    }
}

#[test]
fn a_ceiling_that_is_not_a_size_is_refused() {
    let e = DepotConfig::parse("[cleanup]\nstate_dir_ceiling = \"lots\"\n").unwrap_err();
    assert!(e.message.contains("state_dir_ceiling"), "{}", e.message);
}

#[test]
fn the_shortfall_is_what_it_takes_to_get_back_over_the_floor_by_the_same_rule_as_the_draining_check(
) {
    let gib = 1u64 << 30;
    let disk = |free| DiskInfo {
        free: Some(free),
        total: Some(100 * gib),
        ..DiskInfo::default()
    };
    assert_eq!(disk(30 * gib).shortfall(20, 0), 0);
    assert_eq!(disk(10 * gib).shortfall(20, 0), 10 * gib);
    assert_eq!(disk(30 * gib).shortfall(10, 50 * gib), 20 * gib);
    assert_eq!(DiskInfo::default().shortfall(20, gib), 0);
    for free in [5 * gib, 19 * gib, 20 * gib, 21 * gib, 60 * gib] {
        let d = disk(free);
        assert_eq!(
            d.shortfall(20, 0) > 0,
            d.below_floor(20, 0).is_some(),
            "{free}"
        );
    }
}
