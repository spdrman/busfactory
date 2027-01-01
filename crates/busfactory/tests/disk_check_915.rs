mod common;

use serde_json::Value;

fn doctor_rows(home: &std::path::Path) -> Vec<Value> {
    let out = common::busfactory(home, &["--json", "doctor"]);
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    report["checks"].as_array().unwrap().clone()
}

#[test]
fn doctor_reports_the_free_space_of_each_folder_it_writes_to_915() {
    let home = busfactory_testkit::xdg_temp();
    let rows = doctor_rows(home.path());
    let row = rows
        .iter()
        .find(|r| r["name"] == "disk")
        .unwrap_or_else(|| panic!("no disk row in {rows:?}"));
    let detail = row["detail"].as_str().unwrap();
    for folder in ["data", "state", "cache"] {
        assert!(detail.contains(folder), "{detail}");
    }
    assert!(detail.contains("free"), "{detail}");
    assert!(detail.contains(home.path().to_str().unwrap()), "{detail}");
}

#[test]
fn a_roomy_disk_passes_the_disk_row_915() {
    let home = busfactory_testkit::xdg_temp();
    let rows = doctor_rows(home.path());
    let row = rows.iter().find(|r| r["name"] == "disk").unwrap();
    assert_eq!(row["ok"], true, "{row}");
}
