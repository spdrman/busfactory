//! #417: output, exit results and how they are reconciled, against a fake fleet. The tests make the
//! runner's calls themselves; the real runner against this coordinator is `e2e_417` in its crate.

#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::backend::TaskState;
use busfactory_depot_core::report::{Termination, TRIP_ENV, RUNNER_PATH, URL_ENV};
use busfactory_depot_core::{ErrorCode, PassengerState, OomEvidence, OutcomeKind};
use reqwest::{Method, StatusCode};
use rig::{chunk, operator, request, rig, rig_with, Trip, Rig};

async fn page(rig: &Rig, a: &Trip, cursor: u64, max: u32) -> (String, u64, bool, bool) {
    let page = rig
        .coordinator
        .logs(&operator(), a.passenger, cursor, max)
        .await
        .unwrap();
    let text = page.chunks.iter().map(|c| c.data.as_str()).collect();
    (text, page.next_cursor, page.eof, page.truncated)
}

#[tokio::test]
async fn a_fleet_with_runners_starts_the_runner_and_keeps_the_token_out_of_sight() {
    let rig = rig_with(|config, dir| {
        std::fs::write(dir.join("ca.pem"), "the fleet CA").unwrap();
        config.server.bus_ca = Some(dir.join("ca.pem"));
    })
    .await;
    let a = rig.start(request("a", &[])).await;
    assert_eq!(a.spec.command, [RUNNER_PATH]);
    assert_eq!(
        a.spec.env.keys().collect::<Vec<_>>(),
        [TRIP_ENV, URL_ENV]
    );
    let targets: Vec<&str> = a.spec.secrets.iter().map(|s| s.target.as_str()).collect();
    assert_eq!(targets, ["depot-token", "depot-ca"]);
    assert_eq!(a.spec.secrets[1].data.as_deref(), Some("the fleet CA"));
    let printed = format!("{:?} {}", a.spec, serde_json::to_string(&a.spec).unwrap());
    assert!(!printed.contains(&a.token));
    let body = rig
        .http
        .get(format!("{}/manifest", a.base))
        .bearer_auth(&a.token)
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(manifest["argv"], serde_json::json!(["cargo", "test"]));
    assert_eq!(manifest["env"]["RUST_BACKTRACE"], "1");
}

#[tokio::test]
async fn a_token_opens_its_own_trip_only_and_only_while_it_runs() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    let b = rig.start(request("b", &[])).await;
    let get = |url: String, token: String| {
        let rig = &rig;
        async move { rig.send(Method::GET, url, &token, Vec::new()).await }
    };
    let manifest = format!("{}/manifest", a.base);
    assert_eq!(get(manifest.clone(), a.token.clone()).await, StatusCode::OK);
    assert_eq!(
        get(manifest.clone(), b.token.clone()).await,
        StatusCode::UNAUTHORIZED
    );
    let client_token = std::fs::read_to_string(
        rig.coordinator
            .config()
            .server
            .state_dir
            .join("client.token"),
    )
    .unwrap();
    assert_eq!(
        get(manifest.clone(), client_token).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(format!("{}/v1/passengers", rig.url), a.token.clone()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(rig.report(&a, &a.exited(&rig, 0)).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    assert_eq!(get(manifest, a.token.clone()).await, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_reader_resumes_by_cursor_and_the_output_outlives_the_service() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    assert_eq!(
        rig.logs(&a, &[chunk(1, "one\n"), chunk(2, "two\n")]).await,
        StatusCode::OK
    );
    // While it runs: a small page, then the rest from its cursor, and no end yet.
    let (text, cursor, eof, truncated) = page(&rig, &a, 0, 4).await;
    assert_eq!(
        (text.as_str(), cursor, eof, truncated),
        ("one\n", 1, false, false)
    );
    let (text, cursor, eof, _) = page(&rig, &a, cursor, 1024).await;
    assert_eq!((text.as_str(), cursor, eof), ("two\n", 2, false));
    assert_eq!(
        rig.logs(&a, &[chunk(2, "two\n"), chunk(3, "three\n")])
            .await,
        StatusCode::OK
    );
    assert_eq!(rig.logs(&a, &[chunk(5, "five\n")]).await, StatusCode::OK);
    let mut report = a.exited(&rig, 0);
    report.last_log_seq = 3;
    assert_eq!(rig.report(&a, &report).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    assert!(rig.backend.spec(&a.name).is_none(), "service removed");
    let (text, _, eof, truncated) = page(&rig, &a, cursor, 1024).await;
    assert_eq!((text.as_str(), eof, truncated), ("three\n", true, false));
}

#[tokio::test]
async fn output_that_never_arrived_or_did_not_fit_is_marked_as_cut() {
    let rig = rig_with(|config, _| config.limits.max_log_per_passenger = "1KiB".into()).await;
    let flood = rig.start(request("flood", &[])).await;
    let chunks: Vec<_> = (1..=40).map(|n| chunk(n, &"x".repeat(100))).collect();
    assert_eq!(rig.logs(&flood, &chunks).await, StatusCode::OK);
    assert_eq!(rig.logs(&flood, &[chunk(41, "late")]).await, StatusCode::OK);
    let (text, _, _, truncated) = page(&rig, &flood, 0, u32::MAX).await;
    assert_eq!((text.len(), truncated), (1000, true));

    // The runner numbered five chunks and only one got here.
    let gap = rig.start(request("gap", &[])).await;
    rig.logs(&gap, &[chunk(1, "first")]).await;
    let mut report = gap.exited(&rig, 0);
    report.last_log_seq = 5;
    rig.report(&gap, &report).await;
    rig.finish(&gap, 0).await;
    let (text, _, eof, truncated) = page(&rig, &gap, 0, 1024).await;
    assert_eq!((text.as_str(), eof, truncated), ("first", true, true));
}

#[tokio::test]
async fn the_command_exit_code_is_kept_and_memory_kills_are_graded() {
    let rig = rig().await;
    for (key, code, killed, oom, error) in [
        ("plain", 3, false, OomEvidence::None, None),
        ("suspected", 137, false, OomEvidence::Suspected, None),
        (
            "proven",
            137,
            true,
            OomEvidence::Proven,
            Some(ErrorCode::OutOfMemory),
        ),
    ] {
        let a = rig.start(request(key, &[])).await;
        let mut report = a.exited(&rig, code);
        report.oom_killed = killed;
        rig.report(&a, &report).await;
        // The same report again is fine; another one is not.
        assert_eq!(rig.report(&a, &report).await, StatusCode::OK);
        let mut other = report.clone();
        other.command_exit_code = Some(0);
        assert_eq!(rig.report(&a, &other).await, StatusCode::CONFLICT);
        rig.finish(&a, code).await;
        let status = rig.status(a.passenger);
        assert_eq!(status.state, PassengerState::Failed, "{key}");
        let outcome = status.trip.outcome.unwrap();
        assert_eq!(outcome.command_exit_code, Some(code), "{key}");
        assert_eq!((outcome.oom, outcome.error_code), (oom, error), "{key}");
    }
}

#[tokio::test]
async fn a_container_that_ends_without_a_report_never_succeeded() {
    let rig = rig().await;
    for (key, code, oom) in [
        ("clean", 0, OomEvidence::None),
        ("killed", 137, OomEvidence::Suspected),
    ] {
        let a = rig.start(request(key, &[])).await;
        // The runner never reached the coordinator, so the engine's copy is all there is.
        rig.backend
            .push_log(&a.name, "depot-runner: manifest: refused\n");
        rig.finish(&a, code).await;
        let status = rig.status(a.passenger);
        assert_eq!(status.state, PassengerState::OutcomeUnknown, "{key}");
        let outcome = status.trip.outcome.unwrap();
        assert_eq!(outcome.error_code, Some(ErrorCode::RunnerReportMissing));
        assert_eq!((outcome.command_exit_code, outcome.oom), (None, oom));
        let (text, ..) = page(&rig, &a, 0, 1024).await;
        assert_eq!(text, "depot-runner: manifest: refused\n");
    }
}

#[tokio::test]
async fn the_report_and_the_engine_are_reconciled() {
    let rig = rig().await;
    // Success claimed, container failed: not a success.
    let a = rig.start(request("disagree", &[])).await;
    rig.report(&a, &a.exited(&rig, 0)).await;
    rig.finish(&a, 1).await;
    assert_eq!(rig.state(a.passenger), PassengerState::InfrastructureFailed);

    // The bus is lost after the report: the result is known.
    let b = rig.start(request("lost-after", &[])).await;
    rig.report(&b, &b.exited(&rig, 7)).await;
    rig.backend.set_task(&b.name, TaskState::Orphaned, None);
    rig.tick().await;
    assert_eq!(rig.state(b.passenger), PassengerState::Failed);
    let outcome = rig.status(b.passenger).trip.outcome.unwrap();
    assert_eq!(outcome.command_exit_code, Some(7));

    // Lost before any report: unknown, never guessed.
    let c = rig.start(request("lost-before", &[])).await;
    rig.backend.set_task(&c.name, TaskState::Orphaned, None);
    rig.tick().await;
    assert_eq!(rig.state(c.passenger), PassengerState::OutcomeUnknown);

    // Stopped from outside depot, which is not a cancel anybody asked for.
    let d = rig.start(request("stopped", &[])).await;
    let mut report = d.exited(&rig, 0);
    report.termination = Termination::Cancelled;
    report.command_exit_code = None;
    rig.report(&d, &report).await;
    rig.finish(&d, 203).await;
    assert_eq!(rig.state(d.passenger), PassengerState::InfrastructureFailed);

    // The command ended before the cancel could stop it: it keeps its result.
    let e = rig.start(request("beat-the-cancel", &[])).await;
    rig.report(&e, &e.exited(&rig, 0)).await;
    rig.coordinator.cancel(&operator(), e.passenger).unwrap();
    rig.finish(&e, 0).await;
    assert_eq!(rig.state(e.passenger), PassengerState::Succeeded);

    // A runner that timed its command out says so itself.
    let f = rig.start(request("slow", &[])).await;
    let mut report = f.exited(&rig, 0);
    report.termination = Termination::TimedOut;
    report.command_exit_code = None;
    report.signal = Some(15);
    rig.report(&f, &report).await;
    rig.finish(&f, 204).await;
    let status = rig.status(f.passenger);
    assert_eq!(status.state, PassengerState::TimedOut);
    assert_eq!(
        status.trip.outcome.unwrap().outcome,
        OutcomeKind::TimedOut
    );
}

#[tokio::test]
async fn a_cancel_keeps_the_output_it_cut_short() {
    // Without runners the engine's copy goes with the service, so it is read first.
    let rig = rig_with(|config, _| config.server.bus_url = None).await;
    let passenger = rig
        .coordinator
        .submit(&operator(), &request("a", &[]))
        .unwrap()
        .ticket_id;
    rig.tick().await;
    rig.tick().await;
    let name = busfactory_depot_core::backend::service_name("local", passenger, 1);
    rig.backend.push_log(&name, "halfway\n");
    rig.coordinator.cancel(&operator(), passenger).unwrap();
    rig.tick().await;
    assert_eq!(rig.state(passenger), PassengerState::Cancelled);
    let page = rig
        .coordinator
        .logs(&operator(), passenger, 0, 1024)
        .await
        .unwrap();
    assert_eq!(page.chunks[0].data, "halfway\n");
    assert!(page.eof);
}
