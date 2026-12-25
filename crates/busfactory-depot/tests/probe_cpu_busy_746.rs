#[path = "common/runner_rig.rs"]
mod rig;

use std::time::Duration;

use busfactory_depot::commands::probe;
use rig::rig;

const CALM: &str = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
const BEFORE: &str = "cpu  1000 0 500 8000 500 0 0 0 0 0\ncpu0 1000 0 500 8000 500 0 0 0 0 0\n";
const AFTER: &str = "cpu  1200 0 600 8800 600 0 0 0 0 0\ncpu0 1200 0 600 8800 600 0 0 0 0 0\n";

fn proc_dir(stat: Option<&str>) -> tempfile::TempDir {
    let proc = tempfile::tempdir().unwrap();
    std::fs::create_dir(proc.path().join("pressure")).unwrap();
    for name in ["cpu", "io", "memory"] {
        std::fs::write(proc.path().join("pressure").join(name), CALM).unwrap();
    }
    std::fs::write(proc.path().join("loadavg"), "7.00 7.00 7.00 5/400 99\n").unwrap();
    if let Some(stat) = stat {
        std::fs::write(proc.path().join("stat"), stat).unwrap();
    }
    proc
}

#[tokio::test]
async fn a_one_shot_probe_takes_two_stat_readings_and_reports_the_busy_share() {
    let rig = rig().await;
    rig.tick().await;
    let proc = proc_dir(Some(BEFORE));
    let stat = proc.path().join("stat");
    let mover = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(stat, AFTER).unwrap();
    });
    let code = probe(&rig.client(), "w1", proc.path(), 10, true, None)
        .await
        .unwrap();
    mover.join().unwrap();
    rig.tick().await;
    assert_eq!(code, 0);
    let buses = rig.coordinator.buses().await.buses;
    assert_eq!(buses[0].load.and_then(|l| l.cpu_busy_pct), Some(25));
}

#[tokio::test]
async fn a_one_shot_probe_whose_counters_do_not_move_reports_no_figure() {
    let rig = rig().await;
    rig.tick().await;
    let proc = proc_dir(Some(BEFORE));
    probe(&rig.client(), "w1", proc.path(), 10, true, None)
        .await
        .unwrap();
    rig.tick().await;
    let buses = rig.coordinator.buses().await.buses;
    let load = buses[0].load.expect("the report still arrives");
    assert_eq!(load.cpu_busy_pct, None);
    assert_eq!(load.load1_x100, 700);
}

#[tokio::test]
async fn a_bus_without_a_stat_file_still_reports_pressure_and_load() {
    let rig = rig().await;
    rig.tick().await;
    let proc = proc_dir(None);
    probe(&rig.client(), "w1", proc.path(), 10, true, None)
        .await
        .unwrap();
    rig.tick().await;
    let load = rig.coordinator.buses().await.buses[0]
        .load
        .expect("reported");
    assert_eq!(load.cpu_busy_pct, None);
}
