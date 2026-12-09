//! #479 (J8): `workflow plan` says how many attached sessions the plan needs at its widest point and
//! how many are attached right now.

mod common;
use common::{busfactory, stderr};
use busfactory_testkit::xdg_temp;

fn install(home: &std::path::Path) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = home.join("proj/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root.join("fixtures/workflows/attached/pool-fanout.toml"), dir.join("pool-fanout.toml")).unwrap();
}

#[test]
fn j479_plan_reports_needed_and_available_sessions() {
    let home = xdg_temp();
    let h = home.path();
    install(h);
    let out = busfactory(h, &["workflow", "plan", "pool-fanout", "--dry-run", "--attached-now", "2"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("needs 4 attached sessions at its widest point"), "{text}");
    assert!(text.contains("2 attached now"), "{text}");
    assert!(text.contains("2 short"), "{text}");
    let json = busfactory(h, &["--json", "workflow", "plan", "pool-fanout", "--dry-run", "--attached-now", "2"]);
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(v["attached_sessions"]["needed"], 4);
    assert_eq!(v["attached_sessions"]["available"], 2);
}
