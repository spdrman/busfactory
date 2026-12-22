//! Callers who should get nothing: no token, somebody else's, a forged runner credential, paths
//! that climb, and services that are not the journal's to delete.

use std::net::SocketAddr;

use busfactory_devq_core::backend::{Backend, LABEL_ATTEMPT};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::report::{ATTEMPT_ENV, RUNNER_API};
use busfactory_devq_core::{AttemptId, JobId, JobState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::chaos::Call;
use super::{pool, pool_with, request, service, size, token, Pool};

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
        "{method} {target} HTTP/1.1\r\nHost: devq\r\nConnection: close\r\n{auth}Content-Length: {}\r\n\r\n",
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

/// Every route that names a job, and the two that do not.
fn routes(job: JobId) -> Vec<(&'static str, String)> {
    let digest = "0".repeat(64);
    vec![
        ("GET", "/v1/health".into()),
        ("GET", "/v1/workers".into()),
        ("GET", "/v1/jobs".into()),
        ("POST", "/v1/jobs".into()),
        ("PUT", format!("/v1/snapshots/{digest}")),
        ("HEAD", format!("/v1/snapshots/{digest}")),
        ("GET", format!("/v1/jobs/{job}")),
        ("GET", format!("/v1/jobs/{job}/wait?timeout_ms=0")),
        ("GET", format!("/v1/jobs/{job}/logs")),
        ("POST", format!("/v1/jobs/{job}/cancel")),
        ("POST", format!("/v1/jobs/{job}/retry")),
        ("GET", format!("/v1/jobs/{job}/artifacts")),
        ("GET", format!("/v1/jobs/{job}/artifacts/1")),
    ]
}

#[tokio::test]
async fn no_route_answers_without_a_known_token() {
    let pool = pool();
    let address = pool.serve().await;
    let job = pool.submit("a");
    let attempt = pool.status(job).attempt.id;
    let mut all = routes(job);
    for (method, tail) in [
        ("GET", "manifest"),
        ("GET", "snapshot/archive"),
        ("POST", "logs"),
        ("POST", "report"),
    ] {
        all.push((method, format!("{RUNNER_API}/{attempt}/{tail}")));
    }
    for (method, target) in &all {
        for bearer in [None, Some("not-a-token-anybody-has")] {
            let (status, _) = raw(address, method, target, bearer, b"").await;
            assert_eq!(status, 401, "{method} {target} {bearer:?}");
        }
    }
    assert_eq!(pool.state(job), JobState::Queued);
}

#[tokio::test]
async fn another_principals_job_is_closed_on_every_route() {
    let pool = pool();
    let address = pool.serve().await;
    let alice = pool.client(address, "alice");
    let job = alice.submit(&request("a")).await.unwrap().job_id;
    for (method, target) in routes(job)
        .into_iter()
        .filter(|(_, t)| t.contains("/jobs/"))
    {
        let body: &[u8] = if target.ends_with("retry") {
            b"{}"
        } else {
            b""
        };
        let (status, _) = raw(address, method, &target, Some(&token("bob")), body).await;
        assert_eq!(status, 403, "{method} {target}");
    }
    let (_, listed) = raw(address, "GET", "/v1/jobs", Some(&token("bob")), b"").await;
    assert!(!listed.contains(&job.to_string()), "{listed}");
    assert_eq!(pool.state(job), JobState::Queued);
}

#[tokio::test]
async fn a_forged_or_borrowed_runner_credential_stores_nothing() {
    let pool = pool_with(&[("a", size(2, 8))], |c| {
        c.server.worker_url = Some("http://127.0.0.1:1".into());
    });
    let address = pool.serve().await;
    let (first, second) = (pool.submit("a"), pool.submit("b"));
    pool.tick(2).await;
    let runner = |pool: &Pool, job: JobId| {
        let spec = pool.fake.spec(&pool.name(job)).unwrap();
        (
            spec.env[ATTEMPT_ENV].clone(),
            spec.secrets[0].data.clone().unwrap(),
        )
    };
    let (attempt, own) = runner(&pool, first);
    let (_, neighbours) = runner(&pool, second);
    // sha256 of "x"
    let digest = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
    let upload = format!("{RUNNER_API}/{attempt}/artifacts/{digest}");
    let invented = format!("{RUNNER_API}/{}/artifacts/{digest}", AttemptId::new());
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
    let (status, _) = raw(address, "GET", "/v1/jobs", Some(&own), b"").await;
    assert_eq!(status, 401);
    let climbing = format!("{RUNNER_API}/{attempt}/artifacts/..%2F..%2Frunner.key");
    let (status, _) = raw(address, "PUT", &climbing, Some(&own), b"x").await;
    assert_eq!(status, 400);

    let state = pool.coordinator.config().server.state_dir.clone();
    let kept = std::fs::read_dir(state.join("artifacts")).unwrap().count();
    assert_eq!(kept, 0);

    // Once the attempt is over its own token is no good either.
    pool.fake.finish(&pool.name(first), 0);
    pool.tick(2).await;
    pool.clock.advance(21_600_000 + 1_000);
    pool.tick(1).await;
    let (status, _) = raw(address, "PUT", &upload, Some(&own), b"x").await;
    assert_eq!(status, 409);
    // Nothing of the upload that came too late either.
    assert_eq!(
        std::fs::read_dir(state.join("artifacts")).unwrap().count(),
        0
    );
}

#[tokio::test]
async fn only_an_operator_may_report_a_gpu_probe_with_the_load() {
    let pool = pool_with(&[("a", size(2, 8))], |_| {});
    let address = pool.serve().await;
    let body = br#"{"cpu_pct":1,"io_pct":1,"memory_pct":1,"load1_x100":10,"gpu":{"cards":[],"error":"driver gone"}}"#;
    let unhealthy = || async {
        pool.coordinator.reconcile().await.unwrap();
        pool.coordinator.workers().await.workers[0]
            .gpus
            .unhealthy
            .clone()
    };
    for who in ["alice", "bob"] {
        let (status, _) = raw(
            address,
            "POST",
            "/v1/workers/a/load",
            Some(&token(who)),
            body,
        )
        .await;
        assert_eq!(status, 403, "{who}");
    }
    let (status, _) = raw(address, "POST", "/v1/workers/a/load", None, body).await;
    assert_eq!(status, 401);
    assert_eq!(unhealthy().await, None);
    let (status, _) = raw(
        address,
        "POST",
        "/v1/workers/a/load",
        Some(&token("op")),
        body,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(unhealthy().await.as_deref(), Some("driver gone"));
}

#[tokio::test]
async fn paths_that_climb_get_nothing_and_leave_nothing() {
    let pool = pool();
    let address = pool.serve().await;
    let job = pool.submit("a");
    let op = token("op");
    let key = std::fs::read(pool.dir.path().join("state/runner.key")).unwrap();
    for target in [
        "/v1/../state/runner.key".to_string(),
        "/v1/jobs/..%2F..%2Ftokens.json".to_string(),
        "/v1/jobs/../../tokens.json".to_string(),
        format!("/v1/jobs/{job}/artifacts/..%2F..%2F..%2Ftokens.json"),
        format!("/v1/jobs/{job}/artifacts/../../../tokens.json"),
        "/v1/snapshots/..%2F..%2Ftokens.json".to_string(),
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
    let (status, _) = raw(
        address,
        "PUT",
        "/v1/snapshots/..%2Fescaped",
        Some(&op),
        b"x",
    )
    .await;
    assert_eq!(status, 400);
    assert!(!pool.dir.path().join("state/escaped").exists());

    for (field, value) in [
        ("cwd", serde_json::json!("../..")),
        ("cwd", serde_json::json!("/etc")),
        ("artifacts", serde_json::json!([{"glob": "../*"}])),
    ] {
        let mut body = serde_json::to_value(request("climb")).unwrap();
        body[field] = value.clone();
        let body = body.to_string();
        let (status, _) = raw(address, "POST", "/v1/jobs", Some(&op), body.as_bytes()).await;
        assert_eq!(status, 400, "{field} {value}");
    }
    let huge = vec![b' '; 2 * 1024 * 1024];
    let (status, _) = raw(address, "POST", "/v1/jobs", Some(&op), &huge).await;
    assert_eq!(status, 413);
}

#[tokio::test]
async fn services_the_journal_does_not_know_are_never_removed() {
    let pool = pool_with(&[("a", size(4, 8))], |_| {});
    // Same pool labels, but no job here: say, another state directory's.
    let stranger = service();
    pool.fake.create(&stranger).await.unwrap();
    let job = pool.submit("a");
    let name = pool.name(job);
    pool.tick(2).await;
    pool.fake.finish(&name, 0);
    pool.tick(3).await;
    assert_eq!(pool.state(job), JobState::Succeeded);
    let left = pool.fake.inspect(&stranger.name()).await.unwrap().unwrap();
    assert_eq!(left.labels[LABEL_ATTEMPT], stranger.attempt_id.to_string());
    assert!(!pool
        .chaos
        .journal()
        .contains(&Call::Removed(stranger.name())));
}

/// A service sitting on a job's own name, with an attempt id this journal never made. The job
/// fails; the service is not devq's to delete, not at once and not when the job expires.
#[tokio::test]
async fn a_service_with_an_attempt_nobody_made_is_left_alone() {
    let pool = pool();
    let job = pool.submit("a");
    let mut squatter = service();
    squatter.job_id = job;
    assert_eq!(squatter.name(), pool.name(job));
    pool.fake.create(&squatter).await.unwrap();
    pool.tick(4).await;
    assert_eq!(pool.state(job), JobState::InfrastructureFailed);
    assert!(pool.fake.inspect(&squatter.name()).await.unwrap().is_some());
    let days = u64::from(pool.coordinator.config().limits.retention_days);
    pool.clock.advance((days + 1) * 86_400_000);
    pool.tick(3).await;
    assert!(pool.fake.inspect(&squatter.name()).await.unwrap().is_some());
    assert!(!pool
        .chaos
        .journal()
        .contains(&Call::Removed(squatter.name())));
}
