#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use busfactory_depot::commands::{bus_lines, probe};
use busfactory_depot_core::bus::{BusLoad, LoadReport};
use busfactory_depot_core::clock::Clock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::io_attribution::{IoTop, IoUser};
use rig::{rig, rig_with, Rig};

const MIN: u64 = 60_000;

fn io(pct: u32) -> BusLoad {
    BusLoad {
        io_pct: pct,
        load1_x100: 100,
        ..BusLoad::default()
    }
}

fn top(users: Option<Vec<IoUser>>) -> IoTop {
    IoTop {
        read_bytes_per_s: 1_000_000,
        write_bytes_per_s: 41_000_000,
        users,
    }
}

fn writer() -> Vec<IoUser> {
    vec![IoUser {
        name: "system.slice/docker-ab12cd34ef56.scope".into(),
        read_bytes_per_s: 0,
        write_bytes_per_s: 40_000_000,
    }]
}

fn plateaus(rig: &Rig) -> Vec<serde_json::Value> {
    rig.coordinator
        .audit_since(0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "io_plateau")
        .map(|e| {
            assert_eq!(e.subject, "w1");
            e.detail
        })
        .collect()
}

fn keep_reporting(rig: &Rig, pct: u32, for_ms: u64) {
    rig.coordinator.report_load("w1", io(pct));
    for _ in 0..for_ms / 30_000 {
        rig.clock.advance(30_000);
        rig.coordinator.report_load("w1", io(pct));
    }
}

async fn plateau_started(rig: &Rig) {
    rig.tick().await;
    keep_reporting(rig, 20, 5 * MIN);
}

#[tokio::test]
async fn issue_735_two_high_reports_with_silence_between_them_are_no_plateau() {
    let rig = rig().await;
    rig.tick().await;
    rig.coordinator.report_load("w1", io(20));
    rig.clock.advance(10 * MIN);
    rig.coordinator.report_load("w1", io(20));
    assert!(plateaus(&rig).is_empty());
    keep_reporting(&rig, 20, 5 * MIN);
    assert_eq!(plateaus(&rig).len(), 1);
}

#[tokio::test]
async fn issue_735_pressure_over_the_percent_for_the_minutes_writes_one_io_plateau_started_entry() {
    let rig = rig().await;
    rig.tick().await;
    keep_reporting(&rig, 20, 4 * MIN);
    assert!(plateaus(&rig).is_empty());
    assert!(!rig.coordinator.sampling_io("w1"));
    rig.clock.advance(MIN);
    rig.coordinator.report_load("w1", io(20));
    rig.clock.advance(MIN);
    rig.coordinator.report_load("w1", io(22));
    let found = plateaus(&rig);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["state"], "started");
    assert!(rig.coordinator.sampling_io("w1"));
}

#[tokio::test]
async fn issue_735_the_plateau_ends_with_an_entry_that_carries_the_last_top() {
    let rig = rig().await;
    plateau_started(&rig).await;
    rig.coordinator.report_io_top("w1", top(Some(writer())));
    rig.clock.advance(30 * MIN);
    rig.coordinator.report_load("w1", io(2));
    assert!(rig.coordinator.sampling_io("w1"));
    rig.clock.advance(5 * MIN);
    rig.coordinator.report_load("w1", io(2));
    let found = plateaus(&rig);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[1]["state"], "ended");
    assert_eq!(
        found[1]["io_top"]["users"][0]["name"],
        "system.slice/docker-ab12cd34ef56.scope"
    );
    assert!(!rig.coordinator.sampling_io("w1"));
}

#[tokio::test]
async fn issue_735_a_bus_that_stops_reporting_mid_plateau_gets_an_end_entry_saying_why() {
    let rig = rig().await;
    plateau_started(&rig).await;
    rig.coordinator.report_io_top("w1", top(Some(writer())));
    let last_report = rig.clock.now_ms();
    rig.clock.advance(61_000);
    rig.tick().await;
    let found = plateaus(&rig);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[1]["state"], "ended");
    assert_eq!(found[1]["reason"], "reports_stopped");
    assert_eq!(found[1]["ended_ms"], last_report);
    assert_eq!(
        found[1]["io_top"]["users"][0]["name"],
        "system.slice/docker-ab12cd34ef56.scope"
    );
    assert!(!rig.coordinator.sampling_io("w1"));
}

#[tokio::test]
async fn issue_735_a_bus_that_reported_within_the_load_staleness_keeps_its_plateau() {
    let rig = rig().await;
    plateau_started(&rig).await;
    rig.clock.advance(60_000);
    rig.tick().await;
    assert_eq!(plateaus(&rig).len(), 1);
    assert!(rig.coordinator.sampling_io("w1"));
}

#[tokio::test]
async fn issue_735_a_bus_that_keeps_reporting_never_ends_by_silence() {
    let rig = rig().await;
    plateau_started(&rig).await;
    for _ in 0..6 {
        rig.clock.advance(30_000);
        rig.coordinator.report_load("w1", io(20));
        rig.tick().await;
    }
    assert_eq!(plateaus(&rig).len(), 1);
}

#[tokio::test]
async fn issue_735_a_bus_back_after_silence_needs_a_whole_new_plateau() {
    let rig = rig().await;
    plateau_started(&rig).await;
    rig.clock.advance(61_000);
    rig.tick().await;
    rig.coordinator.report_load("w1", io(20));
    assert!(!rig.coordinator.sampling_io("w1"));
    keep_reporting(&rig, 20, 5 * MIN);
    assert!(rig.coordinator.sampling_io("w1"));
    assert_eq!(plateaus(&rig).len(), 3);
}

#[tokio::test]
async fn issue_735_the_thresholds_come_from_the_fleet_settings() {
    let rig = rig_with(|config, _| {
        config.fleet = DepotConfig::parse(
            "[fleet]\nio_attribution_percent = 50\nio_attribution_minutes = 1\n",
        )
        .unwrap()
        .fleet;
    })
    .await;
    rig.tick().await;
    rig.coordinator.report_load("w1", io(40));
    rig.clock.advance(2 * MIN);
    rig.coordinator.report_load("w1", io(40));
    assert!(!rig.coordinator.sampling_io("w1"));
    rig.coordinator.report_load("w1", io(60));
    rig.clock.advance(MIN);
    rig.coordinator.report_load("w1", io(60));
    assert!(rig.coordinator.sampling_io("w1"));
}

#[tokio::test]
async fn issue_735_the_coordinator_asks_for_samples_only_while_a_plateau_runs() {
    let rig = rig().await;
    rig.tick().await;
    let report = LoadReport {
        load: io(20),
        ..LoadReport::default()
    };
    assert!(!rig.client().send_report("w1", &report).await.unwrap());
    plateau_started(&rig).await;
    assert!(rig.client().send_report("w1", &report).await.unwrap());
}

#[tokio::test]
async fn issue_735_a_top_sent_outside_a_plateau_is_ignored() {
    let rig = rig().await;
    rig.tick().await;
    rig.coordinator.report_load("w1", io(2));
    rig.coordinator.report_io_top("w1", top(Some(writer())));
    assert!(rig.coordinator.buses().await.io_top.is_empty());
}

#[tokio::test]
async fn issue_735_buses_shows_the_top_users_during_a_plateau() {
    let rig = rig().await;
    plateau_started(&rig).await;
    rig.coordinator.report_io_top("w1", top(Some(writer())));
    let reply = rig.coordinator.buses().await;
    let lines = bus_lines(&reply).join("\n");
    assert!(
        lines.contains(
            "io 42.0 MB/s, top: system.slice/docker-ab12cd34ef56.scope read 0.0 write 40.0 MB/s"
        ),
        "{lines}"
    );
}

#[tokio::test]
async fn issue_735_buses_says_attribution_needs_the_guards_cgroup_mount_without_it() {
    let rig = rig().await;
    plateau_started(&rig).await;
    rig.coordinator.report_io_top("w1", top(None));
    let lines = bus_lines(&rig.coordinator.buses().await).join("\n");
    assert!(
        lines.contains("io 42.0 MB/s, attribution needs the guard's cgroup mount"),
        "{lines}"
    );
}

#[tokio::test]
async fn issue_735_a_top_that_is_a_minute_old_is_not_shown() {
    let rig = rig().await;
    plateau_started(&rig).await;
    rig.coordinator.report_io_top("w1", top(Some(writer())));
    rig.clock.advance(2 * MIN);
    assert!(rig.coordinator.buses().await.io_top.is_empty());
}

#[tokio::test]
async fn issue_735_a_report_with_io_top_reaches_buses_over_http() {
    let rig = rig().await;
    plateau_started(&rig).await;
    let report = LoadReport {
        load: io(20),
        io_top: Some(top(Some(writer()))),
        ..LoadReport::default()
    };
    rig.client().send_report("w1", &report).await.unwrap();
    assert_eq!(
        rig.coordinator.buses().await.io_top.get("w1"),
        Some(&top(Some(writer())))
    );
}

#[tokio::test]
async fn issue_735_the_slow_pass_warning_names_the_top_io_users_of_a_bus_under_a_plateau() {
    let rig = rig_with(|config, _| config.limits.pass_budget_ms = 20).await;
    rig.backend.delay("health", Duration::from_millis(120));
    rig.tick().await;
    keep_reporting(&rig, 20, 5 * MIN + 30_000);
    rig.coordinator.report_io_top("w1", top(Some(writer())));
    rig.tick().await;
    let line = rig.coordinator.queue().await.unwrap().slow_passes.unwrap();
    assert!(
        line.contains("io 42.0 MB/s, top: system.slice/docker-ab12cd34ef56.scope"),
        "{line}"
    );
}

#[tokio::test]
async fn issue_735_the_slow_pass_warning_stays_as_it_was_when_no_bus_has_a_plateau() {
    let rig = rig_with(|config, _| config.limits.pass_budget_ms = 20).await;
    rig.backend.delay("health", Duration::from_millis(120));
    rig.tick().await;
    rig.clock.advance(5 * MIN + 1_000);
    rig.tick().await;
    let line = rig.coordinator.queue().await.unwrap().slow_passes.unwrap();
    assert!(!line.contains("io plateau"), "{line}");
}

#[tokio::test]
async fn issue_735_the_probe_samples_diskstats_and_cgroups_while_asked_and_reports_the_top() {
    let rig = rig().await;
    plateau_started(&rig).await;
    let dir = tempfile::tempdir().unwrap();
    let proc = dir.path().join("proc");
    let cgroup = dir.path().join("host/cgroup");
    let scope = cgroup.join("system.slice/busy.service");
    std::fs::create_dir_all(proc.join("pressure")).unwrap();
    std::fs::create_dir_all(&scope).unwrap();
    let busy = "some avg10=52.34 avg60=0.00 avg300=0.00 total=1\n";
    let calm = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    std::fs::write(proc.join("pressure/io"), busy).unwrap();
    std::fs::write(proc.join("pressure/cpu"), calm).unwrap();
    std::fs::write(proc.join("pressure/memory"), calm).unwrap();
    std::fs::write(proc.join("loadavg"), "1.00 1.00 1.00 1/400 99\n").unwrap();
    std::fs::write(cgroup.join("cgroup.controllers"), "io\n").unwrap();
    let client = rig.client();
    let proc_root = proc.clone();
    let running =
        tokio::spawn(async move { probe(&client, "w1", &proc_root, 1, false, None).await });
    let mut written = 0u64;
    let mut found = None;
    for _ in 0..80 {
        written += 10_000_000;
        std::fs::write(
            dir.path().join("proc/diskstats"),
            format!("8 0 sda 1 0 0 0 1 0 {} 0\n", written / 512),
        )
        .unwrap();
        std::fs::write(
            scope.join("io.stat"),
            format!("8:0 rbytes=0 wbytes={written}\n"),
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Some(top) = rig.coordinator.buses().await.io_top.get("w1") {
            found = Some(top.clone());
            break;
        }
    }
    running.abort();
    let top = found.expect("the probe never sent a top");
    assert!(top.write_bytes_per_s > 0, "{top:?}");
    let users = top.users.expect("the cgroup mount was there");
    assert_eq!(users[0].name, "system.slice/busy.service");
}
