use std::path::PathBuf;

use busfactory_devq_core::api::{
    ListPage, LogPage, RetryResponse, SubmitResponse, WaitResponse, WorkersResponse,
};
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::defaults::{PoolDefaults, SHIPPED};
use busfactory_devq_core::report::{
    report_line, verify_report_line, FinalReport, LogAck, LogChunk, RunnerManifest, ATTEMPT_ENV,
    CA_SECRET_PATH, PROTOCOL_HEADER, PROTOCOL_VERSION, REPORT_LINE_PREFIX, RUNNER_API, RUNNER_PATH,
    TOKEN_SECRET_PATH, URL_ENV,
};
use busfactory_devq_core::snapshot::SnapshotManifest;
use busfactory_devq_core::{DevqError, JobRequest, JobState, JobStatus};
use serde::de::DeserializeOwned;
use serde::Serialize;

const REPORT_TOKEN: &str = "lexicon-fixture-token-0000";

fn corpus(rel: &str) -> String {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../../fixtures/lexicon-0.4.1",
        rel,
    ]
    .iter()
    .collect();
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn reads_and_writes_the_same_bytes<T: Serialize + DeserializeOwned>(name: &str) {
    let text = corpus(&format!("devq-api/{name}.json"));
    let value: T = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(
        serde_json::to_string_pretty(&value).unwrap() + "\n",
        text,
        "{name} no longer writes what 0.4.1 wrote"
    );
}

#[test]
fn every_api_body_of_0_4_1_still_reads_and_writes_the_same_bytes() {
    reads_and_writes_the_same_bytes::<JobRequest>("job_request");
    reads_and_writes_the_same_bytes::<JobStatus>("job_status");
    reads_and_writes_the_same_bytes::<SubmitResponse>("submit_response");
    reads_and_writes_the_same_bytes::<ListPage>("list_page");
    reads_and_writes_the_same_bytes::<WorkersResponse>("workers_response");
    reads_and_writes_the_same_bytes::<FinalReport>("final_report");
    reads_and_writes_the_same_bytes::<RunnerManifest>("runner_manifest");
    reads_and_writes_the_same_bytes::<SnapshotManifest>("snapshot_manifest");
    reads_and_writes_the_same_bytes::<DevqError>("error");
    reads_and_writes_the_same_bytes::<LogAck>("log_ack");
    reads_and_writes_the_same_bytes::<LogChunk>("log_chunk");
    reads_and_writes_the_same_bytes::<LogPage>("log_page");
    reads_and_writes_the_same_bytes::<RetryResponse>("retry_response");
    reads_and_writes_the_same_bytes::<WaitResponse>("wait_response");
    reads_and_writes_the_same_bytes::<Vec<JobState>>("job_states");
}

#[test]
fn the_job_state_strings_are_the_ones_0_4_1_wrote() {
    let states: Vec<String> = serde_json::from_str(&corpus("devq-api/job_states.json")).unwrap();
    let now: Vec<String> = JobState::ALL
        .iter()
        .map(|s| {
            serde_json::to_value(s)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(now, states);
}

#[test]
fn a_signed_report_line_of_0_4_1_still_verifies_and_is_still_written_the_same() {
    let line = corpus("report-line.txt");
    let report = verify_report_line(REPORT_TOKEN, &line).expect("the 0.4.1 line verifies");
    let golden: FinalReport = serde_json::from_str(&corpus("devq-api/final_report.json")).unwrap();
    assert_eq!(report, golden);
    assert_eq!(report_line(REPORT_TOKEN, &golden), line.trim_end());
    assert!(verify_report_line("another-token", &line).is_none());
}

#[test]
fn the_runner_contract_strings_are_the_ones_images_in_the_field_read() {
    assert_eq!(URL_ENV, "DEVQ_COORDINATOR_URL");
    assert_eq!(ATTEMPT_ENV, "DEVQ_ATTEMPT_ID");
    assert_eq!(TOKEN_SECRET_PATH, "/run/secrets/devq-token");
    assert_eq!(CA_SECRET_PATH, "/run/secrets/devq-ca");
    assert_eq!(RUNNER_PATH, "/usr/local/bin/devq-runner");
    assert_eq!(RUNNER_API, "/v1/runner/attempts");
    assert_eq!(PROTOCOL_HEADER, "devq-protocol");
    assert_eq!(PROTOCOL_VERSION, 2);
    assert_eq!(REPORT_LINE_PREFIX, "devq-report ");
}

#[test]
fn a_pool_config_of_0_4_1_still_loads() {
    let config = DevqConfig::parse(&corpus("pool-config.toml")).unwrap();
    assert_eq!(config.pool.name, "lexfix");
    assert_eq!(config.pool.node_label, "devq.enabled=true");
    assert_eq!(config.pool.expected_workers, ["bus-alpha"]);
    assert_eq!(config.nodes.len(), 2);
    assert!(config.images.contains_key("rust"));
}

#[test]
fn the_shipped_pool_defaults_of_0_4_1_are_the_ones_in_the_corpus_and_still_load() {
    assert_eq!(SHIPPED, corpus("pool-defaults.toml"));
    let defaults: PoolDefaults = toml::from_str(&corpus("pool-defaults.toml")).unwrap();
    assert_eq!(defaults.routes.len(), 4);
    assert_eq!(defaults.routes[0].pattern, "cargo test*");
}
