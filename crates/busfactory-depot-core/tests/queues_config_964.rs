use std::collections::BTreeMap;

use busfactory_depot_core::config::DepotConfig;

const FLEET: &str = "[fleet]\nname = \"home\"\nexpected_buses = [\"MARS\", \"NAS\", \"colima\"]\n[buses.MARS]\nlabels = [\"fast\"]\n[buses.NAS]\nlabels = [\"fast\"]\n[buses.colima]\nlabels = [\"bench\"]\nexclusive = [\"bench\"]\n";

fn parse(text: &str) -> Result<DepotConfig, String> {
    DepotConfig::parse(text).map_err(|e| e.message)
}

fn with(extra: &str) -> Result<DepotConfig, String> {
    parse(&format!("{FLEET}{extra}"))
}

fn refused(extra: &str, key: &str) {
    let e = with(extra).expect_err(extra);
    assert!(e.contains(key), "{extra:?} should name {key}, got {e}");
}

#[test]
fn a_config_with_no_queues_table_derives_default_and_bench_from_the_exclusive_labels() {
    let queues = with("").unwrap().queues();
    assert_eq!(queues.keys().collect::<Vec<_>>(), ["bench", "default"]);
    assert_eq!(queues["default"].buses, ["MARS", "NAS"]);
    assert_eq!(queues["bench"].buses, ["colima"]);
    assert_eq!(queues["bench"].requires, ["bench"]);
    assert!(queues["bench"].lend_to.is_empty());
    assert_eq!(queues["bench"].max_running, 0);
    assert_eq!(queues["bench"].max_running_per_bus, 0);
}

#[test]
fn a_config_with_one_queues_table_derives_nothing_and_unnamed_buses_fall_into_default() {
    let queues = with("[queues.e2e]\nbuses = [\"MARS\"]\n").unwrap().queues();
    assert_eq!(queues.keys().collect::<Vec<_>>(), ["default", "e2e"]);
    assert_eq!(queues["e2e"].buses, ["MARS"]);
    assert_eq!(queues["default"].buses, ["NAS", "colima"]);
}

#[test]
fn a_bus_may_be_in_several_queues_and_labels_pick_the_buses_that_carry_them() {
    let queues = with("[queues.a]\nbuses = [\"MARS\"]\n[queues.b]\nlabels = [\"fast\"]\n")
        .unwrap()
        .queues();
    assert_eq!(queues["a"].buses, ["MARS"]);
    assert_eq!(queues["b"].buses, ["MARS", "NAS"]);
}

#[test]
fn the_defaults_are_the_ones_the_design_names() {
    let queues = with("[queues.a]\nbuses = [\"MARS\"]\n").unwrap().queues();
    let a = &queues["a"];
    assert_eq!(a.priority, 50);
    assert_eq!((a.reclaim_grace_seconds, a.settle_seconds), (120, 30));
    assert_eq!((a.max_running, a.max_unfinished), (0, 0));
    assert!(a.submitters.is_empty() && a.lend_to.is_empty());
}

#[test]
fn a_bad_queue_name_is_refused() {
    refused(
        "[queues.\"Bad Name\"]\nbuses = [\"MARS\"]\n",
        "queues.Bad Name",
    );
}

#[test]
fn a_bus_that_is_not_in_the_fleet_is_refused() {
    refused("[queues.a]\nbuses = [\"ghost\"]\n", "queues.a.buses");
}

#[test]
fn a_queue_with_no_bus_is_refused() {
    refused("[queues.a]\npriority = 10\n", "queues.a.buses");
}

#[test]
fn tables_that_name_every_bus_leave_no_default_and_are_refused() {
    refused(
        "[queues.a]\nbuses = [\"MARS\", \"NAS\", \"colima\"]\n",
        "queues.default.buses",
    );
}

#[test]
fn an_explicit_default_with_every_bus_taken_by_another_queue_is_refused() {
    refused(
        "[queues.default]\npriority = 10\n[queues.a]\nbuses = [\"MARS\", \"NAS\", \"colima\"]\n",
        "queues.default.buses",
    );
}

#[test]
fn an_explicit_default_that_keeps_a_bus_is_accepted() {
    let queues =
        with("[queues.default]\nbuses = [\"MARS\"]\n[queues.a]\nbuses = [\"NAS\", \"colima\"]\n")
            .unwrap()
            .queues();
    assert_eq!(queues["default"].buses, ["MARS"]);
}

#[test]
fn lend_to_a_missing_queue_is_refused() {
    refused(
        "[queues.a]\nbuses = [\"MARS\"]\nlend_to = [\"nowhere\"]\n",
        "queues.a.lend_to",
    );
}

#[test]
fn lend_to_itself_is_refused() {
    refused(
        "[queues.a]\nbuses = [\"MARS\"]\nlend_to = [\"a\"]\n",
        "queues.a.lend_to",
    );
}

#[test]
fn requires_not_carried_by_every_bus_of_the_queue_is_refused() {
    refused(
        "[queues.a]\nbuses = [\"colima\", \"MARS\"]\nrequires = [\"bench\"]\n",
        "queues.a.requires",
    );
}

#[test]
fn two_queues_claiming_the_same_requires_set_are_refused() {
    refused(
        "[queues.a]\nbuses = [\"colima\"]\nrequires = [\"bench\"]\n[queues.b]\nbuses = [\"colima\"]\nrequires = [\"bench\"]\n",
        "queues.b.requires",
    );
}

#[test]
fn max_cpu_above_the_fleet_limit_is_refused() {
    refused(
        "[queues.a]\nbuses = [\"MARS\"]\nmax_cpu = \"64\"\n",
        "queues.a.max_cpu",
    );
}

#[test]
fn max_memory_above_the_fleet_limit_is_refused() {
    refused(
        "[queues.a]\nbuses = [\"MARS\"]\nmax_memory = \"1TiB\"\n",
        "queues.a.max_memory",
    );
}

#[test]
fn a_priority_above_100_is_refused() {
    refused(
        "[queues.a]\nbuses = [\"MARS\"]\npriority = 101\n",
        "queues.a.priority",
    );
}

#[test]
fn a_profile_naming_a_missing_queue_is_refused() {
    refused(
        "[queues.a]\nbuses = [\"MARS\"]\n[profiles.pw]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 60\nqueue = \"nowhere\"\n",
        "profiles.pw.queue",
    );
}

#[test]
fn a_profile_may_name_a_derived_queue_and_a_listed_queue() {
    let profile =
        "[profiles.pw]\ncpu = \"1\"\nmemory = \"1GiB\"\nexecution_timeout_seconds = 60\nqueue = ";
    let c = with(&format!("{profile}\"bench\"\n")).unwrap();
    assert_eq!(c.profiles["pw"].queue.as_deref(), Some("bench"));
    with(&format!(
        "[queues.e2e]\nbuses = [\"MARS\"]\n{profile}\"e2e\"\n"
    ))
    .unwrap();
}

#[test]
fn every_queues_key_reloads_live() {
    let before = with("[queues.a]\nbuses = [\"MARS\"]\n").unwrap();
    let next =
        with("[queues.a]\nbuses = [\"MARS\", \"NAS\"]\npriority = 80\nmax_running = 3\n").unwrap();
    let reloaded = before.reloaded(next);
    assert_eq!(reloaded.config.queues["a"].priority, 80);
    assert!(
        reloaded.restart_needed.is_empty(),
        "{:?}",
        reloaded.restart_needed
    );
    assert!(
        reloaded.changed.iter().any(|k| k == "queues.a.priority"),
        "{:?}",
        reloaded.changed
    );
}

#[test]
fn a_reload_that_removes_a_queue_with_unfinished_passengers_is_refused_with_their_count() {
    let before = with("[queues.a]\nbuses = [\"MARS\"]\n[queues.b]\nbuses = [\"NAS\"]\n").unwrap();
    let next = with("[queues.b]\nbuses = [\"NAS\"]\n").unwrap();
    let unfinished = BTreeMap::from([("a".to_string(), 7u64), ("b".to_string(), 2u64)]);
    let e = before
        .refuse_queue_removal(&next, &unfinished)
        .unwrap_err()
        .message;
    assert!(e.contains("queues.a") && e.contains('7'), "{e}");
}

#[test]
fn a_reload_that_removes_an_empty_queue_or_keeps_a_busy_one_goes_through() {
    let before = with("[queues.a]\nbuses = [\"MARS\"]\n[queues.b]\nbuses = [\"NAS\"]\n").unwrap();
    let next = with("[queues.b]\nbuses = [\"NAS\"]\n").unwrap();
    let unfinished = BTreeMap::from([("b".to_string(), 2u64)]);
    before.refuse_queue_removal(&next, &unfinished).unwrap();
}
