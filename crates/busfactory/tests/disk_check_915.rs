mod common;

use std::fs;
use std::path::Path;

use serde_json::Value;

fn doctor(home: &Path, floor: u64) -> (i32, Vec<Value>) {
    let dir = home.join(".config/busfactory");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("config.toml"),
        format!("[persist]\ndisk_warn_free = {floor}\n"),
    )
    .unwrap();
    let out = common::busfactory(home, &["--json", "doctor"]);
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    (
        out.status.code().unwrap_or(-1),
        report["checks"].as_array().unwrap().clone(),
    )
}

const NEVER_ENOUGH: u64 = 9_000_000_000_000_000_000;

#[test]
fn doctor_reports_the_free_space_of_each_folder_it_writes_to_once_per_volume_915() {
    let home = busfactory_testkit::xdg_temp();
    let (_, rows) = doctor(home.path(), 0);
    let row = rows
        .iter()
        .find(|r| r["name"] == "disk")
        .unwrap_or_else(|| panic!("no disk row in {rows:?}"));
    let detail = row["detail"].as_str().unwrap();
    for folder in ["data", "state", "cache"] {
        assert!(detail.contains(folder), "{detail}");
    }
    assert!(detail.contains(home.path().to_str().unwrap()), "{detail}");
    assert_eq!(detail.matches("free").count(), 1, "{detail}");
}

#[test]
fn a_floor_of_zero_passes_the_disk_row_on_any_host_915() {
    let home = busfactory_testkit::xdg_temp();
    let (code, rows) = doctor(home.path(), 0);
    let row = rows.iter().find(|r| r["name"] == "disk").unwrap();
    assert_eq!(row["ok"], true, "{row}");
    assert_eq!(code, 0, "{rows:?}");
}

#[test]
fn a_floor_nothing_can_meet_fails_the_disk_row_and_names_the_floor_915() {
    let home = busfactory_testkit::xdg_temp();
    let (code, rows) = doctor(home.path(), NEVER_ENOUGH);
    let row = rows
        .iter()
        .find(|r| r["name"] == "disk")
        .unwrap_or_else(|| panic!("no disk row in {rows:?}"));
    assert_eq!(row["ok"], false, "{row}");
    let detail = row["detail"].as_str().unwrap();
    assert!(detail.contains("the disk holding"), "{detail}");
    assert!(detail.contains("free, floor is"), "{detail}");
    assert_eq!(code, 11);
}
