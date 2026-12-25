#[path = "common/runner_rig.rs"]
mod rig;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::commands::bus_lines;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::{Hardware, StorageDevice, StorageKind};
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{Bus, DepotConfig};
use busfactory_depot_core::drive_life::{Basis, DriveKind, Outlook, RatingSource, DAY_MS};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::io_attribution::DiskRate;
use busfactory_depot_core::ResourceRequest;
use rig::{rig_with, Rig};
use serde_json::Value;

const IMAGE: &str =
    "registry.local/smartctl@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TB: u64 = 1_000_000_000_000;

#[derive(Default)]
struct Reader {
    asked: Mutex<Vec<(String, Vec<String>)>>,
    written_units: Mutex<u64>,
    broken: Mutex<bool>,
    recorded: Mutex<bool>,
}

fn fixture(name: &str) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/../busfactory-depot-core/tests/data/smartctl/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap()
}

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

    async fn read_drives(&self, image: &str, devices: &[String]) -> Result<String, String> {
        self.asked
            .lock()
            .unwrap()
            .push((image.to_owned(), devices.to_vec()));
        if *self.broken.lock().unwrap() {
            return Err("image not found".into());
        }
        if *self.recorded.lock().unwrap() {
            let names = [
                "real_hdd_st500lm021.json",
                "real_ssd_850_evo.json",
                "real_ssd_870_evo.json",
                "real_iscsi_lun.json",
                "real_nvme_kingston.json",
            ];
            return Ok(names
                .iter()
                .map(|name| serde_json::to_string(&fixture(name)).unwrap() + "\n")
                .collect::<Vec<_>>()
                .join("\n"));
        }
        let mut nvme = fixture("nvme.json");
        nvme["nvme_smart_health_information_log"]["data_units_written"] =
            (*self.written_units.lock().unwrap()).into();
        let lines = [nvme, fixture("virtual_virtio.json")];
        Ok(lines
            .iter()
            .map(|doc| serde_json::to_string(doc).unwrap())
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

fn storage() -> Hardware {
    Hardware {
        storage: vec![
            StorageDevice {
                name: "nvme0n1".into(),
                kind: Some(StorageKind::Nvme),
                bytes: Some(1_000_204_886_016),
            },
            StorageDevice {
                name: "vda".into(),
                kind: None,
                bytes: Some(64 * 1024 * 1024 * 1024),
            },
        ],
        ..Hardware::default()
    }
}

async fn on(change: impl FnOnce(&mut Bus)) -> (Rig, Arc<Reader>) {
    let rig = rig_with(|config, _| {
        config.fleet.smartctl_image = Some(IMAGE.into());
        let mut bus = Bus {
            drive_counters: true,
            ..Bus::default()
        };
        change(&mut bus);
        config.buses.insert("w1".into(), bus);
    })
    .await;
    let reader = Arc::new(Reader::default());
    *reader.written_units.lock().unwrap() = 12_345_678;
    attach(&rig.coordinator, &reader);
    (rig, reader)
}

fn attach(coordinator: &Coordinator, reader: &Arc<Reader>) {
    let mut buses: BTreeMap<String, Arc<dyn BusDocker>> = BTreeMap::new();
    buses.insert("w1".into(), reader.clone());
    coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 1,
            fleet_repos: Vec::new(),
        },
    });
    coordinator.report_hardware("w1", storage());
}

async fn drives(rig: &Rig) -> Vec<busfactory_depot_core::drive_life::DriveLife> {
    rig.coordinator
        .buses()
        .await
        .drive_life
        .remove("w1")
        .unwrap_or_default()
}

#[tokio::test]
async fn a_bus_that_switched_it_on_is_read_through_its_engine_and_shows_each_disk_764() {
    let (rig, reader) = on(|_| {}).await;
    rig.coordinator.read_drives().await;
    let asked = reader.asked.lock().unwrap().clone();
    assert_eq!(
        asked,
        vec![(
            IMAGE.to_owned(),
            vec!["/dev/nvme0n1".to_owned(), "/dev/vda".to_owned()]
        )]
    );
    let found = drives(&rig).await;
    assert_eq!(found.len(), 2);
    let nvme = &found[0];
    assert_eq!(nvme.device, "nvme0n1");
    assert_eq!(nvme.kind, DriveKind::Nvme);
    assert_eq!(nvme.written_bytes, Some(6_320_987_136_000));
    assert_eq!(nvme.rating_tbw_tb, Some(600.0));
    assert!(nvme.rating_url.as_deref().unwrap().starts_with("https://"));
    match &nvme.outlook {
        Outlook::Years {
            mean,
            sd,
            basis,
            rating,
        } => {
            assert!(*mean > 40.0 && *mean < 50.0, "{mean}");
            assert_eq!(*sd, None);
            assert_eq!(*basis, Basis::Lifetime);
            assert_eq!(*rating, RatingSource::Table);
        }
        other => panic!("{other:?}"),
    }
    let virtual_disk = &found[1];
    assert_eq!(virtual_disk.kind, DriveKind::Virtual);
    assert_eq!(virtual_disk.outlook, Outlook::NotAvailable);
    assert_eq!(virtual_disk.written_bytes, None);
}

#[tokio::test]
async fn a_bus_that_did_not_switch_it_on_is_never_read_and_shows_nothing_764() {
    let rig = rig_with(|config, _| {
        config.fleet.smartctl_image = Some(IMAGE.into());
        config.buses.insert("w1".into(), Bus::default());
    })
    .await;
    let reader = Arc::new(Reader::default());
    attach(&rig.coordinator, &reader);
    rig.coordinator.read_drives().await;
    assert!(reader.asked.lock().unwrap().is_empty());
    let reply = rig.coordinator.buses().await;
    assert!(reply.drive_life.is_empty());
    let json = serde_json::to_value(&reply).unwrap();
    assert!(json.get("drive_life").is_none(), "{json}");
    assert_eq!(bus_lines(&reply).len(), 2);
}

#[tokio::test]
async fn without_a_smartctl_image_nothing_is_started_764() {
    let rig = rig_with(|config, _| {
        config.buses.insert(
            "w1".into(),
            Bus {
                drive_counters: true,
                ..Bus::default()
            },
        );
    })
    .await;
    let reader = Arc::new(Reader::default());
    attach(&rig.coordinator, &reader);
    rig.coordinator.read_drives().await;
    assert!(reader.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_drives_are_read_once_a_day_764() {
    let (rig, reader) = on(|_| {}).await;
    rig.coordinator.read_drives().await;
    rig.clock.advance(DAY_MS - 1);
    rig.coordinator.read_drives().await;
    assert_eq!(reader.asked.lock().unwrap().len(), 1);
    rig.clock.advance(1);
    rig.coordinator.read_drives().await;
    assert_eq!(reader.asked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn four_weeks_of_daily_readings_give_the_weekly_average_and_spread_764() {
    let (rig, reader) = on(|_| {}).await;
    for day in 0..=28u64 {
        *reader.written_units.lock().unwrap() = 12_345_678 + day * (TB / 512_000);
        rig.coordinator.read_drives().await;
        rig.clock.advance(DAY_MS);
    }
    let found = drives(&rig).await;
    match &found[0].outlook {
        Outlook::Years {
            mean, sd, basis, ..
        } => {
            let weekly_tb = 7.0;
            let left_tb = 600.0 - 6.320_987_136 - 28.0;
            let wanted = left_tb / weekly_tb / (365.25 / 7.0);
            assert!((mean - wanted).abs() < 0.01, "{mean} vs {wanted}");
            assert!(sd.unwrap() < 0.01, "{sd:?}");
            assert_eq!(*basis, Basis::Weekly);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_rating_in_the_config_wins_over_the_table_764() {
    let (rig, _) = on(|bus| {
        bus.drive_tbw.insert("nvme0n1".into(), 1200.0);
    })
    .await;
    rig.coordinator.read_drives().await;
    let found = drives(&rig).await;
    assert_eq!(found[0].rating_tbw_tb, Some(1200.0));
    assert!(found[0].rating_url.is_none());
    assert!(matches!(
        found[0].outlook,
        Outlook::Years {
            rating: RatingSource::Config,
            ..
        }
    ));
}

#[tokio::test]
async fn a_reader_that_fails_is_audited_and_shows_nothing_764() {
    let (rig, reader) = on(|_| {}).await;
    *reader.broken.lock().unwrap() = true;
    rig.coordinator.read_drives().await;
    assert!(drives(&rig).await.is_empty());
    let audit = rig.coordinator.audit_since(0).unwrap();
    let entry = audit
        .iter()
        .find(|e| e.kind == "drive_read_failed")
        .expect("an audit entry");
    assert_eq!(entry.subject, "w1");
    assert!(entry.detail.to_string().contains("image not found"));
}

fn opened(state: &std::path::Path, clock: &Arc<FakeClock>) -> Arc<Coordinator> {
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus(
        "w1",
        ResourceRequest {
            nano_cpus: 4_000_000_000,
            memory_bytes: 8 << 30,
        },
    );
    let mut config = DepotConfig::default();
    config.server.state_dir = state.to_path_buf();
    config.fleet.smartctl_image = Some(IMAGE.into());
    config.buses.insert(
        "w1".into(),
        Bus {
            drive_counters: true,
            ..Bus::default()
        },
    );
    Coordinator::open(config, None, backend, clock.clone()).unwrap()
}

#[tokio::test]
async fn the_numbers_survive_a_restart_and_are_not_read_again_within_the_day_764() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(100 * DAY_MS));
    let first = Arc::new(Reader::default());
    *first.written_units.lock().unwrap() = 12_345_678;
    {
        let coordinator = opened(dir.path(), &clock);
        attach(&coordinator, &first);
        coordinator.read_drives().await;
    }
    let coordinator = opened(dir.path(), &clock);
    let quiet = Arc::new(Reader::default());
    attach(&coordinator, &quiet);
    coordinator.read_drives().await;
    assert!(quiet.asked.lock().unwrap().is_empty());
    let found = coordinator.buses().await.drive_life.remove("w1").unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].written_bytes, Some(6_320_987_136_000));
    assert_eq!(first.asked.lock().unwrap().len(), 1);
    clock.advance(DAY_MS);
    *quiet.written_units.lock().unwrap() = 12_345_678 + 1_953_125;
    coordinator.read_drives().await;
    assert_eq!(quiet.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_rates_of_a_disk_ride_along_while_the_drive_is_on_the_list_764() {
    let (rig, _) = on(|_| {}).await;
    rig.coordinator.report_disk_rates(
        "w1",
        vec![DiskRate {
            device: "nvme0n1".into(),
            read_bytes_per_s: 1000,
            write_bytes_per_s: 2000,
            read_ops_per_s: 3,
            write_ops_per_s: 4,
        }],
    );
    rig.coordinator.read_drives().await;
    let found = drives(&rig).await;
    assert_eq!(found[0].rate.as_ref().unwrap().write_bytes_per_s, 2000);
    assert!(found[1].rate.is_none());
}

#[tokio::test]
async fn buses_json_and_the_text_listing_show_the_numbers_and_never_a_serial_764() {
    let (rig, _) = on(|_| {}).await;
    rig.coordinator.read_drives().await;
    let token = std::fs::read_to_string(
        rig.coordinator
            .config()
            .server
            .state_dir
            .join("client.token"),
    )
    .unwrap();
    let reply = rig
        .http
        .get(format!("{}/v1/buses", rig.url))
        .bearer_auth(token.trim())
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    let body = reply.text().await.unwrap();
    assert!(!body.contains("TESTSERIAL"), "{body}");
    let json: Value = serde_json::from_str(&body).unwrap();
    let disk = &json["drive_life"]["w1"][0];
    assert_eq!(disk["device"], "nvme0n1");
    assert_eq!(disk["outlook"]["state"], "years");
    assert_eq!(disk["wear_percent"], 3);
    assert_eq!(
        json["drive_life"]["w1"][1]["outlook"]["state"],
        "not_available"
    );
    let lines = bus_lines(&rig.coordinator.buses().await).join("\n");
    assert!(lines.contains("nvme0n1"), "{lines}");
    assert!(lines.contains("years"), "{lines}");
    assert!(lines.contains("not available"), "{lines}");
    assert!(!lines.contains("TESTSERIAL"), "{lines}");
}

#[test]
fn the_reader_container_has_only_the_disks_read_only_and_no_network_764() {
    let body = busfactory_depot::cleanup_docker::smartctl_container(
        IMAGE,
        &["/dev/nvme0n1".to_owned(), "/dev/sda".to_owned()],
    );
    let host = body.host_config.unwrap();
    assert_eq!(body.image.as_deref(), Some(IMAGE));
    assert_eq!(host.network_mode.as_deref(), Some("none"));
    assert_eq!(host.readonly_rootfs, Some(true));
    assert_ne!(host.privileged, Some(true));
    assert!(host.binds.is_none_or(|binds| binds.is_empty()));
    let devices = host.devices.unwrap();
    assert_eq!(devices.len(), 2);
    for device in &devices {
        assert_eq!(device.cgroup_permissions.as_deref(), Some("r"));
        assert_eq!(device.path_on_host, device.path_in_container);
    }
    assert_eq!(host.cap_drop, Some(vec!["ALL".to_owned()]));
    let command = body.cmd.unwrap().join(" ");
    assert!(command.contains("smartctl"), "{command}");
    assert!(command.contains("--json"), "{command}");
    assert!(!command.contains("docker.sock"), "{command}");
}

#[test]
fn a_device_name_that_is_not_a_plain_disk_is_never_passed_in_764() {
    let body = busfactory_depot::cleanup_docker::smartctl_container(
        IMAGE,
        &[
            "/dev/../etc/shadow".to_owned(),
            "/dev/sda; reboot".to_owned(),
            "/dev/sdb".to_owned(),
        ],
    );
    let devices = body.host_config.unwrap().devices.unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].path_on_host.as_deref(), Some("/dev/sdb"));
}

#[tokio::test]
async fn the_output_of_the_reader_for_five_recorded_drives_is_five_disks_and_no_serial_764() {
    let (rig, reader) = on(|_| {}).await;
    *reader.recorded.lock().unwrap() = true;
    let names = ["sda", "sdb", "sdc", "sdd", "nvme0n1"];
    rig.coordinator.report_hardware(
        "w1",
        Hardware {
            storage: names
                .iter()
                .map(|name| StorageDevice {
                    name: (*name).into(),
                    kind: None,
                    bytes: Some(TB),
                })
                .collect(),
            ..Hardware::default()
        },
    );
    rig.coordinator.read_drives().await;
    let found = drives(&rig).await;
    let seen: Vec<(&str, DriveKind)> = found.iter().map(|d| (d.device.as_str(), d.kind)).collect();
    assert_eq!(
        seen,
        vec![
            ("sda", DriveKind::Hdd),
            ("sdb", DriveKind::Ssd),
            ("sdc", DriveKind::Ssd),
            ("sdd", DriveKind::Virtual),
            ("nvme0n1", DriveKind::Nvme),
        ]
    );
    assert_eq!(found[0].outlook, Outlook::HardDisk);
    assert_eq!(found[3].outlook, Outlook::NotAvailable);
    let json = serde_json::to_string(&rig.coordinator.buses().await).unwrap();
    assert!(!json.contains("EXAMPLE"), "{json}");
}
