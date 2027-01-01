use busfactory_depot_core::fleet_watch::silent_buses;
use busfactory_depot_core::{Arch, Availability, BusInfo, Platform, ResourceRequest};

fn silent(host: &str, arch: Arch) -> BusInfo {
    BusInfo {
        id: format!("id-{host}"),
        hostname: host.into(),
        platform: Platform { arch },
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: Availability::Ready,
        total: ResourceRequest::default(),
        reserved: None,
        observed_at_ms: 0,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        host: None,
        availability_reason: None,
        disk: None,
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
    }
}

#[test]
fn issue_722_a_silent_arm64_bus_is_told_to_build_the_guard_image_first() {
    let out = silent_buses(&[silent("colima", Arch::Arm64)]);
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].contains("tools/depot-guard-image.sh"), "{out:?}");
    assert!(out[0].contains("arm64"), "{out:?}");
    assert!(
        out[0].contains("busfactory depot guard update colima"),
        "{out:?}"
    );
}

#[test]
fn issue_722_a_silent_amd64_bus_keeps_the_plain_fix() {
    let out = silent_buses(&[silent("MARS", Arch::Amd64)]);
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(
        out[0].contains("busfactory depot guard update MARS"),
        "{out:?}"
    );
    assert!(!out[0].contains("tools/depot-guard-image.sh"), "{out:?}");
}
