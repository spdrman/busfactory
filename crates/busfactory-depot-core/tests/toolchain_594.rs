use std::path::Path;

use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::toolchain::warning;

fn config(toolchains: &[&str]) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: toolchains.iter().map(|t| t.to_string()).collect(),
        },
    );
    config
}

fn tree(file: &str, text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(file), text).unwrap();
    dir
}

fn ask(config: &DepotConfig, root: &Path) -> Option<String> {
    warning(config, "rust", root)
}

#[test]
fn a_pinned_toolchain_the_image_lacks_is_named_in_a_warning() {
    let dir = tree(
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.99\"\ncomponents = [\"clippy\"]\n",
    );
    let said = ask(&config(&["1.89"]), dir.path()).expect("a warning");
    assert!(said.contains("1.99"), "{said}");
    assert!(said.contains("1.89"), "{said}");
    assert!(said.contains("rust"), "{said}");
}

#[test]
fn a_pinned_toolchain_the_image_has_is_quiet() {
    let dir = tree("rust-toolchain.toml", "[toolchain]\nchannel = \"1.99\"\n");
    assert_eq!(ask(&config(&["1.89", "1.99"]), dir.path()), None);
}

#[test]
fn a_patch_release_matches_the_minor_the_image_baked() {
    let dir = tree("rust-toolchain.toml", "[toolchain]\nchannel = \"1.99.2\"\n");
    assert_eq!(ask(&config(&["1.99"]), dir.path()), None);
}

#[test]
fn the_plain_rust_toolchain_file_counts_too() {
    let dir = tree("rust-toolchain", "1.99\n");
    assert!(ask(&config(&["1.89"]), dir.path()).is_some());
}

#[test]
fn no_toolchain_file_means_nothing_to_warn_about() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(ask(&config(&["1.89"]), dir.path()), None);
}

#[test]
fn an_image_that_lists_no_toolchains_is_not_second_guessed() {
    let dir = tree("rust-toolchain.toml", "[toolchain]\nchannel = \"1.99\"\n");
    assert_eq!(ask(&config(&[]), dir.path()), None);
}

#[test]
fn an_alias_the_fleet_does_not_know_is_left_to_admission() {
    let dir = tree("rust-toolchain.toml", "[toolchain]\nchannel = \"1.99\"\n");
    assert_eq!(warning(&config(&["1.89"]), "other", dir.path()), None);
}

#[test]
fn a_toolchain_file_without_a_channel_is_quiet() {
    let dir = tree(
        "rust-toolchain.toml",
        "[toolchain]\ncomponents = [\"clippy\"]\n",
    );
    assert_eq!(ask(&config(&["1.89"]), dir.path()), None);
}

#[test]
fn the_config_reads_toolchains_per_image() {
    let text = format!(
        "[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\ntoolchains = [\"1.89\", \"1.99\"]\n",
        "a".repeat(64)
    );
    let parsed = DepotConfig::parse(&text).unwrap();
    assert_eq!(parsed.images["rust"].toolchains, ["1.89", "1.99"]);
}
