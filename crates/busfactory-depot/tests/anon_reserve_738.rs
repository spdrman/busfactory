#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::{PassengerRequest, PassengerState, TicketId};
use rig::{operator, request, rig_with, Rig, GIB};

const MIB: u64 = 1 << 20;

fn shell(key: &str, script: &str, class: Option<&str>, profile: Option<&str>) -> PassengerRequest {
    let mut wanted = request(key, &[]);
    wanted.argv = vec!["bash".into(), "-c".into(), script.into()];
    wanted.class = class.map(Into::into);
    wanted.profile = profile.map(Into::into);
    wanted
}

async fn finished(rig: &Rig, wanted: PassengerRequest, cache: u64, anon: Option<u64>) -> TicketId {
    let a = rig.start(wanted).await;
    let mut report = a.exited(rig, 0);
    report.peak_memory_bytes = Some(cache);
    report.peak_anon_bytes = anon;
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
    assert_eq!(rig.status(a.passenger).state, PassengerState::Succeeded);
    a.passenger
}

async fn fleet() -> Rig {
    rig_with(|config, _| {
        config.fleet.max_memory_overcommit = 4.0;
        config.fleet.derive_reserve = busfactory_depot_core::config::DeriveReserve::Apply;
    })
    .await
}

fn reserve_of(rig: &Rig, wanted: &PassengerRequest) -> Option<u64> {
    let submitted = rig.coordinator.submit(&operator(), wanted).unwrap();
    rig.status(submitted.ticket_id).request.reserve_memory_bytes
}

#[tokio::test]
async fn the_anon_peak_is_kept_on_the_trip_and_in_the_list_738() {
    let rig = fleet().await;
    let passenger = finished(&rig, shell("a", "x", None, None), GIB, Some(300 * MIB)).await;
    assert_eq!(rig.status(passenger).trip.peak_anon_bytes, Some(300 * MIB));
    assert_eq!(rig.status(passenger).trip.peak_memory_bytes, Some(GIB));
    let listed = rig
        .coordinator
        .list(&operator(), &Default::default())
        .unwrap();
    assert_eq!(listed.passengers[0].trip.peak_anon_bytes, Some(300 * MIB));
}

#[tokio::test]
async fn a_passenger_without_an_anon_peak_has_none_738() {
    let rig = fleet().await;
    let passenger = finished(&rig, shell("a", "x", None, None), GIB, None).await;
    assert_eq!(rig.status(passenger).trip.peak_anon_bytes, None);
}

#[tokio::test]
async fn the_reserve_follows_the_anon_peak_not_the_page_cache_peak_738() {
    let rig = fleet().await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("s{i}"), "x", None, Some("p")),
            GIB,
            Some(400 * MIB),
        )
        .await;
    }
    let next = shell("next", "x", None, Some("p"));
    assert_eq!(reserve_of(&rig, &next), Some(500 * MIB));
}

#[tokio::test]
async fn runs_that_report_no_anon_peak_still_count_by_their_peak_738() {
    let rig = fleet().await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("s{i}"), "x", None, Some("p")),
            400 * MIB,
            None,
        )
        .await;
    }
    let next = shell("next", "x", None, Some("p"));
    assert_eq!(reserve_of(&rig, &next), Some(500 * MIB));
}

#[tokio::test]
async fn a_passenger_without_a_profile_gets_a_derived_reserve_too_738() {
    let rig = fleet().await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("s{i}"), "x", None, None),
            GIB,
            Some(400 * MIB),
        )
        .await;
    }
    let next = shell("next", "y", None, None);
    assert_eq!(reserve_of(&rig, &next), Some(500 * MIB));
}

#[tokio::test]
async fn a_passenger_without_a_profile_is_not_derived_before_ten_runs_738() {
    let rig = fleet().await;
    for i in 0..9 {
        finished(
            &rig,
            shell(&format!("s{i}"), "x", None, None),
            GIB,
            Some(400 * MIB),
        )
        .await;
    }
    assert_eq!(reserve_of(&rig, &shell("next", "x", None, None)), None);
}

#[tokio::test]
async fn a_fleet_that_does_not_overcommit_still_reserves_the_limit_738() {
    let rig = rig_with(|_, _| {}).await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("s{i}"), "x", None, None),
            GIB,
            Some(400 * MIB),
        )
        .await;
    }
    assert_eq!(reserve_of(&rig, &shell("next", "x", None, None)), None);
}

#[tokio::test]
async fn passengers_asking_for_other_resources_are_not_alike_738() {
    let rig = fleet().await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("s{i}"), "x", None, None),
            GIB,
            Some(400 * MIB),
        )
        .await;
    }
    let mut bigger = shell("big", "x", None, None);
    bigger.resources.memory_bytes = 2 * GIB;
    assert_eq!(reserve_of(&rig, &bigger), None);
}

#[tokio::test]
async fn a_request_that_names_its_own_reserve_keeps_it_738() {
    let rig = fleet().await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("s{i}"), "x", None, None),
            GIB,
            Some(400 * MIB),
        )
        .await;
    }
    let mut own = shell("own", "x", None, None);
    own.reserve_memory_bytes = Some(700 * MIB);
    assert_eq!(reserve_of(&rig, &own), Some(700 * MIB));
}

#[tokio::test]
async fn a_class_keeps_bash_scripts_of_one_kind_apart_from_another_738() {
    let rig = fleet().await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("l{i}"), "lint", Some("lint"), None),
            GIB,
            Some(300 * MIB),
        )
        .await;
        finished(
            &rig,
            shell(&format!("b{i}"), "build", Some("build"), None),
            GIB,
            Some(700 * MIB),
        )
        .await;
    }
    assert_eq!(
        reserve_of(&rig, &shell("nl", "other", Some("lint"), None)),
        Some(375 * MIB)
    );
    assert_eq!(
        reserve_of(&rig, &shell("nb", "other", Some("build"), None)),
        Some(875 * MIB)
    );
}

#[tokio::test]
async fn a_class_with_too_few_runs_is_not_derived_from_another_class_738() {
    let rig = fleet().await;
    for i in 0..10 {
        finished(
            &rig,
            shell(&format!("l{i}"), "lint", Some("lint"), None),
            GIB,
            Some(300 * MIB),
        )
        .await;
    }
    assert_eq!(
        reserve_of(&rig, &shell("n", "x", Some("deploy"), None)),
        None
    );
    assert_eq!(reserve_of(&rig, &shell("m", "x", None, None)), None);
}

#[tokio::test]
async fn the_hint_counts_the_runs_of_the_same_class_738() {
    let rig = fleet().await;
    for i in 0..5 {
        finished(
            &rig,
            shell(&format!("l{i}"), "lint", Some("lint"), None),
            GIB,
            Some(300 * MIB),
        )
        .await;
    }
    let submitted = rig
        .coordinator
        .submit(&operator(), &shell("n", "x", Some("lint"), None))
        .unwrap();
    let hint = submitted.hint.unwrap();
    assert!(
        hint.contains("peaked at 300MiB over the last 5 runs"),
        "{hint}"
    );
}

#[tokio::test]
async fn an_oom_killed_run_counts_by_its_whole_peak_738() {
    let rig = fleet().await;
    for i in 0..10 {
        let a = rig.start(shell(&format!("s{i}"), "x", None, None)).await;
        let mut report = a.exited(&rig, 137);
        report.oom_killed = true;
        report.peak_memory_bytes = Some(GIB);
        report.peak_anon_bytes = Some(300 * MIB);
        rig.report(&a, &report).await;
        rig.finish(&a, 137).await;
    }
    assert_eq!(reserve_of(&rig, &shell("next", "x", None, None)), None);
}
