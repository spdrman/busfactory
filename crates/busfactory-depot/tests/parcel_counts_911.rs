#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::report::FinalReport;
use busfactory_depot_core::PassengerState;
use clap::Parser;
use reqwest::StatusCode;
use rig::{digest, info, request, rig, Rig, Trip};
use serde_json::json;

async fn ended_with_files(
    rig: &Rig,
    globs: &[(&str, bool)],
    names: &[&str],
    counts: serde_json::Value,
) -> Trip {
    let a = rig.start(request("a", globs)).await;
    let mut report = a.exited(rig, 0);
    for (n, name) in names.iter().enumerate() {
        let bytes = format!("file {n}").into_bytes();
        assert_eq!(
            rig.upload(&a, &digest(&bytes), &bytes).await,
            StatusCode::OK
        );
        report
            .parcels
            .push(info(&format!("a{}", n + 1), name, &bytes));
    }
    let mut sent = serde_json::to_value(&report).unwrap();
    sent["parcel_counts"] = counts;
    let sent: FinalReport = serde_json::from_value(sent).unwrap();
    assert_eq!(rig.report(&a, &sent).await, StatusCode::OK);
    rig.finish(&a, 0).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Succeeded);
    a
}

async fn fetch(rig: &Rig, a: &Trip, into: &Path) -> u8 {
    let cli = DepotCli::try_parse_from([
        "depot",
        "parcels",
        "fetch",
        "--output",
        &into.display().to_string(),
        &a.passenger.to_string(),
    ])
    .unwrap();
    let action: Action = cli.action.unwrap();
    let sessions = tempfile::tempdir().unwrap();
    run_with(
        action,
        &DepotConfig::default(),
        &rig.client(),
        false,
        sessions.path(),
    )
    .await
}

#[tokio::test]
async fn the_parcel_list_says_how_many_files_each_glob_matched_and_how_many_were_kept_911() {
    let rig = rig().await;
    let a = ended_with_files(
        &rig,
        &[("out/**", false)],
        &["out/a", "out/b", "out/c"],
        json!([{"glob": "out/**", "matched": 1312, "kept": 3}]),
    )
    .await;
    let list = serde_json::to_value(rig.client().parcels(a.passenger).await.unwrap()).unwrap();
    assert_eq!(
        list["counts"],
        json!([{"glob": "out/**", "matched": 1312, "kept": 3}]),
        "{list}"
    );
}

#[tokio::test]
async fn the_kept_count_is_what_arrived_whole_not_what_the_runner_claimed_911() {
    let rig = rig().await;
    let a = ended_with_files(
        &rig,
        &[("out/**", false)],
        &["out/a", "out/b"],
        json!([{"glob": "out/**", "matched": 5, "kept": 5}]),
    )
    .await;
    let list = serde_json::to_value(rig.client().parcels(a.passenger).await.unwrap()).unwrap();
    assert_eq!(
        list["counts"],
        json!([{"glob": "out/**", "matched": 5, "kept": 2}]),
        "{list}"
    );
}

#[tokio::test]
async fn fetch_still_brings_what_was_kept_but_does_not_exit_zero_when_files_were_cut_911() {
    let rig = rig().await;
    let a = ended_with_files(
        &rig,
        &[("out/**", false)],
        &["out/a", "out/b", "out/c"],
        json!([{"glob": "out/**", "matched": 1312, "kept": 3}]),
    )
    .await;
    let into = tempfile::tempdir().unwrap();
    let code = fetch(&rig, &a, into.path()).await;
    assert!(into.path().join("out/c").exists());
    assert_ne!(
        code, 0,
        "1312 matched and 3 kept must not look like a clean fetch"
    );
}

#[tokio::test]
async fn fetch_of_a_whole_set_exits_zero_911() {
    let rig = rig().await;
    let a = ended_with_files(
        &rig,
        &[("out/**", false)],
        &["out/a", "out/b"],
        json!([{"glob": "out/**", "matched": 2, "kept": 2}]),
    )
    .await;
    let into = tempfile::tempdir().unwrap();
    assert_eq!(fetch(&rig, &a, into.path()).await, 0);
    assert!(into.path().join("out/b").exists());
}

#[tokio::test]
async fn a_report_from_a_runner_that_counts_nothing_still_fetches_clean_911() {
    let rig = rig().await;
    let a = ended_with_files(&rig, &[("out/**", false)], &["out/a"], json!([])).await;
    let into = tempfile::tempdir().unwrap();
    assert_eq!(fetch(&rig, &a, into.path()).await, 0);
}
