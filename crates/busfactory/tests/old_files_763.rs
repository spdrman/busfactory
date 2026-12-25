mod common;

use std::fs;
use std::path::{Path, PathBuf};

use busfactory_testkit::xdg_temp;
use common::{busfactory, stderr};
use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn a_saved_plan_from_the_previous_release_is_called_older_not_unknown_763() {
    let home = xdg_temp();
    let h = home.path();
    let fresh = root().join("fixtures/routes/plans/fan-out.plan.json");
    let mut plan: Value = serde_json::from_slice(&fs::read(&fresh).unwrap()).unwrap();
    let route = ["work", "flow"].concat();
    plan["kind"] = format!("busfactory.{route}.plan").into();
    plan["manifest_version"] = 1.into();
    plan["compiler"] = format!("busfactory-{route}-compiler/1").into();
    let old = h.join("old.plan.json");
    fs::write(&old, serde_json::to_vec(&plan).unwrap()).unwrap();
    let before = fs::read(&old).unwrap();

    let out = busfactory(
        h,
        &[
            "route",
            "diff",
            old.to_str().unwrap(),
            fresh.to_str().unwrap(),
        ],
    );
    assert_ne!(out.status.code(), Some(0));
    let said = stderr(&out);
    assert!(said.contains("was written by an older release"), "{said}");
    assert_eq!(fs::read(&old).unwrap(), before);
}
