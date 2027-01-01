use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fleet_watch::{
    degraded, guard_without_label, labels_to_restore, silent_buses, without_expected, BusEvent,
    BusWatch, REPEAT_WARN_MS,
};
use busfactory_depot_core::{Arch, Availability, BusInfo, Platform, ResourceRequest};

fn bus(host: &str, availability: Availability, reasons: &[&str]) -> BusInfo {
    BusInfo {
        id: format!("id-{host}"),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: reasons.is_empty(),
        ineligible_reasons: reasons.iter().map(|r| (*r).to_owned()).collect(),
        availability,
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

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

const NO_LABEL: &str = "no bus label depot.enabled=true";

#[test]
fn a_bus_that_lost_its_label_is_degraded_with_the_rule_it_fails() {
    let buses = [
        bus("HIGARA", Availability::Ready, &[NO_LABEL]),
        bus("MARS", Availability::Ready, &[]),
    ];
    let out = degraded(&names(&["HIGARA", "MARS"]), &buses);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].hostname, "HIGARA");
    assert_eq!(out[0].why, [NO_LABEL]);
}

#[test]
fn a_bus_that_is_missing_down_or_drained_is_degraded_in_words() {
    let buses = [
        bus("a", Availability::Down, &[]),
        bus("b", Availability::Draining, &[]),
        bus("c", Availability::Unknown, &[]),
    ];
    let out = degraded(&names(&["a", "b", "c", "gone"]), &buses);
    let why = |host: &str| {
        out.iter()
            .find(|d| d.hostname == host)
            .unwrap()
            .why
            .join("; ")
    };
    assert!(why("a").contains("down"));
    assert!(why("b").contains("drained or paused"));
    assert!(why("c").contains("unknown"));
    assert!(why("gone").contains("not in the swarm"));
}

#[test]
fn nothing_is_degraded_when_nothing_is_expected_or_everything_is_there() {
    let buses = [bus("a", Availability::Ready, &[])];
    assert!(degraded(&[], &[bus("x", Availability::Down, &["no"])]).is_empty());
    assert!(degraded(&names(&["a"]), &buses).is_empty());
    assert!(degraded(&names(&["A"]), &buses).is_empty());
}

#[test]
fn a_bus_that_is_not_expected_is_never_degraded_however_it_looks() {
    let buses = [bus("x", Availability::Down, &[NO_LABEL])];
    assert!(degraded(&names(&["a"]), &buses)
        .iter()
        .all(|d| d.hostname == "a"));
}

#[test]
fn the_watch_is_quiet_for_a_bus_that_stays_eligible() {
    let mut watch = BusWatch::default();
    let buses = [bus("a", Availability::Ready, &[])];
    assert!(watch.observe(0, &buses).is_empty());
    assert!(watch.observe(60_000, &buses).is_empty());
}

#[test]
fn the_drop_is_said_once_with_its_reasons_and_the_return_once() {
    let mut watch = BusWatch::default();
    watch.observe(0, &[bus("a", Availability::Ready, &[])]);
    let out = watch.observe(10_000, &[bus("a", Availability::Ready, &[NO_LABEL])]);
    assert_eq!(
        out,
        [BusEvent::Out {
            hostname: "a".into(),
            reasons: vec![NO_LABEL.into()]
        }]
    );
    assert!(watch
        .observe(20_000, &[bus("a", Availability::Ready, &[NO_LABEL])])
        .is_empty());
    let back = watch.observe(30_000, &[bus("a", Availability::Ready, &[])]);
    assert_eq!(
        back,
        [BusEvent::Back {
            hostname: "a".into()
        }]
    );
    assert!(watch
        .observe(40_000, &[bus("a", Availability::Ready, &[])])
        .is_empty());
}

#[test]
fn a_bus_that_stays_out_is_repeated_slowly() {
    let mut watch = BusWatch::default();
    watch.observe(0, &[bus("a", Availability::Ready, &[])]);
    let bad = [bus("a", Availability::Ready, &[NO_LABEL])];
    watch.observe(1_000, &bad);
    assert!(watch.observe(1_000 + REPEAT_WARN_MS - 1, &bad).is_empty());
    let again = watch.observe(1_000 + REPEAT_WARN_MS, &bad);
    assert_eq!(
        again,
        [BusEvent::StillOut {
            hostname: "a".into(),
            reasons: vec![NO_LABEL.into()]
        }]
    );
    assert!(watch.observe(1_000 + REPEAT_WARN_MS + 1, &bad).is_empty());
}

#[test]
fn the_coordinators_bus_kept_out_on_purpose_is_not_repeated_in_five_hours_957() {
    let mut watch = BusWatch::default();
    watch.quiet_coordinator_bus = true;
    let mut host = bus(
        "HIGARA",
        Availability::Ready,
        &["manager is not taking passengers"],
    );
    host.hosts_coordinator = true;
    let first = watch.observe(0, std::slice::from_ref(&host));
    assert_eq!(first.len(), 1);
    assert!(!matches!(first[0], BusEvent::StillOut { .. }));
    let hour = 3_600_000;
    for step in 1..=10u64 {
        let later = watch.observe(step * hour / 2, std::slice::from_ref(&host));
        assert!(later.is_empty(), "{later:?}");
    }
}

#[test]
fn a_reason_change_on_the_coordinators_bus_is_said_once_957() {
    let mut watch = BusWatch::default();
    watch.quiet_coordinator_bus = true;
    let mut host = bus(
        "HIGARA",
        Availability::Ready,
        &["manager is not taking passengers"],
    );
    host.hosts_coordinator = true;
    watch.observe(0, std::slice::from_ref(&host));
    host.ineligible_reasons = vec!["manager is not taking passengers".into(), "disk low".into()];
    let changed = watch.observe(60_000, std::slice::from_ref(&host));
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(watch
        .observe(120_000, std::slice::from_ref(&host))
        .is_empty());
}

#[test]
fn a_reason_change_on_an_ordinary_bus_is_repeated_at_once_957() {
    let mut watch = BusWatch::default();
    watch.observe(0, &[bus("a", Availability::Ready, &[NO_LABEL])]);
    let worse = [bus("a", Availability::Ready, &[NO_LABEL, "disk low"])];
    assert_eq!(
        watch.observe(60_000, &worse),
        [BusEvent::StillOut {
            hostname: "a".into(),
            reasons: vec![NO_LABEL.into(), "disk low".into()]
        }]
    );
    assert!(watch.observe(120_000, &worse).is_empty());
}

#[test]
fn an_ordinary_bus_is_still_reminded_when_the_coordinator_bus_is_quiet_957() {
    let mut watch = BusWatch::default();
    watch.quiet_coordinator_bus = true;
    let bad = [bus("a", Availability::Ready, &[NO_LABEL])];
    watch.observe(0, &bad);
    let again = watch.observe(REPEAT_WARN_MS, &bad);
    assert!(matches!(again[..], [BusEvent::StillOut { .. }]));
}

#[test]
fn a_bus_first_seen_ineligible_is_said_at_once() {
    let mut watch = BusWatch::default();
    let out = watch.observe(0, &[bus("a", Availability::Ready, &[NO_LABEL])]);
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0], BusEvent::Out { .. }));
}

#[test]
fn each_bus_is_tracked_on_its_own() {
    let mut watch = BusWatch::default();
    watch.observe(
        0,
        &[
            bus("a", Availability::Ready, &[]),
            bus("b", Availability::Ready, &[]),
        ],
    );
    let out = watch.observe(
        1,
        &[
            bus("a", Availability::Ready, &[NO_LABEL]),
            bus("b", Availability::Ready, &[]),
        ],
    );
    assert_eq!(out.len(), 1);
}

#[test]
fn only_an_expected_ready_bus_that_lost_just_its_label_is_restored() {
    let buses = [
        bus("lost", Availability::Ready, &[NO_LABEL]),
        bus("drained", Availability::Draining, &[NO_LABEL]),
        bus("down", Availability::Down, &[NO_LABEL]),
        bus("old", Availability::Ready, &["Docker Engine older than 29"]),
        bus(
            "both",
            Availability::Ready,
            &[NO_LABEL, "Docker Engine older than 29"],
        ),
        bus("stranger", Availability::Ready, &[NO_LABEL]),
        bus("fine", Availability::Ready, &[]),
    ];
    let expected = names(&["lost", "drained", "down", "old", "both", "fine"]);
    assert_eq!(labels_to_restore(&expected, &buses), ["lost"]);
}

#[test]
fn a_guard_with_no_label_is_called_out_as_the_signature_of_a_lost_label() {
    let buses = [
        bus("HIGARA", Availability::Ready, &[NO_LABEL]),
        bus("MARS", Availability::Ready, &[]),
        bus("NAS", Availability::Ready, &[NO_LABEL]),
    ];
    let guards = names(&["depot-guard-HIGARA", "depot-guard-MARS"]);
    let found = guard_without_label(&buses, &guards);
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("HIGARA"));
    assert!(found[0].contains("guard"));
}

#[test]
fn bus_remove_drops_the_name_from_the_config_and_keeps_the_rest() {
    let before = "[fleet]\nname = \"p\"\nexpected_buses = [\"HIGARA\", \"MARS\"]\nrestore_label = true\n\n[limits]\nretention_days = 3\n";
    let after = without_expected(before, "MARS").unwrap();
    let parsed = DepotConfig::parse(&after).unwrap();
    assert_eq!(parsed.fleet.expected_buses, ["HIGARA"]);
    assert!(parsed.fleet.restore_label);
    assert_eq!(parsed.limits.retention_days, 3);
    assert_eq!(without_expected(&after, "MARS").unwrap(), after);
    assert!(DepotConfig::parse(&without_expected("", "x").unwrap()).is_ok());
}

#[test]
fn the_fleet_section_takes_the_expected_list_and_restore_is_off_by_default() {
    let c = DepotConfig::parse("[fleet]\nexpected_buses = [\"HIGARA\", \"MARS\"]\n")
        .unwrap()
        .fleet;
    assert_eq!(c.expected_buses, ["HIGARA", "MARS"]);
    assert!(!c.restore_label);
    assert!(DepotConfig::default().fleet.expected_buses.is_empty());
}

#[test]
fn a_name_listed_twice_or_empty_is_refused() {
    for bad in ["[\"a\", \"a\"]", "[\"\"]", "[\"a b\"]"] {
        let e = DepotConfig::parse(&format!("[fleet]\nexpected_buses = {bad}\n")).unwrap_err();
        assert!(e.message.contains("expected_buses"), "{bad}: {}", e.message);
    }
}

#[test]
fn a_bus_that_takes_passengers_but_sends_no_load_report_is_named_with_the_fix_667() {
    let mut reporting = bus("HIGARA", Availability::Ready, &[]);
    reporting.load = Some(busfactory_depot_core::bus::BusLoad::default());
    let silent = bus("MARS", Availability::Ready, &[]);
    let down = bus("NAS", Availability::Down, &[]);
    let unlabelled = bus("OLD", Availability::Ready, &[NO_LABEL]);
    let out = silent_buses(&[reporting, silent, down, unlabelled]);
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].contains("MARS"), "{out:?}");
    assert!(
        out[0].contains("busfactory depot guard update MARS"),
        "{out:?}"
    );
}
