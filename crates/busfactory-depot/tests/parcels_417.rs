//! #417: parcels up to the coordinator and back down to a client, with digests, names and limits
//! checked on both sides.
#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::auth::Principal;
use busfactory_depot::client::download_parcel;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::report::parcel_matcher;
use busfactory_depot_core::{ErrorCode, OutcomeKind, PassengerState};
use reqwest::StatusCode;
use rig::{digest, info, operator, request, rig, rig_with};

#[tokio::test]
async fn a_parcel_arrives_is_listed_and_comes_back_byte_for_byte() {
    let rig = rig().await;
    let a = rig.start(request("a", &[("target/release/*", true)])).await;
    let bytes = b"\x7fELF not really";
    assert_eq!(rig.upload(&a, &digest(bytes), bytes).await, StatusCode::OK);
    // A repeat of the same upload is fine.
    assert_eq!(rig.upload(&a, &digest(bytes), bytes).await, StatusCode::OK);
    let mut report = a.exited(&rig, 0);
    report.parcels = vec![info("a1", "target/release/app", bytes)];
    assert_eq!(rig.report(&a, &report).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);

    let client = rig.client();
    let listed = client.parcels(a.passenger).await.unwrap().parcels;
    assert_eq!(listed, report.parcels);
    let into = rig.dir.path().join("got");
    let path = download_parcel(&client, a.passenger, &listed[0], &into)
        .await
        .unwrap();
    assert_eq!(path, into.join("target/release/app"));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    // Nothing already there is overwritten.
    std::fs::write(&path, "mine").unwrap();
    let again = download_parcel(&client, a.passenger, &listed[0], &into).await;
    assert!(again.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");

    let somebody = Principal {
        name: "bob".into(),
        operator: false,
    };
    let refused = rig.coordinator.parcels(&somebody, a.passenger).unwrap_err();
    assert_eq!(refused.code, ErrorCode::PermissionDenied);
    let refused = rig
        .coordinator
        .parcel(&somebody, a.passenger, "a1")
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::PermissionDenied);
    let missing = rig
        .coordinator
        .parcel(&operator(), a.passenger, "../a1")
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn bytes_that_do_not_match_their_digest_or_a_name_that_climbs_out_are_not_kept() {
    let rig = rig().await;
    let a = rig.start(request("a", &[("out/**", true)])).await;
    assert_eq!(
        rig.upload(&a, &digest(b"promised"), b"delivered").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        rig.upload(&a, "not-a-digest", b"x").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(rig.upload(&a, &digest(b"x"), b"x").await, StatusCode::OK);
    let mut report = a.exited(&rig, 0);
    report.parcels = vec![
        info("a1", "../escape", b"x"),
        info("a2", "/etc/passwd", b"x"),
        info("a3", "out/never-uploaded", b"promised"),
    ];
    assert_eq!(rig.report(&a, &report).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    assert!(rig
        .coordinator
        .parcels(&operator(), a.passenger)
        .unwrap()
        .parcels
        .is_empty());
    // Exit 0, yet not a success, and the reason is collection rather than the command.
    let status = rig.status(a.passenger);
    assert_eq!(status.state, PassengerState::InfrastructureFailed);
    let outcome = status.trip.outcome.unwrap();
    assert_eq!(outcome.command_exit_code, Some(0));
    assert_eq!(outcome.error_code, Some(ErrorCode::ParcelMissing));
    let staging: Vec<_> = std::fs::read_dir(rig.coordinator.staging_dir())
        .unwrap()
        .collect();
    assert!(staging.is_empty());
}

#[tokio::test]
async fn a_required_parcel_that_is_missing_is_never_a_success() {
    let rig = rig().await;
    let a = rig
        .start(request("a", &[("report.xml", true), ("notes/*", false)]))
        .await;
    // A runner that forgets to say anything is missing changes nothing.
    rig.report(&a, &a.exited(&rig, 0)).await;
    rig.finish(&a, 0).await;
    let status = rig.status(a.passenger);
    assert_eq!(status.state, PassengerState::Failed);
    let outcome = status.trip.outcome.unwrap();
    assert_eq!(outcome.outcome, OutcomeKind::CommandFailed);
    assert_eq!(outcome.command_exit_code, Some(0));
    assert_eq!(outcome.error_code, Some(ErrorCode::ParcelMissing));
    assert_ne!(outcome.exit_code(), 0);
}

#[tokio::test]
async fn a_fleet_without_runners_cannot_call_a_required_parcel_collected() {
    let rig = rig_with(|config, _| config.server.bus_url = None).await;
    let passenger = rig
        .coordinator
        .submit(&operator(), &request("a", &[("report.xml", true)]))
        .unwrap()
        .ticket_id;
    rig.tick().await;
    rig.tick().await;
    rig.backend.finish(
        &busfactory_depot_core::backend::service_name("local", passenger, 1),
        0,
    );
    rig.tick().await;
    let status = rig.status(passenger);
    assert_eq!(status.state, PassengerState::Failed);
    let outcome = status.trip.outcome.unwrap();
    assert_eq!(outcome.error_code, Some(ErrorCode::ParcelMissing));
}

#[tokio::test]
async fn oversized_parcels_are_refused_while_they_arrive() {
    let rig = rig_with(|config, _| config.limits.max_parcels_per_passenger = "1KiB".into()).await;
    let a = rig.start(request("a", &[("*", false)])).await;
    let upload = |fill: u8, size: usize| vec![fill; size];
    let big = upload(1, 2000);
    assert_eq!(
        rig.upload(&a, &digest(&big), &big).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let first = upload(2, 800);
    assert_eq!(
        rig.upload(&a, &digest(&first), &first).await,
        StatusCode::OK
    );
    // The limit is for the trip, not for one file.
    let second = upload(3, 800);
    assert_eq!(
        rig.upload(&a, &digest(&second), &second).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let staging: Vec<_> = std::fs::read_dir(rig.coordinator.staging_dir())
        .unwrap()
        .collect();
    assert!(staging.is_empty());
    // An upload no report lists does not stay.
    rig.report(&a, &a.exited(&rig, 0)).await;
    rig.finish(&a, 0).await;
    let id = rig.status(a.passenger).trip.id.to_string();
    let dir = rig
        .coordinator
        .config()
        .server
        .state_dir
        .join("parcels")
        .join(id);
    assert!(std::fs::read_dir(dir).unwrap().next().is_none());
}

#[tokio::test]
async fn a_download_stays_under_its_destination_and_checks_what_arrived() {
    let fake = FakeClient::default();
    let passenger = fake.submit(&request("a", &[])).await.unwrap().ticket_id;
    for name in ["ok.txt", "../evil", "link/inside", "sub/ok.txt"] {
        fake.add_parcel(passenger, name, b"data").unwrap();
    }
    let listed = fake.parcels(passenger).await.unwrap().parcels;
    let by = |name: &str| listed.iter().find(|a| a.name == name).unwrap().clone();
    let dir = tempfile::tempdir().unwrap();
    let into = dir.path().join("into");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&into).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, into.join("link")).unwrap();

    for name in ["../evil", "link/inside"] {
        let refused = download_parcel(&fake, passenger, &by(name), &into).await;
        assert!(refused.is_err(), "{name}");
    }
    assert!(!dir.path().join("evil").exists());
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());

    let mut wrong = by("ok.txt");
    wrong.sha256 = digest(b"other");
    assert!(download_parcel(&fake, passenger, &wrong, &into)
        .await
        .is_err());
    let mut short = by("ok.txt");
    short.size = 3;
    assert!(download_parcel(&fake, passenger, &short, &into)
        .await
        .is_err());
    // Neither left a file, whole or partial.
    assert_eq!(std::fs::read_dir(&into).unwrap().count(), 1);

    let path = download_parcel(&fake, passenger, &by("sub/ok.txt"), &into)
        .await
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"data");
}

#[test]
fn patterns_are_anchored_and_one_star_stays_in_one_directory() {
    let m = |glob: &str, name: &str| parcel_matcher(glob).unwrap()(name);
    assert!(m("target/release/app", "target/release/app"));
    assert!(m("./out/*.log", "out/a.log"));
    assert!(!m("*.log", "out/a.log"));
    assert!(m("**/*.log", "deep/er/a.log"));
    assert!(m("dist/**", "dist/a/b"));
    assert!(!m("app", "sub/app"));
    assert!(!m("!app", "other"));
}
