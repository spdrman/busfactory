//! #424, the final acceptance pass. The parcel upload path: a passenger's runner token is in the hands
//! of the passenger, so one hostile passenger must not be able to hold up everybody else's results. And AT-03
//! of the EPIC's matrix, which no earlier test covered.
#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use busfactory_depot_core::{PassengerState, ResourceRequest};
use reqwest::StatusCode;
use rig::{digest, operator, request, rig, rig_with, Rig, Trip};
use tokio::task::JoinHandle;

/// An upload that sends one byte at a time and never ends. Gives the status the coordinator
/// answered with, if it did, once the request is over.
fn drip(rig: &Rig, a: &Trip) -> JoinHandle<Option<StatusCode>> {
    let bytes = futures_util::stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Some((Ok::<_, std::io::Error>(vec![0u8]), ()))
    });
    let request = rig
        .http
        .put(format!("{}/parcels/{}", a.base, digest(b"never")))
        .bearer_auth(&a.token)
        .header("depot-protocol", "3")
        .body(reqwest::Body::wrap_stream(bytes));
    tokio::spawn(async move { request.send().await.ok().map(|r| r.status()) })
}

/// Uploads `bytes` until the coordinator takes them, which it should as soon as the trip's
/// earlier upload is gone.
async fn taken(rig: &Rig, a: &Trip, bytes: &[u8]) {
    for _ in 0..50 {
        if rig.upload(a, &digest(bytes), bytes).await == StatusCode::OK {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the trip never got its upload slot back");
}

#[tokio::test]
async fn a_passenger_has_one_parcel_upload_at_a_time() {
    let rig = rig().await;
    let hostile = rig.start(request("hostile", &[])).await;
    let other = rig.start(request("other", &[])).await;
    let held = drip(&rig, &hostile);
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(
        rig.upload(&hostile, &digest(b"second"), b"second").await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        rig.upload(&other, &digest(b"fine"), b"fine").await,
        StatusCode::OK,
        "somebody else's upload is not held up"
    );

    held.abort();
    taken(&rig, &hostile, b"second").await;
}

#[tokio::test]
async fn a_parcel_upload_that_drips_is_cut_at_its_deadline() {
    let rig = rig_with(|config, _| config.limits.parcel_upload_timeout_seconds = 1).await;
    let a = rig.start(request("a", &[])).await;
    let held = drip(&rig, &a);

    // A byte every 100 ms never trips the idle timeout, so only a deadline ends this.
    let ended = tokio::time::timeout(Duration::from_secs(15), held)
        .await
        .expect("the upload was still open long after its deadline")
        .unwrap();
    assert!(
        ended.is_none_or(|status| status.is_client_error()),
        "{ended:?}"
    );
    taken(&rig, &a, b"after").await;
    let staging = rig.dir.path().join("state").join("staging");
    assert_eq!(std::fs::read_dir(staging).unwrap().count(), 0);
}

// AT-03: free capacity in pieces is not capacity. The lab does the same on a real Swarm.
#[tokio::test]
async fn a_passenger_that_fits_only_the_sum_of_two_buses_waits() {
    let rig = rig_with(|_, _| {}).await;
    // The rig has one 8 CPU bus; a second one of 4 makes the pieces.
    rig.backend.add_bus(
        "w2",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 16 << 30,
        },
    );
    let wants = |key: &str, nano: u64| {
        let mut wanted = request(key, &[]);
        wanted.resources.nano_cpus = nano;
        wanted
    };
    // 1 CPU is left on one bus and 0.5 on the other.
    let first = rig.start(wants("first", 7_000_000_000)).await;
    let second = rig.start(wants("second", 3_500_000_000)).await;
    assert_eq!(rig.state(first.passenger), PassengerState::Running);
    assert_eq!(rig.state(second.passenger), PassengerState::Running);
    let split = rig
        .coordinator
        .submit(&operator(), &wants("split", 1_250_000_000))
        .unwrap()
        .ticket_id;
    rig.tick().await;
    rig.tick().await;
    assert_eq!(rig.state(split), PassengerState::Queued);
    assert_eq!(rig.status(split).trip.bus_id, None);

    rig.report(&second, &second.exited(&rig, 0)).await;
    rig.finish(&second, 0).await;
    assert_eq!(rig.state(split), PassengerState::Running);
}

// #424, found by the lab run: five clients sending their source at once is the normal case, and the
// fleet takes only `limits.max_concurrent_staging` uploads. The refusal says it can be retried, so
// the client does, instead of failing the submission.
#[tokio::test]
async fn a_source_upload_waits_for_a_free_staging_slot() {
    let rig = rig_with(|config, _| config.limits.max_concurrent_staging = 1).await;
    let token = std::fs::read_to_string(rig.dir.path().join("state").join("client.token")).unwrap();
    // The only slot: a manifest of 1 MiB announced, then a byte at a time.
    let bytes = futures_util::stream::unfold(true, |first| async move {
        if first {
            return Some((
                Ok::<_, std::io::Error>((1u64 << 20).to_be_bytes().to_vec()),
                false,
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        Some((Ok(vec![b' ']), false))
    });
    let slow = rig
        .http
        .put(format!("{}/v1/luggage/{}", rig.url, digest(b"slow")))
        .bearer_auth(token.trim())
        .header("depot-protocol", "3")
        .body(reqwest::Body::wrap_stream(bytes));
    let held = tokio::spawn(async move { slow.send().await.map(|r| r.status()) });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let released = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        held.abort();
    });

    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    let sent = busfactory_depot::commands::stage_workspace(
        &rig.client(),
        &rig.coordinator.config(),
        source.path().to_path_buf(),
    )
    .await;
    released.await.unwrap();
    let digest = sent.expect("the upload gave up while the fleet was only busy");
    assert!(rig.coordinator.has_luggage("local", &digest).unwrap());
}
