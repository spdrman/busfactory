#[path = "common/runner_rig.rs"]
mod rig;

use std::collections::BTreeMap;

use busfactory_depot::commands::probe;
use busfactory_depot_core::config::{DiskGroup, Node};
use rig::{rig_with, Rig};
use serde_json::Value;

async fn configured() -> Rig {
    rig_with(|config, _| {
        config.nodes.insert(
            "w1".into(),
            Node {
                labels: vec!["bench".into()],
                disk: Some("200GiB".into()),
                disk_group: Some("nas".into()),
                gpus: 1,
                work_volume: Some(BTreeMap::from([
                    ("type".to_string(), "nfs".to_string()),
                    ("o".to_string(), "addr=10.9.8.7,rw".to_string()),
                ])),
                ..Node::default()
            },
        );
        config
            .disk_groups
            .insert("nas".into(), DiskGroup { disk_slots: 2 });
        config.pool.node_engines.insert(
            "w1".into(),
            "unix:///run/depot-engines/w1-secret-path.sock".into(),
        );
        config.pool.max_io_pressure = 55;
        config.pool.max_cpu_pressure = 81;
        config.pool.max_memory_pressure = 33;
        config.pool.unreported_max_jobs = Some(3);
    })
    .await
}

fn state_file(rig: &Rig, name: &str) -> String {
    std::fs::read_to_string(rig.coordinator.config().server.state_dir.join(name))
        .unwrap()
        .trim()
        .to_owned()
}

async fn workers_json(rig: &Rig, token: &str) -> (reqwest::StatusCode, Value) {
    let reply = rig
        .http
        .get(format!("{}/v1/workers", rig.url))
        .bearer_auth(token)
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    let status = reply.status();
    let body =
        serde_json::from_slice::<Value>(&reply.bytes().await.unwrap()).unwrap_or(Value::Null);
    (status, body)
}

fn host_dirs() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let proc = root.path().join("proc");
    std::fs::create_dir_all(proc.join("pressure")).unwrap();
    std::fs::create_dir_all(proc.join("sys/kernel")).unwrap();
    for file in ["io", "cpu", "memory"] {
        std::fs::write(
            proc.join("pressure").join(file),
            "some avg10=2.00 avg60=0.00 avg300=0.00 total=1\n",
        )
        .unwrap();
    }
    std::fs::write(proc.join("loadavg"), "1.00 1.00 1.00 1/100 9\n").unwrap();
    std::fs::write(
        proc.join("cpuinfo"),
        "processor\t: 0\nmodel name\t: AMD Ryzen 9 7950X\ncpu cores\t: 1\nphysical id\t: 0\n",
    )
    .unwrap();
    std::fs::write(proc.join("meminfo"), "MemTotal:       2048 kB\n").unwrap();
    std::fs::write(proc.join("sys/kernel/osrelease"), "6.8.0-49-generic\n").unwrap();
    let block = root.path().join("sys/block/nvme0n1");
    std::fs::create_dir_all(block.join("queue")).unwrap();
    std::fs::write(block.join("queue/rotational"), "0\n").unwrap();
    std::fs::write(block.join("size"), "4096\n").unwrap();
    root
}

#[tokio::test]
async fn issue_724_the_guard_probe_sends_the_hardware_and_the_workers_api_shows_it() {
    let rig = configured().await;
    let host = host_dirs();
    let client = rig.client();
    probe(&client, "w1", &host.path().join("proc"), 1, true, None)
        .await
        .unwrap();
    let (status, json) = workers_json(&rig, &state_file(&rig, "client.token")).await;
    assert!(status.is_success(), "{status}");
    let hw = &json["workers"][0]["hardware"];
    assert_eq!(hw["cpu"]["model"], "AMD Ryzen 9 7950X", "{json}");
    assert_eq!(hw["memory"]["bytes"], 2048 * 1024, "{json}");
    assert_eq!(hw["kernel"], "6.8.0-49-generic", "{json}");
    assert_eq!(hw["storage"][0]["name"], "nvme0n1", "{json}");
    assert_eq!(hw["storage"][0]["kind"], "nvme", "{json}");
    assert!(hw["arch"].is_string(), "{json}");
}

#[tokio::test]
async fn issue_724_the_workers_api_sends_the_declared_node_without_secrets_and_the_pool_limits() {
    let rig = configured().await;
    let (_, json) = workers_json(&rig, &state_file(&rig, "client.token")).await;
    let declared = &json["workers"][0]["declared"];
    assert_eq!(declared["disk"], "200GiB", "{json}");
    assert_eq!(declared["disk_slots"], 2, "{json}");
    assert_eq!(declared["disk_group"], "nas", "{json}");
    assert_eq!(declared["work_volume"], "nfs", "{json}");
    assert_eq!(declared["engine_tunnel"], true, "{json}");
    assert_eq!(declared["gpus"], 1, "{json}");
    let text = json.to_string();
    assert!(!text.contains("w1-secret-path"), "{text}");
    assert!(!text.contains("10.9.8.7"), "{text}");
    let limits = &json["limits"];
    assert_eq!(limits["max_io_pressure"], 55, "{json}");
    assert_eq!(limits["max_cpu_pressure"], 81, "{json}");
    assert_eq!(limits["max_memory_pressure"], 33, "{json}");
    assert_eq!(limits["unreported_max_jobs"], 3, "{json}");
}

#[tokio::test]
async fn issue_724_the_load_token_can_send_hardware_and_nothing_else() {
    let rig = configured().await;
    let guard = state_file(&rig, "guard.token");
    let url = format!("{}/v1/workers/w1/load", rig.url);
    let body = serde_json::json!({
        "cpu_pct": 1, "io_pct": 1, "memory_pct": 1, "load1_x100": 1,
        "hardware": {"kernel": "6.1.0", "cpu": {"model": "Test CPU"}},
    });
    let status = rig
        .send(
            reqwest::Method::POST,
            url.clone(),
            &guard,
            serde_json::to_vec(&body).unwrap(),
        )
        .await;
    assert!(status.is_success(), "{status}");
    let (refused, _) = workers_json(&rig, &guard).await;
    assert!(refused.is_client_error(), "{refused}");
    let other = format!("{}/v1/jobs", rig.url);
    assert!(rig
        .send(reqwest::Method::POST, other, &guard, Vec::new())
        .await
        .is_client_error());
    let (_, json) = workers_json(&rig, &state_file(&rig, "client.token")).await;
    assert_eq!(
        json["workers"][0]["hardware"]["cpu"]["model"], "Test CPU",
        "{json}"
    );
}

#[tokio::test]
async fn issue_724_a_load_report_from_an_old_guard_without_hardware_is_still_taken() {
    let rig = configured().await;
    let guard = state_file(&rig, "guard.token");
    let url = format!("{}/v1/workers/w1/load", rig.url);
    let body = br#"{"cpu_pct":1,"io_pct":2,"memory_pct":3,"load1_x100":4}"#.to_vec();
    assert!(rig
        .send(reqwest::Method::POST, url, &guard, body)
        .await
        .is_success());
    let (_, json) = workers_json(&rig, &state_file(&rig, "client.token")).await;
    assert_eq!(json["workers"][0]["load"]["io_pct"], 2, "{json}");
    assert!(json["workers"][0]["hardware"].is_null(), "{json}");
}

#[tokio::test]
async fn issue_724_hardware_for_names_that_are_not_workers_cannot_fill_the_cap() {
    let rig = configured().await;
    let guard = state_file(&rig, "guard.token");
    let body = |model: &str| {
        serde_json::to_vec(&serde_json::json!({
            "cpu_pct": 1, "io_pct": 1, "memory_pct": 1, "load1_x100": 1,
            "hardware": {"cpu": {"model": model}},
        }))
        .unwrap()
    };
    for n in 0..300 {
        let url = format!("{}/v1/workers/fake-{n}/load", rig.url);
        rig.send(reqwest::Method::POST, url, &guard, body("Fake CPU"))
            .await;
    }
    rig.coordinator.reconcile().await.unwrap();
    let url = format!("{}/v1/workers/w1/load", rig.url);
    assert!(rig
        .send(reqwest::Method::POST, url, &guard, body("Real CPU"))
        .await
        .is_success());
    rig.coordinator.reconcile().await.unwrap();
    let (_, json) = workers_json(&rig, &state_file(&rig, "client.token")).await;
    assert_eq!(
        json["workers"][0]["hardware"]["cpu"]["model"], "Real CPU",
        "{json}"
    );
}
