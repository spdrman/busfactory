#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use reqwest::StatusCode;
use rig::{chunk, digest, info, operator, request, rig, rig_with, Attempt, Rig};

fn with_blobs(rig: &Rig) -> std::path::PathBuf {
    rig.dir.path().join("blobs")
}

fn journal_rows(rig: &Rig, sql: &str) -> i64 {
    let state = rig.coordinator.config().server.state_dir.clone();
    rusqlite::Connection::open(state.join("journal.sqlite"))
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

async fn rig_on_blobs() -> Rig {
    rig_with(|config, dir| config.server.blob_dir = Some(dir.join("blobs"))).await
}

fn attempt_id(rig: &Rig, a: &Attempt) -> String {
    rig.status(a.job).attempt.id.to_string()
}

#[tokio::test]
async fn job_output_goes_to_a_file_under_blob_dir_and_not_into_the_journal() {
    let rig = rig_on_blobs().await;
    let a = rig.start(request("a", &[])).await;
    assert_eq!(
        rig.logs(&a, &[chunk(1, "one\n"), chunk(2, "two\n")]).await,
        StatusCode::OK
    );
    let file = with_blobs(&rig)
        .join("logs")
        .join(format!("{}.jsonl", attempt_id(&rig, &a)));
    let kept = std::fs::read_dir(with_blobs(&rig).join("logs"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(kept, 1, "one file per attempt");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("one") && text.contains("two"));
    assert_eq!(journal_rows(&rig, "SELECT COUNT(*) FROM logs"), 0);
}

#[tokio::test]
async fn the_journal_keeps_the_acknowledged_sequence_and_readers_resume_from_the_file() {
    let rig = rig_on_blobs().await;
    let a = rig.start(request("a", &[])).await;
    rig.logs(
        &a,
        &[chunk(1, "one\n"), chunk(2, "two\n"), chunk(4, "four\n")],
    )
    .await;
    assert_eq!(
        journal_rows(&rig, "SELECT MAX(log_seq) FROM attempts"),
        2,
        "chunk 4 left a gap, so only 2 is acknowledged"
    );
    rig.logs(
        &a,
        &[chunk(2, "two\n"), chunk(3, "three\n"), chunk(4, "four\n")],
    )
    .await;
    let page = rig
        .coordinator
        .logs(&operator(), a.job, 1, 1024)
        .await
        .unwrap();
    let text: String = page.chunks.iter().map(|c| c.data.as_str()).collect();
    assert_eq!(text, "two\nthree\nfour\n");
    assert_eq!(page.next_cursor, 4);
}

#[tokio::test]
async fn a_torn_last_line_after_a_crash_is_ignored_and_the_runner_can_resend_it() {
    let rig = rig_on_blobs().await;
    let a = rig.start(request("a", &[])).await;
    rig.logs(&a, &[chunk(1, "one\n"), chunk(2, "two\n")]).await;
    let dir = with_blobs(&rig).join("logs");
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut bytes = std::fs::read(&file).unwrap();
    bytes.truncate(bytes.len() - 5);
    std::fs::write(&file, bytes).unwrap();
    let page = rig
        .coordinator
        .logs(&operator(), a.job, 0, 1024)
        .await
        .unwrap();
    let text: String = page.chunks.iter().map(|c| c.data.as_str()).collect();
    assert_eq!(text, "one\n");
}

#[tokio::test]
async fn without_blob_dir_everything_stays_under_state_dir() {
    let rig = rig().await;
    let a = rig.start(request("a", &[])).await;
    rig.logs(&a, &[chunk(1, "one\n")]).await;
    let state = rig.coordinator.config().server.state_dir.clone();
    assert_eq!(std::fs::read_dir(state.join("logs")).unwrap().count(), 1);
    assert_eq!(journal_rows(&rig, "SELECT COUNT(*) FROM logs"), 0);
    assert_eq!(rig.coordinator.staging_dir(), state.join("staging"));
}

#[tokio::test]
async fn staging_and_artifacts_follow_blob_dir() {
    let rig = rig_on_blobs().await;
    let state = rig.coordinator.config().server.state_dir.clone();
    assert_eq!(
        rig.coordinator.staging_dir(),
        with_blobs(&rig).join("staging")
    );
    let a = rig.start(request("a", &[("out", true)])).await;
    let bytes = b"result";
    assert_eq!(rig.upload(&a, &digest(bytes), bytes).await, StatusCode::OK);
    let mut report = a.exited(&rig, 0);
    report.artifacts = vec![info("a1", "out", bytes)];
    assert_eq!(rig.report(&a, &report).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    let id = attempt_id(&rig, &a);
    assert!(with_blobs(&rig).join("artifacts").join(&id).is_dir());
    assert!(!state.join("artifacts").exists());
}
