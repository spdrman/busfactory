#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_devq_core::worker::NodeLoad;
use busfactory_devq_core::{GpuProbe, LoadReport};
use rig::{request, rig};

const CALM: NodeLoad = NodeLoad {
    cpu_pct: 3,
    io_pct: 2,
    memory_pct: 1,
    load1_x100: 100,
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
async fn an_operator_probe_that_fails_marks_the_node_unhealthy_over_http_and_the_next_pass_clears_it() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 1);
    rig.tick().await;
    let why = "the card query failed: Driver/library version mismatch";
    rig.client().report_load("w1", &CALM, Some(failing(why))).await.unwrap();
    rig.tick().await;
    assert_eq!(rig.coordinator.workers().await.workers[0].gpus.unhealthy.as_deref(), Some(why));
    rig.client().report_load("w1", &CALM, Some(healthy(&["GPU-4f2a"]))).await.unwrap();
    rig.tick().await;
    assert_eq!(rig.coordinator.workers().await.workers[0].gpus.unhealthy, None);
}

#[tokio::test]
async fn too_few_cards_over_http_is_unhealthy_with_the_counts() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 2);
    rig.tick().await;
    rig.client().report_load("w1", &CALM, Some(healthy(&["GPU-4f2a"]))).await.unwrap();
    rig.tick().await;
    let said = rig.coordinator.workers().await.workers[0].gpus.unhealthy.clone().unwrap();
    assert!(said.contains("1 of 2"), "{said}");
}

#[tokio::test]
async fn a_runner_token_cannot_report_a_gpu_probe() {
    let rig = rig().await;
    rig.backend.set_gpus("w1", 1);
    let a = rig.start(request("r", &[])).await;
    let url = format!("{}/v1/workers/w1/load", rig.url);
    let body = serde_json::to_vec(&LoadReport {
        load: CALM,
        gpu: Some(failing("forged")),
    })
    .unwrap();
    let status = rig.send(reqwest::Method::POST, url, &a.token, body).await;
    assert!(status.is_client_error(), "{status}");
    rig.tick().await;
    assert_eq!(rig.coordinator.workers().await.workers[0].gpus.unhealthy, None);
}
