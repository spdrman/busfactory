#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::{BusLoad, LoadReport};
use busfactory_depot_core::clock::{Clock, FakeClock};
use busfactory_depot_core::config::DeriveReserve;
use busfactory_depot_core::report::Termination;
use busfactory_depot_core::{PassengerRequest, PassengerState, TicketId};
use rig::{operator, request, rig_with, Rig, GIB};

const MIB: u64 = 1 << 20;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;

fn big(key: &str, command: &str, reserve_gib: Option<u64>) -> PassengerRequest {
    let mut wanted = request(key, &[]);
    wanted.argv = vec!["cargo".into(), "test".into()];
    wanted.class = Some(command.into());
    wanted.resources.nano_cpus = 2_000_000_000;
    wanted.resources.memory_bytes = 8 * GIB;
    wanted.reserve_memory_bytes = reserve_gib.map(|g| g * GIB);
    wanted
}

async fn fleet() -> Rig {
    rig_with(|config, _| config.fleet.max_memory_overcommit = 8.0).await
}

fn submit(rig: &Rig, wanted: &PassengerRequest) -> TicketId {
    rig.coordinator
        .submit(&operator(), wanted)
        .unwrap()
        .ticket_id
}

fn reason(rig: &Rig, passenger: TicketId) -> String {
    rig.status(passenger).reason.unwrap_or_default()
}

async fn killed(rig: &Rig, key: &str, command: &str) {
    let a = rig.start(big(key, command, Some(1))).await;
    let mut report = a.exited(rig, 137);
    report.oom_killed = true;
    report.peak_memory_bytes = Some(8 * GIB);
    rig.report(&a, &report).await;
    rig.finish(&a, 137).await;
}

fn go(clock: &FakeClock, at: u64) {
    clock.advance(at - clock.now_ms());
}

fn backoffs(rig: &Rig) -> Vec<busfactory_depot::audit::Entry> {
    rig.coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "reserve_backoff")
        .collect()
}

#[tokio::test]
async fn issue_739_a_bus_without_headroom_holds_the_overcommitted_passenger() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 4 * GIB);
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    assert!(
        reason(&rig, passenger).contains("headroom"),
        "{}",
        reason(&rig, passenger)
    );
}

#[tokio::test]
async fn issue_739_the_held_passenger_goes_out_once_the_bus_has_headroom() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 4 * GIB);
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    rig.coordinator.report_memory_available("w1", 8 * GIB);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn issue_739_the_gaps_of_overcommitted_passengers_already_there_count_against_the_headroom() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 10 * GIB);
    let first = submit(&rig, &big("a", "test", Some(1)));
    let second = submit(&rig, &big("b", "test", Some(1)));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(first), PassengerState::Running);
    assert_eq!(rig.state(second), PassengerState::Queued);
    assert!(
        reason(&rig, second).contains("headroom"),
        "{}",
        reason(&rig, second)
    );
    let a = rig.trip(first);
    rig.finish(&a, 0).await;
    rig.coordinator.report_memory_available("w1", 10 * GIB);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(second), PassengerState::Running);
}

#[tokio::test]
async fn issue_739_a_bus_that_sends_no_memory_reading_holds_the_overcommitted_passenger_and_says_so(
) {
    let rig = fleet().await;
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    assert!(
        reason(&rig, passenger).contains("memory reading"),
        "{}",
        reason(&rig, passenger)
    );
}

#[tokio::test]
async fn issue_739_a_passenger_that_reserves_its_whole_limit_needs_no_headroom() {
    let rig = fleet().await;
    let passenger = submit(&rig, &big("a", "test", None));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn issue_739_the_probe_report_carries_the_available_memory_to_the_coordinator() {
    let rig = fleet().await;
    let report = LoadReport {
        load: BusLoad::default(),
        mem_available_bytes: Some(10 * GIB),
        disk_free_bytes: None,
        disk_total_bytes: None,
        host_disk_free_bytes: None,
        host_disk_total_bytes: None,
        gpu: None,
        hardware: None,
        io_top: None,
        disk_rates: Vec::new(),
    };
    rig.client().send_report("w1", &report).await.unwrap();
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn issue_739_an_oom_kill_of_an_overcommitted_passenger_backs_off_and_is_audited() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    let entries = backoffs(&rig);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        entries[0].detail.to_string().contains("oom"),
        "{:?}",
        entries[0]
    );
}

#[tokio::test]
async fn issue_739_the_class_goes_back_to_its_full_limit_for_a_day() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    let held = submit(&rig, &big("b", "test", Some(1)));
    assert_eq!(rig.status(held).request.reserve_memory_bytes, None);
    rig.clock.advance(DAY_MS - 1_000);
    let still = submit(&rig, &big("c", "test", Some(1)));
    assert_eq!(rig.status(still).request.reserve_memory_bytes, None);
    rig.clock.advance(2_000);
    let after = submit(&rig, &big("d", "test", Some(1)));
    assert_eq!(rig.status(after).request.reserve_memory_bytes, Some(GIB));
}

#[tokio::test]
async fn issue_739_another_class_keeps_its_reserve() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    let other = submit(&rig, &big("b", "clippy", Some(1)));
    assert_eq!(rig.status(other).request.reserve_memory_bytes, Some(GIB));
}

#[tokio::test]
async fn issue_739_the_bus_takes_no_overcommit_for_an_hour() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    let other = submit(&rig, &big("b", "clippy", Some(1)));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(other), PassengerState::Queued);
    assert!(
        reason(&rig, other).contains("no overcommit"),
        "{}",
        reason(&rig, other)
    );
    rig.clock.advance(HOUR_MS + 1_000);
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(other), PassengerState::Running);
    assert_eq!(rig.status(other).request.reserve_memory_bytes, Some(GIB));
}

#[tokio::test]
async fn issue_739_a_passenger_that_reserves_its_whole_limit_still_runs_on_a_bus_that_is_backing_off(
) {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    let whole = submit(&rig, &big("b", "clippy", None));
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(whole), PassengerState::Running);
}

#[tokio::test]
async fn issue_739_a_queued_passenger_of_the_class_loses_its_reserve_when_the_class_backs_off() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 8 * GIB);
    let a = rig.start(big("a", "test", Some(1))).await;
    let waiting = submit(&rig, &big("b", "test", Some(1)));
    rig.tick().await;
    assert_eq!(rig.state(waiting), PassengerState::Queued);
    let mut report = a.exited(&rig, 137);
    report.oom_killed = true;
    rig.report(&a, &report).await;
    rig.finish(&a, 137).await;
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.status(waiting).request.reserve_memory_bytes, None);
    assert_eq!(rig.state(waiting), PassengerState::Running);
}

#[tokio::test]
async fn issue_739_a_stall_past_the_starved_percent_backs_off_too() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    let a = rig.start(big("a", "test", Some(1))).await;
    let mut report = a.exited(&rig, 1);
    report.memory_stall_percent = Some(60);
    rig.report(&a, &report).await;
    rig.finish(&a, 1).await;
    let entries = backoffs(&rig);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        entries[0].detail.to_string().contains("stall"),
        "{:?}",
        entries[0]
    );
}

#[tokio::test]
async fn issue_739_a_starved_termination_backs_off_too() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    let a = rig.start(big("a", "test", Some(1))).await;
    let mut report = a.exited(&rig, 137);
    report.termination = Termination::MemoryStarved;
    rig.report(&a, &report).await;
    rig.finish(&a, 137).await;
    assert_eq!(backoffs(&rig).len(), 1);
}

#[tokio::test]
async fn issue_739_a_calm_run_a_small_stall_or_a_plain_failure_back_off_nothing() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    let a = rig.start(big("a", "test", Some(1))).await;
    let mut report = a.exited(&rig, 1);
    report.memory_stall_percent = Some(10);
    rig.report(&a, &report).await;
    rig.finish(&a, 1).await;
    let b = rig.start(big("b", "test", Some(1))).await;
    rig.report(&b, &b.exited(&rig, 0)).await;
    rig.finish(&b, 0).await;
    assert!(backoffs(&rig).is_empty());
}

#[tokio::test]
async fn issue_739_an_oom_kill_of_a_passenger_with_no_overcommit_backs_off_nothing() {
    let rig = fleet().await;
    let a = rig.start(big("a", "test", None)).await;
    let mut report = a.exited(&rig, 137);
    report.oom_killed = true;
    rig.report(&a, &report).await;
    rig.finish(&a, 137).await;
    assert!(backoffs(&rig).is_empty());
}

#[tokio::test]
async fn issue_739_repeating_a_submit_after_the_class_backed_off_is_not_a_conflict() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    let wanted = big("again", "test", Some(1));
    let first = rig.coordinator.submit(&operator(), &wanted).unwrap();
    let second = rig.coordinator.submit(&operator(), &wanted).unwrap();
    assert!(second.deduplicated);
    assert_eq!(second.ticket_id, first.ticket_id);
}

async fn sampled(rig: &Rig, runs: u32) {
    for i in 0..runs {
        let mut wanted = request(&format!("s{i}"), &[]);
        wanted.profile = Some("p".into());
        let a = rig.start(wanted).await;
        let mut report = a.exited(rig, 0);
        report.peak_memory_bytes = Some(400 * MIB);
        rig.report(&a, &report).await;
        rig.finish(&a, 0).await;
    }
}

async fn next_reserve(rig: &Rig) -> Option<u64> {
    let mut wanted = request("next", &[]);
    wanted.profile = Some("p".into());
    let passenger = rig
        .coordinator
        .submit(&operator(), &wanted)
        .unwrap()
        .ticket_id;
    rig.status(passenger).request.reserve_memory_bytes
}

#[tokio::test]
async fn issue_739_the_default_suggest_changes_no_seat_reservation() {
    let rig = rig_with(|config, _| config.fleet.max_memory_overcommit = 4.0).await;
    sampled(&rig, 10).await;
    assert_eq!(
        rig.coordinator.config().fleet.derive_reserve,
        DeriveReserve::Suggest
    );
    assert_eq!(next_reserve(&rig).await, None);
}

#[tokio::test]
async fn issue_739_apply_with_an_overcommit_above_one_derives_the_reserve() {
    let rig = rig_with(|config, _| {
        config.fleet.max_memory_overcommit = 4.0;
        config.fleet.derive_reserve = DeriveReserve::Apply;
    })
    .await;
    sampled(&rig, 10).await;
    assert_eq!(next_reserve(&rig).await, Some(500 * MIB));
}

#[tokio::test]
async fn issue_739_apply_without_an_overcommit_changes_nothing() {
    let rig = rig_with(|config, _| config.fleet.derive_reserve = DeriveReserve::Apply).await;
    sampled(&rig, 10).await;
    assert_eq!(next_reserve(&rig).await, None);
}

#[tokio::test]
async fn issue_739_a_derived_reserve_is_not_applied_to_a_class_that_is_backing_off() {
    let rig = rig_with(|config, _| {
        config.fleet.max_memory_overcommit = 8.0;
        config.fleet.derive_reserve = DeriveReserve::Apply;
    })
    .await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    sampled(&rig, 10).await;
    let mut wanted = request("big", &[]);
    wanted.profile = Some("p".into());
    wanted.resources.memory_bytes = 8 * GIB;
    wanted.reserve_memory_bytes = Some(GIB);
    let a = rig.start(wanted).await;
    let mut report = a.exited(&rig, 137);
    report.oom_killed = true;
    rig.report(&a, &report).await;
    rig.finish(&a, 137).await;
    assert_eq!(backoffs(&rig).len(), 1);
    assert_eq!(next_reserve(&rig).await, None);
}

#[tokio::test]
async fn issue_739_a_restart_keeps_the_back_off_and_counts_it_from_the_trip() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    let tripped = rig.clock.now_ms();
    rig.clock.advance(HOUR_MS / 2);
    let rig::Rig {
        dir,
        clock,
        backend,
        coordinator,
        stop,
        ..
    } = rig;
    let config = (*coordinator.config()).clone();
    stop.notify_one();
    drop(coordinator);
    let mut reopened = None;
    for _ in 0..100 {
        match Coordinator::open(config.clone(), None, backend.clone(), clock.clone()) {
            Ok(opened) => {
                reopened = Some(opened);
                break;
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
    let coordinator =
        reopened.expect("the state directory is free after the first coordinator is dropped");
    let tick = || async {
        coordinator.report_memory_available("w1", 16 * GIB);
        coordinator.reconcile().await.unwrap();
        coordinator.reconcile().await.unwrap();
    };

    let same_class = coordinator
        .submit(&operator(), &big("again", "test", Some(1)))
        .unwrap()
        .ticket_id;
    let status = |passenger| coordinator.status(&operator(), passenger).unwrap();
    assert_eq!(status(same_class).request.reserve_memory_bytes, None);
    let mut small = big("other", "clippy", Some(1));
    small.resources.memory_bytes = 4 * GIB;
    let other = coordinator.submit(&operator(), &small).unwrap().ticket_id;
    tick().await;
    assert_eq!(status(other).state, PassengerState::Queued);
    assert!(status(other)
        .reason
        .unwrap_or_default()
        .contains("no overcommit"));

    go(&clock, tripped + HOUR_MS - 1_000);
    tick().await;
    assert_eq!(status(other).state, PassengerState::Running);
    assert_eq!(status(other).request.reserve_memory_bytes, None);
    let next = coordinator
        .submit(&operator(), &big("next", "clippy", Some(1)))
        .unwrap()
        .ticket_id;
    tick().await;
    assert_eq!(status(next).state, PassengerState::Queued);
    go(&clock, tripped + HOUR_MS + 1_000);
    tick().await;
    assert_eq!(status(next).state, PassengerState::Running);
    assert_eq!(status(next).request.reserve_memory_bytes, Some(GIB));

    go(&clock, tripped + DAY_MS - HOUR_MS);
    tick().await;
    let entries = coordinator.audit_since(0).unwrap();
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.kind == "reserve_backoff")
            .count(),
        1
    );
    go(&clock, tripped + DAY_MS - 1_000);
    let still = coordinator
        .submit(&operator(), &big("late", "test", Some(1)))
        .unwrap()
        .ticket_id;
    assert_eq!(status(still).request.reserve_memory_bytes, None);
    go(&clock, tripped + DAY_MS + 1_000);
    let after = coordinator
        .submit(&operator(), &big("later", "test", Some(1)))
        .unwrap()
        .ticket_id;
    assert_eq!(status(after).request.reserve_memory_bytes, Some(GIB));
    drop(dir);
}

async fn pass_with(rig: &Rig, available: Option<u64>) {
    if let Some(bytes) = available {
        rig.coordinator.report_memory_available("w1", bytes);
    }
    rig.tick().await;
    rig.tick().await;
}

#[tokio::test]
async fn issue_739_a_passenger_the_headroom_never_lets_in_goes_out_at_its_full_limit() {
    let rig = fleet().await;
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    pass_with(&rig, Some(4 * GIB)).await;
    rig.clock.advance(9 * MINUTE_MS);
    pass_with(&rig, Some(4 * GIB)).await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    rig.clock.advance(2 * MINUTE_MS);
    pass_with(&rig, Some(4 * GIB)).await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
    assert_eq!(rig.status(passenger).request.reserve_memory_bytes, None);
    let spec = rig.trip(passenger).spec;
    assert_eq!(spec.reserve_memory_bytes, None);
    let again = rig
        .coordinator
        .submit(&operator(), &big("a", "test", Some(1)))
        .unwrap();
    assert!(again.deduplicated);
}

#[tokio::test]
async fn issue_739_a_bus_that_never_reports_memory_does_not_hold_a_passenger_for_good() {
    let rig = fleet().await;
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    pass_with(&rig, None).await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    rig.clock.advance(11 * MINUTE_MS);
    pass_with(&rig, None).await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
    assert_eq!(rig.status(passenger).request.reserve_memory_bytes, None);
}

#[tokio::test]
async fn issue_739_a_long_wait_for_room_does_not_cost_a_passenger_its_reserve() {
    let rig = fleet().await;
    let mut wide = big("wide", "other", None);
    wide.resources.nano_cpus = 8_000_000_000;
    wide.execution_timeout_seconds = 7_200;
    let wide = rig.start(wide).await;
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    pass_with(&rig, Some(16 * GIB)).await;
    rig.clock.advance(30 * MINUTE_MS);
    pass_with(&rig, Some(16 * GIB)).await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    rig.finish(&wide, 0).await;
    pass_with(&rig, Some(16 * GIB)).await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
    assert_eq!(
        rig.status(passenger).request.reserve_memory_bytes,
        Some(GIB)
    );
}

#[tokio::test]
async fn issue_739_later_passengers_leave_room_for_the_full_limit_of_a_passenger_held_too_long() {
    let rig = fleet().await;
    let mut first = big("first", "other", None);
    first.resources.memory_bytes = 12 * GIB;
    first.execution_timeout_seconds = 3_600;
    rig.start(first).await;
    let mut held = big("held", "test", Some(2));
    held.resources.memory_bytes = 14 * GIB;
    let held = submit(&rig, &held);
    pass_with(&rig, Some(4 * GIB)).await;
    rig.clock.advance(11 * MINUTE_MS);
    let mut later = big("later", "small", None);
    later.resources.memory_bytes = 3 * GIB;
    later.execution_timeout_seconds = 14_400;
    let later = submit(&rig, &later);
    pass_with(&rig, Some(4 * GIB)).await;
    assert_eq!(rig.state(held), PassengerState::Queued);
    assert_eq!(rig.state(later), PassengerState::Queued);
}

#[tokio::test]
async fn issue_739_the_wait_reason_stays_put_while_the_reading_moves() {
    let rig = fleet().await;
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    pass_with(&rig, Some(4 * GIB)).await;
    let said = reason(&rig, passenger);
    rig.clock.advance(20_000);
    pass_with(&rig, Some(3 * GIB)).await;
    assert_eq!(reason(&rig, passenger), said);
}

#[tokio::test]
async fn issue_739_the_back_off_reason_names_a_fixed_time() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    killed(&rig, "a", "test").await;
    let passenger = submit(&rig, &big("b", "clippy", Some(1)));
    pass_with(&rig, Some(16 * GIB)).await;
    let said = reason(&rig, passenger);
    assert!(said.contains("no overcommit until "), "{said}");
    rig.clock.advance(5 * MINUTE_MS);
    pass_with(&rig, Some(16 * GIB)).await;
    assert_eq!(reason(&rig, passenger), said);
}

#[tokio::test]
async fn issue_739_a_reading_older_than_a_minute_holds_the_passenger() {
    let rig = fleet().await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    rig.clock.advance(61_000);
    let passenger = submit(&rig, &big("a", "test", Some(1)));
    pass_with(&rig, None).await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    assert!(
        reason(&rig, passenger).contains("memory reading"),
        "{}",
        reason(&rig, passenger)
    );
}
