#[path = "common/runner_rig.rs"]
mod rig;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::fleet_report::{build, FlagKind};
use busfactory_depot_core::api::{BusesResponse, FleetStatus, QueueResponse};
use busfactory_depot_core::bus::{Hardware, StorageDevice, StorageKind};
use busfactory_depot_core::config::Bus;
use busfactory_depot_core::drive_life::{prometheus_lines, DriveLife};
use rig::rig_with;
use serde_json::{json, Value};

const NOW: u64 = 1_000_000_000;

fn drive(device: &str, extra: Value) -> DriveLife {
    let mut base = json!({
        "device": device,
        "kind": "nvme",
        "read_at_ms": NOW,
        "read_bytes": 12_009_875_968_000u64,
        "written_bytes": 6_320_987_136_000u64,
        "read_ops": 345_678_901u64,
        "write_ops": 234_567_890u64,
        "wear_percent": 3,
        "power_on_hours": 4321,
        "healthy": true,
        "outlook": {"state": "years", "mean": 6.2, "sd": 1.1, "basis": "weekly", "rating": "table"},
    });
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    serde_json::from_value(base).unwrap()
}

fn virtual_drive() -> DriveLife {
    serde_json::from_value(json!({
        "device": "vda",
        "kind": "virtual",
        "read_at_ms": NOW,
        "outlook": {"state": "not_available"},
    }))
    .unwrap()
}

fn bus(host: &str) -> busfactory_depot_core::BusInfo {
    serde_json::from_value(json!({
        "id": host,
        "hostname": host,
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 17_179_869_184u64},
        "reserved": null,
        "observed_at_ms": NOW,
    }))
    .unwrap()
}

fn report_with(life: Vec<DriveLife>) -> busfactory_depot::fleet_report::FleetReport {
    let buses = BusesResponse {
        buses: vec![bus("w1")],
        observed_at_ms: NOW,
        backend_healthy: true,
        drive_life: BTreeMap::from([("w1".to_owned(), life)]),
        ..BusesResponse::default()
    };
    build(
        NOW,
        &buses,
        &QueueResponse::default(),
        &FleetStatus::default(),
        None,
        &[],
    )
}

#[test]
fn the_periodic_report_carries_each_disk_and_flags_a_failing_or_nearly_worn_one_764() {
    let report = report_with(vec![
        drive("nvme0n1", json!({})),
        drive("nvme1n1", json!({"healthy": false})),
        drive(
            "sda",
            json!({"outlook": {"state": "years", "mean": 0.4, "sd": 0.1, "basis": "weekly", "rating": "table"}}),
        ),
        virtual_drive(),
    ]);
    assert_eq!(report.buses[0].drives.len(), 4);
    let flagged: Vec<&str> = report
        .flags
        .iter()
        .filter(|f| f.kind == FlagKind::DriveWear)
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(flagged.len(), 2, "{flagged:?}");
    assert!(flagged
        .iter()
        .any(|m| m.contains("nvme1n1") && m.contains("health check")));
    assert!(flagged
        .iter()
        .any(|m| m.contains("sda") && m.contains("less than a year")));
    assert!(report
        .flags
        .iter()
        .filter(|f| f.kind == FlagKind::DriveWear)
        .all(|f| f.bus.as_deref() == Some("w1")));
}

#[test]
fn the_report_lines_show_the_years_and_say_not_available_for_a_virtual_disk_764() {
    let lines = report_with(vec![drive("nvme0n1", json!({})), virtual_drive()]).lines();
    let text = lines.join("\n");
    assert!(text.contains("nvme0n1"), "{text}");
    assert!(text.contains("6.2 ± 1.1 years"), "{text}");
    assert!(text.contains("vda"), "{text}");
    assert!(text.contains("not available"), "{text}");
}

#[test]
fn a_bus_without_drive_numbers_leaves_the_report_as_it_was_764() {
    let report = report_with(Vec::new());
    let json = serde_json::to_value(&report.buses[0]).unwrap();
    assert!(json.get("drives").is_none(), "{json}");
    assert!(report.flags.iter().all(|f| f.kind != FlagKind::DriveWear));
    assert!(!report.lines().join("\n").contains("drive"));
}

#[test]
fn the_metrics_have_a_gauge_per_number_and_none_for_what_a_disk_cannot_say_764() {
    let text = prometheus_lines("w1", &[drive("nvme0n1", json!({})), virtual_drive()]).join("\n");
    let label = r#"{bus="w1",device="nvme0n1"}"#;
    for (name, value) in [
        ("depot_drive_read_bytes_total", "12009875968000"),
        ("depot_drive_written_bytes_total", "6320987136000"),
        ("depot_drive_read_ops_total", "345678901"),
        ("depot_drive_write_ops_total", "234567890"),
        ("depot_drive_wear_percent", "3"),
        ("depot_drive_power_on_hours", "4321"),
        ("depot_drive_healthy", "1"),
        ("depot_drive_years_left", "6.2"),
        ("depot_drive_years_left_sd", "1.1"),
        ("depot_drive_warning", "0"),
    ] {
        assert!(
            text.contains(&format!("{name}{label} {value}")),
            "{name}: {text}"
        );
    }
    assert!(!text.contains("vda"), "{text}");
    assert!(!text.contains("TESTSERIAL"), "{text}");
}

#[test]
fn a_failing_disk_is_healthy_0_and_warning_1_and_a_disk_with_rates_exports_them_764() {
    let rate = json!({"device": "nvme0n1", "read_bytes_per_s": 1000, "write_bytes_per_s": 2000, "read_ops_per_s": 3, "write_ops_per_s": 4});
    let text = prometheus_lines(
        "w1",
        &[drive("nvme0n1", json!({"healthy": false, "rate": rate}))],
    )
    .join("\n");
    let label = r#"{bus="w1",device="nvme0n1"}"#;
    assert!(
        text.contains(&format!("depot_drive_healthy{label} 0")),
        "{text}"
    );
    assert!(
        text.contains(&format!("depot_drive_warning{label} 1")),
        "{text}"
    );
    assert!(
        text.contains(&format!("depot_drive_write_bytes_per_second{label} 2000")),
        "{text}"
    );
    assert!(
        text.contains(&format!("depot_drive_read_ops_per_second{label} 3")),
        "{text}"
    );
}

struct Reader(Mutex<u64>);

#[async_trait]
impl BusDocker for Reader {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(Vec::new())
    }
    async fn remove_image(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
    async fn remove_container(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
    async fn read_drives(&self, _image: &str, _devices: &[String]) -> Result<String, String> {
        let path = format!(
            "{}/../busfactory-depot-core/tests/data/smartctl/nvme.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        *self.0.lock().unwrap() += 1;
        Ok(serde_json::to_string(&doc).unwrap())
    }
}

#[tokio::test]
async fn the_metrics_endpoint_serves_the_disks_of_a_bus_that_switched_it_on_764() {
    let rig = rig_with(|config, _| {
        config.fleet.smartctl_image =
            Some(format!("registry.local/smartctl@sha256:{}", "a".repeat(64)));
        config.buses.insert(
            "w1".into(),
            Bus {
                drive_counters: true,
                ..Bus::default()
            },
        );
    })
    .await;
    let mut engines: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    engines.insert("w1".into(), Arc::new(Reader(Mutex::new(0))));
    rig.coordinator.set_janitor(Janitor {
        buses: engines,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: Vec::new(),
        },
    });
    rig.coordinator.report_hardware(
        "w1",
        Hardware {
            storage: vec![StorageDevice {
                name: "nvme0n1".into(),
                kind: Some(StorageKind::Nvme),
                bytes: Some(1_000_204_886_016),
            }],
            ..Hardware::default()
        },
    );
    rig.coordinator.read_drives().await;
    let token = std::fs::read_to_string(
        rig.coordinator
            .config()
            .server
            .state_dir
            .join("client.token"),
    )
    .unwrap();
    let body = rig
        .http
        .get(format!("{}/metrics", rig.url))
        .bearer_auth(token.trim())
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains(
            r#"depot_drive_written_bytes_total{bus="w1",device="nvme0n1"} 6320987136000"#
        ),
        "{body}"
    );
    assert!(
        body.contains("depot_queue_passengers") || body.contains("depot_bus_capacity_cpus"),
        "{body}"
    );
}
