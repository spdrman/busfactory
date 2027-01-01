#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::cli;
use busfactory_depot::commands::describe_lines;
use busfactory_depot::doctor::examine;
use busfactory_depot::fleet_report;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::{ErrorCode, PassengerRequest, PassengerState, TicketId};
use rig::{operator, request, rig, rig_with, Rig, GIB};
use rusqlite::Connection;

const MIB: u64 = 1 << 20;

fn wanted(key: &str, ask: u64, submitter: Option<&str>) -> PassengerRequest {
    let mut wanted = request(key, &[]);
    wanted.profile = Some("unit-test".into());
    wanted.resources.memory_bytes = ask;
    wanted.resources.nano_cpus = 4_000_000_000;
    wanted.submitter = submitter.map(Into::into);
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

async fn done(rig: &Rig, wanted: PassengerRequest, anon: u64) -> TicketId {
    let a = rig.start(wanted).await;
    rig.clock.advance(10_000);
    let mut report = a.exited(rig, 0);
    report.peak_memory_bytes = Some(9 * GIB);
    report.cpu_usec = Some(9_000_000);
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    record_anon_peak(rig, a.passenger, anon);
    a.passenger
}

async fn ten(rig: &Rig, ask: u64, submitter: Option<&str>, tag: &str) -> TicketId {
    let mut last = None;
    for i in 1..=10u64 {
        last = Some(
            done(
                rig,
                wanted(&format!("{tag}{i}"), ask, submitter),
                (1000 + i * 100) * MIB,
            )
            .await,
        );
    }
    last.unwrap()
}

#[tokio::test]
async fn a_finished_passenger_carries_its_estimate_1027() {
    let rig = rig().await;
    let last = ten(&rig, 10 * GIB, None, "a").await;
    let status = rig.coordinator.status(&operator(), last).unwrap();
    let estimate = status
        .estimate
        .expect("a finished passenger has an estimate");
    assert_eq!(estimate.asked_memory_bytes, 10 * GIB);
    assert_eq!(estimate.asked_cpu_millicores, 4000);
    assert_eq!(estimate.peak_anon_bytes, Some(2000 * MIB));
    assert_eq!(estimate.peak_memory_bytes, Some(9 * GIB));
    assert_eq!(estimate.used_cpu_millicores, Some(900));
    assert_eq!(estimate.samples, 10);
    assert!(estimate.over_asked);
    let wanted = estimate.suggested_memory_bytes.unwrap();
    assert!((2500 * MIB..2800 * MIB).contains(&wanted), "{wanted}");
}

#[tokio::test]
async fn a_passenger_that_has_not_finished_has_no_estimate_1027() {
    let rig = rig().await;
    let a = rig.start(wanted("running", GIB, None)).await;
    let status = rig.coordinator.status(&operator(), a.passenger).unwrap();
    assert!(status.estimate.is_none());
}

#[tokio::test]
async fn status_and_run_print_the_estimate_line_1027() {
    let rig = rig().await;
    let last = ten(&rig, 10 * GIB, None, "a").await;
    let status = rig.coordinator.status(&operator(), last).unwrap();
    let lines = describe_lines(&status).join("\n");
    assert!(lines.contains("estimate"), "{lines}");
    assert!(
        lines.contains("peak_memory 9GiB (includes cache)"),
        "{lines}"
    );
    assert!(lines.contains("suggest"), "{lines}");
}

#[tokio::test]
async fn the_submitter_is_recorded_on_the_passenger_and_named_in_the_report_1027() {
    let rig = rig().await;
    ten(&rig, 10 * GIB, Some("alice"), "a").await;
    ten(&rig, 3 * GIB, Some("bob"), "b").await;
    let last = done(&rig, wanted("c", GIB, Some("carol")), 500 * MIB).await;
    let status = rig.coordinator.status(&operator(), last).unwrap();
    assert_eq!(status.request.submitter.as_deref(), Some("carol"));
    let report = rig.coordinator.estimates(&operator(), 7).unwrap();
    assert_eq!(report.passengers, 21);
    assert_eq!(report.worst.len(), 1, "{:?}", report.worst);
    assert_eq!(report.worst[0].submitter.as_deref(), Some("alice"));
    assert!(report
        .rows
        .iter()
        .any(|r| r.submitter.as_deref() == Some("bob") && r.over_asked == 0));
}

#[tokio::test]
async fn a_submitter_that_is_not_a_plain_name_is_refused_1027() {
    let rig = rig().await;
    let client = rig.client();
    let bad = wanted("bad", GIB, Some("Alice Smith"));
    let refused = client.submit(&bad).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument, "{refused:?}");
}

#[tokio::test]
async fn the_submit_reply_says_what_the_class_usually_needs_1027() {
    let rig = rig().await;
    ten(&rig, 10 * GIB, None, "a").await;
    let reply = rig
        .client()
        .submit(&wanted("next", 10 * GIB, None))
        .await
        .unwrap();
    let hint = reply.hint.expect("a hint at submit");
    assert!(hint.contains("usually needs about"), "{hint}");
    assert!(hint.contains("you asked 10GiB"), "{hint}");
    let fine = rig
        .client()
        .submit(&wanted("fine", 3 * GIB, None))
        .await
        .unwrap();
    assert!(
        fine.hint
            .as_deref()
            .is_none_or(|h| !h.contains("usually needs")),
        "{:?}",
        fine.hint
    );
}

#[tokio::test]
async fn any_client_gets_the_same_estimates_through_the_api_1027() {
    let rig = rig().await;
    ten(&rig, 10 * GIB, Some("alice"), "a").await;
    let over_http = rig.client().estimates(7).await.unwrap();
    assert_eq!(
        over_http,
        rig.coordinator.estimates(&operator(), 7).unwrap()
    );
    assert_eq!(over_http.passengers, 10);
    let refused = rig.client().estimates(0).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn the_fleet_report_has_an_estimates_section_1027() {
    let rig = rig().await;
    ten(&rig, 10 * GIB, Some("alice"), "a").await;
    let report = fleet_report::collect(&rig.client()).await.unwrap();
    assert_eq!(report.estimates.as_ref().map(|e| e.passengers), Some(10));
    let text = report.lines().join("\n");
    assert!(text.contains("estimates"), "{text}");
    assert!(text.contains("alice"), "{text}");
}

async fn over_ask_rows(rig: &Rig) -> Vec<serde_json::Value> {
    let mut config = DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    let report = serde_json::to_value(examine(&config).await).unwrap();
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["id"] == "over-ask")
        .cloned()
        .collect()
}

#[tokio::test]
async fn doctor_warns_when_more_than_the_configured_share_over_asked_1027() {
    let rig = rig().await;
    ten(&rig, 10 * GIB, None, "a").await;
    let rows = over_ask_rows(&rig).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["verdict"], "warn");
    assert!(!rows[0]["fix"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn doctor_stays_quiet_below_the_share_and_the_share_is_in_the_config_1027() {
    let rig = rig_with(|config, _| config.fleet.over_ask_warn_percent = 100).await;
    ten(&rig, 10 * GIB, None, "a").await;
    assert!(over_ask_rows(&rig).await.is_empty());
    assert_eq!(DepotConfig::default().fleet.over_ask_warn_percent, 30);
}

#[test]
fn estimates_and_submitter_parse_1027() {
    match cli::parse(["estimates", "--days", "3", "--json"].map(Into::into)) {
        parsed if parsed.json => match parsed.action {
            Some(cli::Action::Estimates { days }) => assert_eq!(days, 3),
            other => panic!("{other:?}"),
        },
        other => panic!("{:?}", other.action),
    }
    match cli::parse(["estimates"].map(Into::into)).action {
        Some(cli::Action::Estimates { days }) => assert_eq!(days, 7),
        other => panic!("{other:?}"),
    }
    match cli::parse(["run", "--submitter", "bob", "--", "true"].map(Into::into)).action {
        Some(cli::Action::Run { passenger, .. }) => {
            assert_eq!(passenger.submitter.as_deref(), Some("bob"))
        }
        other => panic!("{other:?}"),
    }
}
