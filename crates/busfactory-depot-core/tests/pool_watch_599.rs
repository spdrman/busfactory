use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::pool_watch::{
    degraded, guard_without_label, labels_to_restore, silent_nodes, without_expected, NodeEvent, NodeWatch, REPEAT_WARN_MS,
};
use busfactory_depot_core::{Arch, Availability, Platform, ResourceRequest, WorkerInfo};

fn worker(host: &str, availability: Availability, reasons: &[&str]) -> WorkerInfo {
    WorkerInfo {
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
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

const NO_LABEL: &str = "no node label depot.enabled=true";

#[test]
fn a_node_that_lost_its_label_is_degraded_with_the_rule_it_fails() {
    let workers = [worker("HIGARA", Availability::Ready, &[NO_LABEL]), worker("MARS", Availability::Ready, &[])];
    let out = degraded(&names(&["HIGARA", "MARS"]), &workers);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].hostname, "HIGARA");
    assert_eq!(out[0].why, [NO_LABEL]);
}

#[test]
fn a_node_that_is_missing_down_or_drained_is_degraded_in_words() {
    let workers = [worker("a", Availability::Down, &[]), worker("b", Availability::Draining, &[]), worker("c", Availability::Unknown, &[])];
    let out = degraded(&names(&["a", "b", "c", "gone"]), &workers);
    let why = |host: &str| out.iter().find(|d| d.hostname == host).unwrap().why.join("; ");
    assert!(why("a").contains("down"));
    assert!(why("b").contains("drained or paused"));
    assert!(why("c").contains("unknown"));
    assert!(why("gone").contains("not in the swarm"));
}

#[test]
fn nothing_is_degraded_when_nothing_is_expected_or_everything_is_there() {
    let workers = [worker("a", Availability::Ready, &[])];
    assert!(degraded(&[], &[worker("x", Availability::Down, &["no"])]).is_empty());
    assert!(degraded(&names(&["a"]), &workers).is_empty());
    assert!(degraded(&names(&["A"]), &workers).is_empty());
}

#[test]
fn a_node_that_is_not_expected_is_never_degraded_however_it_looks() {
    let workers = [worker("x", Availability::Down, &[NO_LABEL])];
    assert!(degraded(&names(&["a"]), &workers).iter().all(|d| d.hostname == "a"));
}

#[test]
fn the_watch_is_quiet_for_a_node_that_stays_eligible() {
    let mut watch = NodeWatch::default();
    let workers = [worker("a", Availability::Ready, &[])];
    assert!(watch.observe(0, &workers).is_empty());
    assert!(watch.observe(60_000, &workers).is_empty());
}

#[test]
fn the_drop_is_said_once_with_its_reasons_and_the_return_once() {
    let mut watch = NodeWatch::default();
    watch.observe(0, &[worker("a", Availability::Ready, &[])]);
    let out = watch.observe(10_000, &[worker("a", Availability::Ready, &[NO_LABEL])]);
    assert_eq!(out, [NodeEvent::Out { hostname: "a".into(), reasons: vec![NO_LABEL.into()] }]);
    assert!(watch.observe(20_000, &[worker("a", Availability::Ready, &[NO_LABEL])]).is_empty());
    let back = watch.observe(30_000, &[worker("a", Availability::Ready, &[])]);
    assert_eq!(back, [NodeEvent::Back { hostname: "a".into() }]);
    assert!(watch.observe(40_000, &[worker("a", Availability::Ready, &[])]).is_empty());
}

#[test]
fn a_node_that_stays_out_is_repeated_slowly() {
    let mut watch = NodeWatch::default();
    watch.observe(0, &[worker("a", Availability::Ready, &[])]);
    let bad = [worker("a", Availability::Ready, &[NO_LABEL])];
    watch.observe(1_000, &bad);
    assert!(watch.observe(1_000 + REPEAT_WARN_MS - 1, &bad).is_empty());
    let again = watch.observe(1_000 + REPEAT_WARN_MS, &bad);
    assert_eq!(again, [NodeEvent::StillOut { hostname: "a".into(), reasons: vec![NO_LABEL.into()] }]);
    assert!(watch.observe(1_000 + REPEAT_WARN_MS + 1, &bad).is_empty());
}

#[test]
fn a_node_first_seen_ineligible_is_said_at_once() {
    let mut watch = NodeWatch::default();
    let out = watch.observe(0, &[worker("a", Availability::Ready, &[NO_LABEL])]);
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0], NodeEvent::Out { .. }));
}

#[test]
fn each_node_is_tracked_on_its_own() {
    let mut watch = NodeWatch::default();
    watch.observe(0, &[worker("a", Availability::Ready, &[]), worker("b", Availability::Ready, &[])]);
    let out = watch.observe(1, &[worker("a", Availability::Ready, &[NO_LABEL]), worker("b", Availability::Ready, &[])]);
    assert_eq!(out.len(), 1);
}

#[test]
fn only_an_expected_ready_node_that_lost_just_its_label_is_restored() {
    let workers = [
        worker("lost", Availability::Ready, &[NO_LABEL]),
        worker("drained", Availability::Draining, &[NO_LABEL]),
        worker("down", Availability::Down, &[NO_LABEL]),
        worker("old", Availability::Ready, &["Docker Engine older than 29"]),
        worker("both", Availability::Ready, &[NO_LABEL, "Docker Engine older than 29"]),
        worker("stranger", Availability::Ready, &[NO_LABEL]),
        worker("fine", Availability::Ready, &[]),
    ];
    let expected = names(&["lost", "drained", "down", "old", "both", "fine"]);
    assert_eq!(labels_to_restore(&expected, &workers), ["lost"]);
}

#[test]
fn a_guard_with_no_label_is_called_out_as_the_signature_of_a_lost_label() {
    let workers = [worker("HIGARA", Availability::Ready, &[NO_LABEL]), worker("MARS", Availability::Ready, &[]), worker("NAS", Availability::Ready, &[NO_LABEL])];
    let guards = names(&["depot-guard-HIGARA", "depot-guard-MARS"]);
    let found = guard_without_label(&workers, &guards);
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("HIGARA"));
    assert!(found[0].contains("guard"));
}

#[test]
fn node_remove_drops_the_name_from_the_config_and_keeps_the_rest() {
    let before = "[pool]\nname = \"p\"\nexpected_workers = [\"HIGARA\", \"MARS\"]\nrestore_label = true\n\n[limits]\nretention_days = 3\n";
    let after = without_expected(before, "MARS").unwrap();
    let parsed = DepotConfig::parse(&after).unwrap();
    assert_eq!(parsed.pool.expected_workers, ["HIGARA"]);
    assert!(parsed.pool.restore_label);
    assert_eq!(parsed.limits.retention_days, 3);
    assert_eq!(without_expected(&after, "MARS").unwrap(), after);
    assert!(DepotConfig::parse(&without_expected("", "x").unwrap()).is_ok());
}

#[test]
fn the_pool_section_takes_the_expected_list_and_restore_is_off_by_default() {
    let c = DepotConfig::parse("[pool]\nexpected_workers = [\"HIGARA\", \"MARS\"]\n").unwrap().pool;
    assert_eq!(c.expected_workers, ["HIGARA", "MARS"]);
    assert!(!c.restore_label);
    assert!(DepotConfig::default().pool.expected_workers.is_empty());
}

#[test]
fn a_name_listed_twice_or_empty_is_refused() {
    for bad in ["[\"a\", \"a\"]", "[\"\"]", "[\"a b\"]"] {
        let e = DepotConfig::parse(&format!("[pool]\nexpected_workers = {bad}\n")).unwrap_err();
        assert!(e.message.contains("expected_workers"), "{bad}: {}", e.message);
    }
}

#[test]
fn a_node_that_takes_jobs_but_sends_no_load_report_is_named_with_the_fix_667() {
    let mut reporting = worker("HIGARA", Availability::Ready, &[]);
    reporting.load = Some(busfactory_depot_core::worker::NodeLoad::default());
    let silent = worker("MARS", Availability::Ready, &[]);
    let down = worker("NAS", Availability::Down, &[]);
    let unlabelled = worker("OLD", Availability::Ready, &[NO_LABEL]);
    let out = silent_nodes(&[reporting, silent, down, unlabelled]);
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].contains("MARS"), "{out:?}");
    assert!(out[0].contains("busfactory depot guard update MARS"), "{out:?}");
}
