use std::collections::BTreeMap;

use busfactory_depot::guard::{choose_image, target};
use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::{Availability, BusInfo, Platform, ResourceRequest};

#[test]
fn issue_722_the_missing_guard_image_error_names_the_script_that_builds_it() {
    for arch in [Arch::Arm64, Arch::Amd64] {
        let refused = choose_image(None, &BTreeMap::new(), None, Some(arch)).unwrap_err();
        assert!(refused.contains(arch.as_str()), "{refused}");
        assert!(refused.contains("tools/depot-guard-image.sh"), "{refused}");
    }
}

#[test]
fn issue_722_an_arm64_bus_takes_its_own_listed_image_not_the_amd64_one() {
    let images = BTreeMap::from([
        ("amd64".to_owned(), "higara:5000/depot-guard@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
        ("arm64".to_owned(), "higara:5000/depot-guard@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned()),
    ]);
    let chosen = choose_image(None, &images, None, Some(Arch::Arm64)).unwrap();
    assert!(chosen.ends_with(&"b".repeat(64)), "{chosen}");
}

fn bus(hostname: &str, label: Option<&str>, arch: Arch) -> BusInfo {
    BusInfo {
        id: format!("id-{hostname}"),
        hostname: hostname.into(),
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
        host: label.map(str::to_owned),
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
fn issue_722_guard_update_by_label_or_hostname_takes_the_arm64_image_and_the_labelled_guard() {
    let buses = [
        bus("colima", Some("mercury"), Arch::Arm64),
        bus("MARS", None, Arch::Amd64),
    ];
    let services = [
        "depot-guard-mars".to_owned(),
        "depot-guard-mercury".to_owned(),
    ];
    let images = BTreeMap::from([(
        "arm64".to_owned(),
        format!("higara:5000/depot-guard@sha256:{}", "b".repeat(64)),
    )]);
    let single = format!("higara:5000/depot-guard@sha256:{}", "a".repeat(64));
    for asked in ["mercury", "MERCURY", "colima"] {
        let (guard, arch) = target(asked, &buses, &services);
        assert_eq!(
            (guard.as_str(), arch),
            ("mercury", Some(Arch::Arm64)),
            "{asked}"
        );
        let chosen = choose_image(None, &images, Some(&single), arch).unwrap();
        assert!(chosen.ends_with(&"b".repeat(64)), "{asked}: {chosen}");
    }
    assert_eq!(
        target("MARS", &buses, &services),
        ("mars".to_owned(), Some(Arch::Amd64))
    );
}

#[test]
fn issue_722_a_label_two_buses_share_points_guard_update_at_neither() {
    let buses = [
        bus("a", Some("shared"), Arch::Arm64),
        bus("b", Some("shared"), Arch::Arm64),
    ];
    let services = ["depot-guard-shared".to_owned()];
    assert_eq!(target("shared", &buses, &services).1, None);
    assert_eq!(
        target("a", &buses, &services),
        ("a".to_owned(), Some(Arch::Arm64))
    );
}
