#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::{ErrorCode, PassengerRequest, PassengerState, TicketId};
use rig::{operator, request, rig, rig_with, Rig, GIB};

const MIB: u64 = 1 << 20;

async fn finished(rig: &Rig, mut wanted: PassengerRequest, peak: u64, cpu_usec: u64) -> TicketId {
    wanted.profile = Some("p".into());
    let a = rig.start(wanted).await;
    let mut report = a.exited(rig, 0);
    report.peak_memory_bytes = Some(peak);
    report.cpu_usec = Some(cpu_usec);
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    a.passenger
}

fn big(key: &str, cpus: u64, gib: u64, reserve_gib: Option<u64>) -> PassengerRequest {
    let mut wanted = request(key, &[]);
    wanted.resources.nano_cpus = cpus * 1_000_000_000;
    wanted.resources.memory_bytes = gib * GIB;
    wanted.reserve_memory_bytes = reserve_gib.map(|g| g * GIB);
    wanted
}

#[tokio::test]
async fn the_peak_and_cpu_time_a_runner_reports_are_kept_on_the_trip() {
    let rig = rig().await;
    let passenger = finished(&rig, request("a", &[]), 600 * MIB, 2_500_000).await;
    let trip = rig.status(passenger).trip;
    assert_eq!(trip.peak_memory_bytes, Some(600 * MIB));
    assert_eq!(trip.cpu_usec, Some(2_500_000));
    let listed = rig
        .coordinator
        .list(&operator(), &Default::default())
        .unwrap();
    assert_eq!(listed.passengers[0].trip.peak_memory_bytes, Some(600 * MIB));
}

#[tokio::test]
async fn a_passenger_without_a_report_has_no_numbers() {
    let rig = rig().await;
    let a = rig.start(request("quiet", &[])).await;
    let trip = rig.status(a.passenger).trip;
    assert_eq!((trip.peak_memory_bytes, trip.cpu_usec), (None, None));
}

#[tokio::test]
async fn a_new_passenger_is_told_how_far_under_its_seat_reservation_passengers_like_it_stayed() {
    let rig = rig().await;
    for key in ["1", "2", "3", "4", "5"] {
        finished(&rig, request(key, &[]), 600 * MIB, 1).await;
    }
    let mut wanted = request("6", &[]);
    wanted.profile = Some("p".into());
    let submitted = rig.coordinator.submit(&operator(), &wanted).unwrap();
    let expected =
        "passengers like this peaked at 600MiB over the last 5 runs, the request reserves 1GiB";
    assert_eq!(submitted.hint.as_deref(), Some(expected));
    assert_eq!(
        rig.status(submitted.ticket_id).hint.as_deref(),
        Some(expected)
    );
}

#[tokio::test]
async fn too_few_runs_give_no_hint() {
    let rig = rig().await;
    finished(&rig, request("1", &[]), 600 * MIB, 1).await;
    let mut wanted = request("2", &[]);
    wanted.profile = Some("p".into());
    let submitted = rig.coordinator.submit(&operator(), &wanted).unwrap();
    assert_eq!(submitted.hint, None);
}

#[tokio::test]
async fn another_command_does_not_share_the_hint() {
    let rig = rig().await;
    for key in ["1", "2", "3", "4", "5"] {
        finished(&rig, request(key, &[]), 600 * MIB, 1).await;
    }
    let mut other = request("other", &[]);
    other.profile = Some("p".into());
    other.argv = vec!["cargo".into(), "clippy".into()];
    let submitted = rig.coordinator.submit(&operator(), &other).unwrap();
    assert_eq!(submitted.hint, None);
}

#[tokio::test]
async fn a_reserve_below_the_limit_lets_more_passengers_share_a_bus() {
    let rig = rig_with(|config, _| config.fleet.max_memory_overcommit = 8.0).await;
    rig.coordinator.report_memory_available("w1", 64 * GIB);
    let passengers: Vec<TicketId> = ["a", "b", "c", "d"]
        .iter()
        .map(|k| {
            rig.coordinator
                .submit(&operator(), &big(k, 2, 8, Some(1)))
                .unwrap()
                .ticket_id
        })
        .collect();
    rig.tick().await;
    rig.tick().await;
    for passenger in &passengers {
        assert_eq!(rig.state(*passenger), PassengerState::Running);
    }
    let spec = rig.trip(passengers[0]).spec;
    assert_eq!(spec.reserve_memory_bytes, Some(GIB));
    assert_eq!(spec.resources.memory_bytes, 8 * GIB);
}

#[tokio::test]
async fn without_a_reserve_the_same_passengers_wait_for_memory() {
    let rig = rig().await;
    let passengers: Vec<TicketId> = ["a", "b", "c", "d"]
        .iter()
        .map(|k| {
            rig.coordinator
                .submit(&operator(), &big(k, 2, 8, None))
                .unwrap()
                .ticket_id
        })
        .collect();
    rig.tick().await;
    rig.tick().await;
    let running = passengers
        .iter()
        .filter(|j| rig.state(**j) == PassengerState::Running)
        .count();
    assert_eq!(running, 2);
}

#[tokio::test]
async fn a_reserve_deeper_than_the_fleet_allows_is_refused_on_submit() {
    let rig = rig_with(|config, _| config.fleet.max_memory_overcommit = 1.5).await;
    let error = rig
        .coordinator
        .submit(&operator(), &big("deep", 2, 8, Some(1)))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidResourceRequest);
    assert!(error.message.contains("overcommit"), "{}", error.message);
}

#[tokio::test]
async fn a_reserve_above_the_limit_is_refused_on_submit() {
    let rig = rig_with(|config, _| config.fleet.max_memory_overcommit = 8.0).await;
    let error = rig
        .coordinator
        .submit(&operator(), &big("above", 2, 2, Some(3)))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidResourceRequest);
}

#[tokio::test]
async fn enough_samples_make_the_seat_reservation_the_p95_plus_a_margin() {
    let rig = rig_with(|config, _| {
        config.fleet.max_memory_overcommit = 4.0;
        config.fleet.derive_reserve = busfactory_depot_core::config::DeriveReserve::Apply;
    })
    .await;
    for i in 0..10 {
        finished(&rig, request(&format!("s{i}"), &[]), 400 * MIB, 1).await;
    }
    let mut wanted = request("next", &[]);
    wanted.profile = Some("p".into());
    let submitted = rig.coordinator.submit(&operator(), &wanted).unwrap();
    let status = rig.status(submitted.ticket_id);
    assert_eq!(status.request.reserve_memory_bytes, Some(500 * MIB));
    assert_eq!(status.request.resources.memory_bytes, GIB);
}

#[tokio::test]
async fn a_fleet_that_does_not_overcommit_keeps_reserving_the_whole_limit() {
    let rig = rig().await;
    for i in 0..10 {
        finished(&rig, request(&format!("s{i}"), &[]), 400 * MIB, 1).await;
    }
    let mut wanted = request("next", &[]);
    wanted.profile = Some("p".into());
    let submitted = rig.coordinator.submit(&operator(), &wanted).unwrap();
    assert_eq!(
        rig.status(submitted.ticket_id).request.reserve_memory_bytes,
        None
    );
}
