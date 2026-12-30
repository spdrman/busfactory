//! Callers who should get nothing: no token, somebody else's, a forged runner credential, paths
//! that climb, and services that are not the journal's to delete.

use std::net::SocketAddr;

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::driver::{Driver, LABEL_TRIP};
use busfactory_depot_core::report::{RUNNER_API, TRIP_ENV};
use busfactory_depot_core::{PassengerState, TicketId, TripId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{fleet, fleet_with, request, service, size, token, Fleet};
use busfactory_depot_conformance::chaos::Call;

/// One request with the target exactly as written, so no client library tidies the path first.
async fn raw(
    address: SocketAddr,
    method: &str,
    target: &str,
    bearer: Option<&str>,
    body: &[u8],
) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let auth = bearer.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: depot\r\nConnection: close\r\ndepot-protocol: 3\r\n{auth}Content-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    // The server may answer and hang up before a refused body is all sent.
    let _ = stream.write_all(body).await;
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let status = answer
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no status for {method} {target}: {answer:?}"));
    (status, answer)
}

/// Every route that names a passenger, and the two that do not.
fn routes(passenger: TicketId) -> Vec<(&'static str, String)> {
    let digest = "0".repeat(64);
    vec![
        ("GET", "/v1/health".into()),
        ("GET", "/v1/buses".into()),
        ("GET", "/v1/passengers".into()),
        ("POST", "/v1/passengers".into()),
        ("PUT", format!("/v1/luggage/{digest}")),
        ("HEAD", format!("/v1/luggage/{digest}")),
        ("GET", format!("/v1/passengers/{passenger}")),
        (
            "GET",
            format!("/v1/passengers/{passenger}/wait?timeout_ms=0"),
        ),
        ("GET", format!("/v1/passengers/{passenger}/logs")),
        ("POST", format!("/v1/passengers/{passenger}/cancel")),
        ("POST", format!("/v1/passengers/{passenger}/retry")),
        ("GET", format!("/v1/passengers/{passenger}/parcels")),
        ("GET", format!("/v1/passengers/{passenger}/parcels/1")),
    ]
}

#[tokio::test]
async fn no_route_answers_without_a_known_token() {
    let fleet = fleet();
    let address = fleet.serve().await;
    let passenger = fleet.submit("a");
    let trip = fleet.status(passenger).trip.id;
    let mut all = routes(passenger);
    for (method, tail) in [
        ("GET", "manifest"),
        ("GET", "luggage/archive"),
        ("POST", "logs"),
        ("POST", "report"),
    ] {
        all.push((method, format!("{RUNNER_API}/{trip}/{tail}")));
    }
    for (method, target) in &all {
        for bearer in [None, Some("not-a-token-anybody-has")] {
            let (status, _) = raw(address, method, target, bearer, b"").await;
            assert_eq!(status, 401, "{method} {target} {bearer:?}");
        }
    }
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
}

#[tokio::test]
async fn another_principals_passenger_is_closed_on_every_route() {
    let fleet = fleet();
    let address = fleet.serve().await;
    let alice = fleet.client(address, "alice");
    let passenger = alice.submit(&request("a")).await.unwrap().ticket_id;
    for (method, target) in routes(passenger)
        .into_iter()
        .filter(|(_, t)| t.contains("/passengers/"))
    {
        let body: &[u8] = if target.ends_with("retry") {
            b"{}"
        } else {
            b""
        };
        let (status, _) = raw(address, method, &target, Some(&token("bob")), body).await;
        assert_eq!(status, 403, "{method} {target}");
    }
    let (_, listed) = raw(address, "GET", "/v1/passengers", Some(&token("bob")), b"").await;
    assert!(!listed.contains(&passenger.to_string()), "{listed}");
    assert_eq!(fleet.state(passenger), PassengerState::Queued);
}

#[tokio::test]
async fn a_forged_or_borrowed_runner_credential_stores_nothing() {
    let fleet = fleet_with(&[("a", size(2, 8))], |c| {
        c.server.bus_url = Some("http://127.0.0.1:1".into());
    });
    let address = fleet.serve().await;
    let (first, second) = (fleet.submit("a"), fleet.submit("b"));
    fleet.tick(2).await;
    let runner = |fleet: &Fleet, passenger: TicketId| {
        let spec = fleet.fake.spec(&fleet.name(passenger)).unwrap();
        (
            spec.env[TRIP_ENV].clone(),
            spec.secrets[0].data.clone().unwrap(),
        )
    };
    let (trip, own) = runner(&fleet, first);
    let (_, neighbours) = runner(&fleet, second);
    // sha256 of "x"
    let digest = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
    let upload = format!("{RUNNER_API}/{trip}/parcels/{digest}");
    let invented = format!("{RUNNER_API}/{}/parcels/{digest}", TripId::new());
    let forged = "f".repeat(64);
    let operator = token("op");
    for (target, bearer) in [
        (&upload, &forged),
        (&upload, &operator),
        (&upload, &neighbours),
        (&invented, &own),
    ] {
        let (status, _) = raw(address, "PUT", target, Some(bearer), b"x").await;
        assert_eq!(status, 401, "{target}");
    }
    // The runner's token opens nothing of the client API.
    let (status, _) = raw(address, "GET", "/v1/passengers", Some(&own), b"").await;
    assert_eq!(status, 401);
    let climbing = format!("{RUNNER_API}/{trip}/parcels/..%2F..%2Frunner.key");
    let (status, _) = raw(address, "PUT", &climbing, Some(&own), b"x").await;
    assert_eq!(status, 400);

    let state = fleet.coordinator.config().server.state_dir.clone();
    let kept = std::fs::read_dir(state.join("parcels")).unwrap().count();
    assert_eq!(kept, 0);

    // Once the trip is over its own token is no good either.
    fleet.fake.finish(&fleet.name(first), 0);
    fleet.tick(2).await;
    fleet.clock.advance(21_600_000 + 1_000);
    fleet.tick(1).await;
    let (status, _) = raw(address, "PUT", &upload, Some(&own), b"x").await;
    assert_eq!(status, 409);
    // Nothing of the upload that came too late either.
    assert_eq!(std::fs::read_dir(state.join("parcels")).unwrap().count(), 0);
}

#[tokio::test]
async fn only_an_operator_may_report_a_gpu_probe_with_the_load() {
    let fleet = fleet_with(&[("a", size(2, 8))], |_| {});
    let address = fleet.serve().await;
    let body = br#"{"cpu_pct":1,"io_pct":1,"memory_pct":1,"load1_x100":10,"gpu":{"cards":[],"error":"driver gone"}}"#;
    let unhealthy = || async {
        fleet.coordinator.reconcile().await.unwrap();
        fleet.coordinator.buses().await.buses[0]
            .gpus
            .unhealthy
            .clone()
    };
    for who in ["alice", "bob"] {
        let (status, _) = raw(address, "POST", "/v1/buses/a/load", Some(&token(who)), body).await;
        assert_eq!(status, 403, "{who}");
    }
    let (status, _) = raw(address, "POST", "/v1/buses/a/load", None, body).await;
    assert_eq!(status, 401);
    assert_eq!(unhealthy().await, None);
    let (status, _) = raw(
        address,
        "POST",
        "/v1/buses/a/load",
        Some(&token("op")),
        body,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(unhealthy().await.as_deref(), Some("driver gone"));
}

#[tokio::test]
async fn paths_that_climb_get_nothing_and_leave_nothing() {
    let fleet = fleet();
    let address = fleet.serve().await;
    let passenger = fleet.submit("a");
    let op = token("op");
    let key = std::fs::read(fleet.dir.path().join("state/runner.key")).unwrap();
    for target in [
        "/v1/../state/runner.key".to_string(),
        "/v1/passengers/..%2F..%2Ftokens.json".to_string(),
        "/v1/passengers/../../tokens.json".to_string(),
        format!("/v1/passengers/{passenger}/parcels/..%2F..%2F..%2Ftokens.json"),
        format!("/v1/passengers/{passenger}/parcels/../../../tokens.json"),
        "/v1/luggage/..%2F..%2Ftokens.json".to_string(),
    ] {
        let (status, answer) = raw(address, "GET", &target, Some(&op), b"").await;
        assert!((400..500).contains(&status), "{target}: {status}");
        assert!(
            !answer.contains("-token-0123456789abcdef"),
            "{target}: {answer}"
        );
        assert!(
            !answer.contains(&*String::from_utf8_lossy(&key)),
            "{target}"
        );
    }
    let (status, _) = raw(address, "PUT", "/v1/luggage/..%2Fescaped", Some(&op), b"x").await;
    assert_eq!(status, 400);
    assert!(!fleet.dir.path().join("state/escaped").exists());

    for (field, value) in [
        ("cwd", serde_json::json!("../..")),
        ("cwd", serde_json::json!("/etc")),
        ("parcels", serde_json::json!([{"glob": "../*"}])),
    ] {
        let mut body = serde_json::to_value(request("climb")).unwrap();
        body[field] = value.clone();
        let body = body.to_string();
        let (status, _) = raw(
            address,
            "POST",
            "/v1/passengers",
            Some(&op),
            body.as_bytes(),
        )
        .await;
        assert_eq!(status, 400, "{field} {value}");
    }
    let huge = vec![b' '; 2 * 1024 * 1024];
    let (status, _) = raw(address, "POST", "/v1/passengers", Some(&op), &huge).await;
    assert_eq!(status, 413);
}

#[tokio::test]
async fn services_the_journal_does_not_know_are_never_removed() {
    let fleet = fleet_with(&[("a", size(4, 8))], |_| {});
    // Same fleet labels, but no passenger here: say, another state directory's.
    let stranger = service();
    fleet.fake.launch(&stranger).await.unwrap();
    let passenger = fleet.submit("a");
    let name = fleet.name(passenger);
    fleet.tick(2).await;
    fleet.fake.finish(&name, 0);
    fleet.tick(3).await;
    assert_eq!(fleet.state(passenger), PassengerState::Succeeded);
    let left = fleet.fake.inspect(&stranger.name()).await.unwrap().unwrap();
    assert_eq!(left.labels[LABEL_TRIP], stranger.trip_id.to_string());
    assert!(!fleet
        .chaos
        .journal()
        .contains(&Call::Removed(stranger.name())));
}

/// A service sitting on a passenger's own name, with a trip id this journal never made. The passenger
/// fails; the service is not depot's to delete, not at once and not when the passenger expires.
#[tokio::test]
async fn a_service_with_a_trip_nobody_made_is_left_alone() {
    let fleet = fleet();
    let passenger = fleet.submit("a");
    let mut squatter = service();
    squatter.ticket_id = passenger;
    assert_eq!(squatter.name(), fleet.name(passenger));
    fleet.fake.launch(&squatter).await.unwrap();
    fleet.tick(4).await;
    assert_eq!(fleet.state(passenger), PassengerState::InfrastructureFailed);
    assert!(fleet
        .fake
        .inspect(&squatter.name())
        .await
        .unwrap()
        .is_some());
    let days = u64::from(fleet.coordinator.config().limits.retention_days);
    fleet.clock.advance((days + 1) * 86_400_000);
    fleet.tick(3).await;
    assert!(fleet
        .fake
        .inspect(&squatter.name())
        .await
        .unwrap()
        .is_some());
    assert!(!fleet
        .chaos
        .journal()
        .contains(&Call::Removed(squatter.name())));
}
