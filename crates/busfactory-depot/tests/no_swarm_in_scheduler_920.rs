use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn naming(word: &str) -> Vec<String> {
    let mut files = Vec::new();
    sources(&crate_dir().join("src"), &mut files);
    let mut found: Vec<String> = files
        .into_iter()
        .filter(|f| read(f).contains(word))
        .map(|f| {
            f.strip_prefix(crate_dir().join("src"))
                .unwrap()
                .display()
                .to_string()
        })
        .collect();
    found.sort();
    found
}

fn depot_package() -> Value {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(crate_dir().join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let metadata: Value = serde_json::from_slice(&out.stdout).unwrap();
    metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "busfactory-depot")
        .cloned()
        .expect("the busfactory-depot package")
}

#[test]
fn with_default_features_off_bollard_is_not_a_dependency_920() {
    let package = depot_package();
    let bollard = package["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "bollard")
        .expect("bollard is declared");
    assert_eq!(bollard["optional"], true, "bollard is a hard dependency");
    let features = &package["features"];
    let on = |feature: &str, wants: &str| {
        features[feature]
            .as_array()
            .is_some_and(|list| list.iter().any(|f| f == wants))
    };
    assert!(
        on("default", "driver-swarm"),
        "driver-swarm is not a default feature"
    );
    assert!(
        on("driver-swarm", "dep:bollard"),
        "driver-swarm does not switch bollard on"
    );
}

#[test]
fn the_scheduler_does_not_reach_into_the_swarm_module_920() {
    let named = naming("swarm::");
    let scheduler: Vec<&String> = named
        .iter()
        .filter(|f| f.starts_with("coordinator") || f.as_str() == "removal.rs")
        .collect();
    assert!(scheduler.is_empty(), "swarm:: is named in {scheduler:?}");
}

#[test]
fn only_the_driver_modules_name_the_swarm_driver_and_bollard_920() {
    assert_eq!(naming("SwarmDriver"), ["drivers.rs", "swarm.rs"]);
    assert_eq!(
        naming("bollard"),
        ["cleanup_docker.rs", "gpu_probe.rs", "swarm.rs"]
    );
}

#[test]
fn the_modules_that_need_bollard_sit_behind_the_feature_920() {
    let lib = read(&crate_dir().join("src/lib.rs"));
    for module in ["swarm", "cleanup_docker"] {
        let gated = format!("#[cfg(feature = \"driver-swarm\")]\npub mod {module};");
        assert!(lib.contains(&gated), "{module} is not behind driver-swarm");
    }
}
