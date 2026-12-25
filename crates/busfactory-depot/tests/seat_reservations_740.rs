#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::auth::Principal;
use busfactory_depot::cli;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::report::FinalReport;
use busfactory_depot_core::{ErrorCode, PassengerRequest, PassengerState, TicketId};
use rig::{operator, request, rig, rig_with, Rig, GIB};
use rusqlite::Connection;

const MIB: u64 = 1 << 20;
const DAY_MS: u64 = 86_400_000;

fn wanted(key: &str, profile: Option<&str>, command: &str) -> PassengerRequest {
    let mut wanted = request(key, &[]);
    wanted.profile = profile.map(Into::into);
    wanted.argv = command.split(' ').map(Into::into).collect();
    wanted
}

fn record_anon_peak(rig: &Rig, passenger: TicketId, anon: u64) {
    let journal = rig
        .coordinator
        .config()
        .server
        .state_dir
        .join("journal.sqlite");
    let db = Connection::open(journal).unwrap();
    let changed = db
        .execute(
            "UPDATE trips SET report = json_set(report, '$.peak_anon_bytes', ?1) WHERE ticket_id = ?2",
            rusqlite::params![anon as i64, passenger.to_string()],
        )
        .unwrap();
    assert_eq!(changed, 1);
}

async fn done(
    rig: &Rig,
    wanted: PassengerRequest,
    anon: u64,
    cpu_usec: u64,
    run_ms: u64,
) -> TicketId {
    let a = rig.start(wanted).await;
    rig.clock.advance(run_ms);
    let mut report = a.exited(rig, 0);
    report.peak_memory_bytes = Some(GIB);
    report.cpu_usec = Some(cpu_usec);
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    record_anon_peak(rig, a.passenger, anon);
    a.passenger
}

async fn ten_test_passengers(rig: &Rig) {
    for i in 1..=10u64 {
        done(
            rig,
            wanted(&format!("t{i}"), Some("build"), "cargo test"),
            i * 50 * MIB,
            5_000_000,
            10_000,
        )
        .await;
    }
}

#[tokio::test]
async fn a_class_gets_n_reserved_memory_anonymous_peaks_cpu_and_a_suggestion_740() {
    let rig = rig().await;
    ten_test_passengers(&rig).await;
    let report = rig.coordinator.seat_reservations(&operator(), 7).unwrap();
    assert_eq!((report.days, report.passengers), (7, 10));
    assert_eq!(report.classes.len(), 1, "{:?}", report.classes);
    let class = &report.classes[0];
    assert_eq!(
        (
            class.profile.as_deref(),
            class.image.as_str(),
            class.command.as_str()
        ),
        (Some("build"), "rust", "cargo test")
    );
    assert_eq!((class.n, class.reserved_memory_bytes), (10, GIB));
    let peaks = class.peak_anon_bytes.unwrap();
    assert_eq!(
        (peaks.p50, peaks.p95, peaks.max),
        (250 * MIB, 500 * MIB, 500 * MIB)
    );
    let cpu = class.cpu_millicores.unwrap();
    assert_eq!((cpu.p50, cpu.p95), (500, 500));
    assert_eq!(class.suggested_reserve_memory_bytes, Some(625 * MIB));
}

#[tokio::test]
async fn classes_that_differ_in_profile_or_command_stay_apart_740() {
    let rig = rig().await;
    for i in 0..3u64 {
        done(
            &rig,
            wanted(&format!("a{i}"), Some("build"), "cargo test"),
            100 * MIB,
            1,
            1000,
        )
        .await;
        done(
            &rig,
            wanted(&format!("b{i}"), Some("build"), "cargo clippy"),
            200 * MIB,
            1,
            1000,
        )
        .await;
        done(
            &rig,
            wanted(&format!("c{i}"), None, "cargo test"),
            300 * MIB,
            1,
            1000,
        )
        .await;
    }
    let report = rig.coordinator.seat_reservations(&operator(), 7).unwrap();
    assert_eq!(report.classes.len(), 3, "{:?}", report.classes);
    assert!(report.classes.iter().all(|c| c.n == 3));
}

#[tokio::test]
async fn a_passenger_that_reported_no_anonymous_peak_still_counts_740() {
    let rig = rig().await;
    let a = rig.start(wanted("x", Some("build"), "cargo test")).await;
    let report = a.exited(&rig, 0);
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
    let report = rig.coordinator.seat_reservations(&operator(), 7).unwrap();
    assert_eq!(report.classes.len(), 1);
    assert_eq!(report.classes[0].n, 1);
    assert_eq!(report.classes[0].peak_anon_bytes, None);
    assert_eq!(report.classes[0].suggested_reserve_memory_bytes, None);
}

async fn ended(rig: &Rig, who: &Principal, key: &str, change: impl FnOnce(&mut FinalReport)) {
    let passenger = rig
        .coordinator
        .submit(who, &wanted(key, Some("build"), "cargo test"))
        .unwrap()
        .ticket_id;
    rig.tick().await;
    rig.tick().await;
    let a = rig.trip(passenger);
    let mut report = a.exited(rig, 0);
    change(&mut report);
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
}

#[tokio::test]
async fn a_run_too_short_to_sample_counts_by_its_memory_peak_740() {
    let rig = rig().await;
    for i in 0..10 {
        ended(&rig, &operator(), &format!("s{i}"), |r| {
            r.peak_memory_bytes = Some(200 * MIB)
        })
        .await;
    }
    let class = &rig
        .coordinator
        .seat_reservations(&operator(), 7)
        .unwrap()
        .classes[0];
    assert_eq!(class.peak_anon_bytes.map(|p| p.max), Some(200 * MIB));
    assert_eq!(class.suggested_reserve_memory_bytes, Some(250 * MIB));
}

#[tokio::test]
async fn an_oom_killed_run_counts_by_its_memory_peak_and_a_starved_one_not_at_all_740() {
    let rig = rig().await;
    ended(&rig, &operator(), "oom", |r| {
        r.oom_killed = true;
        r.peak_anon_bytes = Some(100 * MIB);
        r.peak_memory_bytes = Some(GIB);
    })
    .await;
    ended(&rig, &operator(), "starved", |r| {
        r.memory_stall_percent = Some(80);
        r.peak_anon_bytes = Some(50 * MIB);
        r.peak_memory_bytes = Some(60 * MIB);
    })
    .await;
    let class = &rig
        .coordinator
        .seat_reservations(&operator(), 7)
        .unwrap()
        .classes[0];
    assert_eq!(class.n, 2);
    let peaks = class.peak_anon_bytes.unwrap();
    assert_eq!((peaks.p50, peaks.max), (GIB, GIB));
}

#[tokio::test]
async fn passengers_that_finished_before_the_window_are_left_out_740() {
    let rig = rig().await;
    done(
        &rig,
        wanted("old", Some("build"), "cargo test"),
        100 * MIB,
        1,
        1000,
    )
    .await;
    rig.clock.advance(2 * DAY_MS);
    done(
        &rig,
        wanted("new", Some("build"), "cargo test"),
        100 * MIB,
        1,
        1000,
    )
    .await;
    assert_eq!(
        rig.coordinator
            .seat_reservations(&operator(), 1)
            .unwrap()
            .passengers,
        1
    );
    assert_eq!(
        rig.coordinator
            .seat_reservations(&operator(), 7)
            .unwrap()
            .passengers,
        2
    );
}

#[tokio::test]
async fn somebody_who_is_not_an_operator_sees_only_their_own_passengers_740() {
    let rig = rig().await;
    done(
        &rig,
        wanted("mine", Some("build"), "cargo test"),
        100 * MIB,
        1,
        1000,
    )
    .await;
    let bob = Principal {
        name: "bob".into(),
        operator: false,
    };
    assert_eq!(
        rig.coordinator
            .seat_reservations(&bob, 7)
            .unwrap()
            .passengers,
        0
    );
    ended(&rig, &bob, "bobs", |r| {
        r.peak_memory_bytes = Some(300 * MIB)
    })
    .await;
    let seen = rig.coordinator.seat_reservations(&bob, 7).unwrap();
    assert_eq!((seen.passengers, seen.classes.len()), (1, 1));
    assert_eq!(
        seen.classes[0].peak_anon_bytes.map(|p| p.max),
        Some(300 * MIB)
    );
    assert_eq!(
        rig.coordinator
            .seat_reservations(&operator(), 7)
            .unwrap()
            .passengers,
        2
    );
}

#[tokio::test]
async fn a_window_of_zero_or_more_than_ninety_days_is_refused_740() {
    let rig = rig().await;
    for days in [0, 91] {
        let error = rig
            .coordinator
            .seat_reservations(&operator(), days)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }
}

#[tokio::test]
async fn any_client_gets_the_same_report_through_the_api_740() {
    let rig = rig().await;
    ten_test_passengers(&rig).await;
    let over_http = rig.client().seat_reservations(7).await.unwrap();
    assert_eq!(
        over_http,
        rig.coordinator.seat_reservations(&operator(), 7).unwrap()
    );
    assert_eq!(over_http.classes.len(), 1);
    let refused = rig.client().seat_reservations(0).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn list_json_carries_the_reserved_memory_and_the_anonymous_peak_per_passenger_740() {
    let rig = rig_with(|config, _| config.fleet.max_memory_overcommit = 8.0).await;
    rig.coordinator.report_memory_available("w1", 16 * GIB);
    let mut explicit = wanted("explicit", Some("build"), "cargo test");
    explicit.reserve_memory_bytes = Some(512 * MIB);
    let with_reserve = done(&rig, explicit, 300 * MIB, 1, 1000).await;
    let without = done(
        &rig,
        wanted("plain", Some("other"), "cargo test"),
        200 * MIB,
        1,
        1000,
    )
    .await;
    let page = rig
        .coordinator
        .list(&operator(), &Default::default())
        .unwrap();
    let json = serde_json::to_value(&page).unwrap();
    let trip = |passenger: TicketId| {
        json["passengers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == passenger.to_string())
            .unwrap()["trip"]
            .clone()
    };
    assert_eq!(trip(with_reserve)["reserved_memory_bytes"], 512 * MIB);
    assert_eq!(trip(with_reserve)["peak_anon_bytes"], 300 * MIB);
    assert_eq!(trip(without)["reserved_memory_bytes"], GIB);
    assert_eq!(trip(without)["peak_anon_bytes"], 200 * MIB);
}

#[test]
fn tune_takes_seat_reservations_days_and_json_740() {
    let parsed =
        cli::parse(["tune", "--seat-reservations", "--days", "3", "--json"].map(Into::into));
    assert!(parsed.json);
    match parsed.action {
        Some(cli::Action::Tune {
            seat_reservations,
            days,
        }) => assert_eq!((seat_reservations, days), (true, 3)),
        other => panic!("{other:?}"),
    }
    match cli::parse(["tune"].map(Into::into)).action {
        Some(cli::Action::Tune {
            seat_reservations,
            days,
        }) => assert_eq!((seat_reservations, days), (false, 7)),
        other => panic!("{other:?}"),
    }
}
