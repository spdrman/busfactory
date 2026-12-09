//! #425: the package builds one binary, and it is called busfactory.

use std::fs;
use std::path::Path;

#[test]
fn the_package_builds_one_binary_called_busfactory() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest: toml::Value = fs::read_to_string(root.join("Cargo.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let bins: Vec<&str> = manifest
        .get("bin")
        .and_then(|b| b.as_array())
        .map(|b| b.iter().filter_map(|t| t["name"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(bins, ["busfactory"]);
    assert!(!root.join("src/bin").exists(), "a second binary target");
}
