//! #424: what the final acceptance pass found on the artifact upload path. A job's runner token is
//! in the hands of the job, so one hostile job must not be able to hold up everybody else's results.
#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use reqwest::StatusCode;
use rig::{digest, request, rig, rig_with, Attempt, Rig};
use tokio::task::JoinHandle;

/// An upload that sends one byte at a time and never ends. Gives the status the coordinator
/// answered with, if it did, once the request is over.
fn drip(rig: &Rig, a: &Attempt) -> JoinHandle<Option<StatusCode>> {
    let bytes = futures_util::stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Some((Ok::<_, std::io::Error>(vec![0u8]), ()))
    });
    let request = rig
        .http
        .put(format!("{}/artifacts/{}", a.base, digest(b"never")))
        .bearer_auth(&a.token)
        .body(reqwest::Body::wrap_stream(bytes));
    tokio::spawn(async move { request.send().await.ok().map(|r| r.status()) })
}

/// Uploads `bytes` until the coordinator takes them, which it should as soon as the attempt's
/// earlier upload is gone.
async fn taken(rig: &Rig, a: &Attempt, bytes: &[u8]) {
    for _ in 0..50 {
        if rig.upload(a, &digest(bytes), bytes).await == StatusCode::OK {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the attempt never got its upload slot back");
}

#[tokio::test]
async fn a_job_has_one_artifact_upload_at_a_time() {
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
async fn an_artifact_upload_that_drips_is_cut_at_its_deadline() {
    let rig = rig_with(|config, _| config.limits.artifact_upload_timeout_seconds = 1).await;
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
