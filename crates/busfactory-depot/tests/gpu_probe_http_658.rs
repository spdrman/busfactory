#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot::commands::probe;
use busfactory_depot::gpu_probe::CardQuery;
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::{GpuProbe, LoadReport};
use rig::{request, rig, rig_with};

const CALM: BusLoad = BusLoad {
    cpu_pct: 3,
    io_pct: 2,
    memory_pct: 1,
    load1_x100: 100,
    cpu_busy_pct: None,
};

fn failing(why: &str) -> GpuProbe {
    GpuProbe {
        cards: Vec::new(),
        error: Some(why.into()),
    }
}

fn healthy(cards: &[&str]) -> GpuProbe {
    GpuProbe {
        cards: cards.iter().map(|c| (*c).into()).collect(),
        error: None,
    }
}

#[tokio::test]
async fn an_operator_probe_that_fails_marks_the_bus_unhealthy_over_http_and_the_next_pass_clears_it(
) {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 1);
    rig.tick().await;
    let why = "the card query failed: Driver/library version mismatch";
    rig.client()
        .report_load("w1", &CALM, Some(failing(why)))
        .await
        .unwrap();
    rig.tick().await;
    assert_eq!(
        rig.coordinator.buses().await.buses[0]
            .gpus
            .unhealthy
            .as_deref(),
        Some(why)
    );
    rig.client()
        .report_load("w1", &CALM, Some(healthy(&["GPU-4f2a"])))
        .await
        .unwrap();
    rig.tick().await;
    assert_eq!(rig.coordinator.buses().await.buses[0].gpus.unhealthy, None);
}

#[tokio::test]
async fn too_few_cards_over_http_is_unhealthy_with_the_counts() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 2);
    rig.tick().await;
    rig.client()
        .report_load("w1", &CALM, Some(healthy(&["GPU-4f2a"])))
        .await
        .unwrap();
    rig.tick().await;
    let said = rig.coordinator.buses().await.buses[0]
        .gpus
        .unhealthy
        .clone()
        .unwrap();
    assert!(said.contains("1 of 2"), "{said}");
}

#[tokio::test]
async fn a_runner_token_cannot_report_a_gpu_probe() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 1);
    let a = rig.start(request("r", &[])).await;
    let url = format!("{}/v1/buses/w1/load", rig.url);
    let body = serde_json::to_vec(&LoadReport {
        load: CALM,
        mem_available_bytes: None,
        disk_free_bytes: None,
        disk_total_bytes: None,
        host_disk_free_bytes: None,
        host_disk_total_bytes: None,
        gpu: Some(failing("forged")),
        hardware: None,
        io_top: None,
        disk_rates: Vec::new(),
    })
    .unwrap();
    let status = rig.send(reqwest::Method::POST, url, &a.token, body).await;
    assert!(status.is_client_error(), "{status}");
    rig.tick().await;
    assert_eq!(rig.coordinator.buses().await.buses[0].gpus.unhealthy, None);
}

const CI_TOKEN: &str = "ci-token-0123456789abcdef";

async fn rig_with_a_non_operator_token() -> rig::Rig {
    rig_with(|config, _| {
        let state = &config.server.state_dir;
        std::fs::create_dir_all(state).unwrap();
        let file = state.join("tokens.json");
        let tokens = serde_json::json!({"tokens": [
            {"principal": "local", "token": "operator-token-0123456789abcdef", "operator": true},
            {"principal": "ci", "token": CI_TOKEN, "operator": false},
        ]});
        std::fs::write(&file, tokens.to_string()).unwrap();
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o600);
        std::fs::set_permissions(&file, perms).unwrap();
    })
    .await
}

#[tokio::test]
async fn a_client_token_that_is_not_an_operator_is_stopped_by_the_operator_check_alone() {
    let rig = rig_with_a_non_operator_token().await;
    rig.backend.set_gpus("w1", 1);
    rig.tick().await;
    let url = format!("{}/v1/buses/w1/load", rig.url);
    let body = serde_json::to_vec(&LoadReport {
        load: CALM,
        mem_available_bytes: None,
        disk_free_bytes: None,
        disk_total_bytes: None,
        host_disk_free_bytes: None,
        host_disk_total_bytes: None,
        gpu: Some(failing("forged by a client token")),
        hardware: None,
        io_top: None,
        disk_rates: Vec::new(),
    })
    .unwrap();
    let status = rig.send(reqwest::Method::POST, url, CI_TOKEN, body).await;
    assert_eq!(status, reqwest::StatusCode::FORBIDDEN);
    rig.tick().await;
    assert_eq!(rig.coordinator.buses().await.buses[0].gpus.unhealthy, None);
}

struct Cards(Option<&'static str>);

struct TimesOut;

#[async_trait]
impl CardQuery for TimesOut {
    async fn list(&self) -> Result<String, String> {
        Err("the card query failed: no answer in 120s".to_owned())
    }
}

#[async_trait]
impl CardQuery for Cards {
    async fn list(&self) -> Result<String, String> {
        match self.0 {
            Some(text) => Ok(text.to_owned()),
            None => std::future::pending().await,
        }
    }
}

fn proc_with_calm_load() -> tempfile::TempDir {
    let proc = tempfile::tempdir().unwrap();
    std::fs::create_dir(proc.path().join("pressure")).unwrap();
    for file in ["io", "cpu", "memory"] {
        std::fs::write(
            proc.path().join("pressure").join(file),
            "some avg10=2.00 avg60=0.00 avg300=0.00 total=1\n",
        )
        .unwrap();
    }
    std::fs::write(proc.path().join("loadavg"), "1.00 1.00 1.00 1/100 9\n").unwrap();
    proc
}

#[tokio::test]
async fn a_card_query_that_never_answers_does_not_hold_the_load_report_back_658() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 1);
    rig.tick().await;
    let proc = proc_with_calm_load();
    let stuck = Cards(None);
    let client = rig.client();
    let ran = tokio::time::timeout(
        Duration::from_millis(2500),
        probe(&client, "w1", proc.path(), 1, false, Some((&stuck, 1))),
    )
    .await;
    assert!(ran.is_err(), "the loop keeps running");
    rig.tick().await;
    let bus = rig.coordinator.buses().await.buses.remove(0);
    assert_eq!(bus.load.map(|l| l.io_pct), Some(2));
    assert_eq!(bus.gpus.unhealthy, None);
}

#[tokio::test]
async fn a_card_answer_that_comes_after_the_load_report_is_reported_on_its_own_658() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 2);
    rig.tick().await;
    let proc = proc_with_calm_load();
    let one_card = Cards(Some("GPU 0: NVIDIA GeForce RTX 4060 (UUID: GPU-4f2a)\n"));
    let client = rig.client();
    let _ = tokio::time::timeout(
        Duration::from_millis(1500),
        probe(&client, "w1", proc.path(), 1, false, Some((&one_card, 2))),
    )
    .await;
    rig.tick().await;
    let said = rig.coordinator.buses().await.buses[0]
        .gpus
        .unhealthy
        .clone()
        .unwrap();
    assert!(said.contains("1 of 2"), "{said}");
}

#[tokio::test]
async fn one_card_query_timeout_is_not_reported_but_two_in_a_row_are_658() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 1);
    rig.tick().await;
    let proc = proc_with_calm_load();
    let client = rig.client();
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        probe(&client, "w1", proc.path(), 1, false, Some((&TimesOut, 1))),
    )
    .await;
    rig.tick().await;
    assert_eq!(rig.coordinator.buses().await.buses[0].gpus.unhealthy, None);
    let _ = tokio::time::timeout(
        Duration::from_millis(2500),
        probe(&client, "w1", proc.path(), 1, false, Some((&TimesOut, 1))),
    )
    .await;
    rig.tick().await;
    let said = rig.coordinator.buses().await.buses[0]
        .gpus
        .unhealthy
        .clone()
        .unwrap();
    assert!(said.contains("no answer in"), "{said}");
}
