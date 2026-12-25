use std::path::PathBuf;

use busfactory_depot_core::defaults::{FleetDefaults, SHIPPED};
use busfactory_depot_core::Arch;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn the_shipped_fleet_leaves_the_gpu_image_out_so_setup_does_not_build_it_everywhere() {
    let d = FleetDefaults::layered(SHIPPED, None, None).unwrap();
    assert!(!d.images.contains_key("gpu-amd64"));
}

#[test]
fn the_opt_in_layer_adds_an_amd64_gpu_image_built_from_its_own_dockerfile() {
    let layer = read("docker/depot-gpu/fleet.toml");
    let d = FleetDefaults::layered(SHIPPED, Some(&layer), None).unwrap();
    let image = &d.images["gpu-amd64"];
    assert_eq!((image.arch, image.build_on), (Arch::Amd64, Arch::Amd64));
    assert_eq!(image.dockerfile, "docker/depot-gpu/Dockerfile");
    assert!(root().join(&image.dockerfile).exists());
    assert!(!d.images.contains_key("gpu-arm64"));
}

#[test]
fn the_gpu_image_sits_on_the_rust_image_and_asks_the_runtime_for_graphics() {
    let text = read("docker/depot-gpu/Dockerfile");
    assert!(
        text.lines().any(|l| l == "ARG BASE=192.168.0.10:5000/depot-rust:3"),
        "the base defaults to the depot-rust image the fleet already has, because setup passes no base"
    );
    assert!(text.contains("FROM ${BASE}"));
    assert!(text.contains("NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics"));
    assert!(text.contains("libvulkan1"));
    assert!(
        !text.contains("NVIDIA_VISIBLE_DEVICES"),
        "a passenger without --gpus must not see the card, and swarm-resource has to stay what gates it"
    );
    let after_root = text.rsplit("USER root").next().unwrap();
    assert!(
        after_root.contains("USER 10001:10001"),
        "the passenger runs as the fleet user again"
    );
}

#[test]
fn the_image_carries_the_vulkan_icd_that_points_at_the_nvidia_driver() {
    let text = read("docker/depot-gpu/Dockerfile");
    assert!(text.contains("/etc/vulkan/icd.d/nvidia_icd.json"));
    let icd: serde_json::Value =
        serde_json::from_str(&read("docker/depot-gpu/nvidia_icd.json")).unwrap();
    assert_eq!(icd["ICD"]["library_path"], "libGLX_nvidia.so.0");
    assert!(icd["file_format_version"].is_string());
}

#[test]
fn the_probe_and_the_fleet_use_the_same_image_in_the_docs() {
    let doc = read("docs/depot/GPU.md");
    assert!(doc.contains("gpu-amd64"));
    assert!(doc.contains("docker/depot-gpu/fleet.toml"));
    assert!(
        doc.contains("docker build -f docker/depot-gpu/Dockerfile --build-arg BASE=192.168.0.10:5000/depot-rust:3 -t 192.168.0.10:5000/depot-gpu:4 ."),
        "the documented build command has to name the base"
    );
    assert!(doc.contains("--gpu-image"));
    assert!(doc.contains("issue_2179_atlas_charge"));
}
