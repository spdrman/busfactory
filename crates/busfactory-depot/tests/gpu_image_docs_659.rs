use clap::CommandFactory;
use std::path::PathBuf;

fn doc(path: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn the_probe_help_names_the_alias_whose_image_it_should_be_given() {
    let cli = busfactory_depot::cli::DepotCli::command();
    let probe = cli.find_subcommand("probe").unwrap();
    let help = probe
        .get_arguments()
        .find(|a| a.get_id() == "gpu_image")
        .and_then(|a| a.get_help())
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(help.contains("gpu-amd64"), "gpu_image help: {help}");
}

#[test]
fn the_deploy_guide_shows_the_gpu_alias_next_to_the_rust_one() {
    let text = doc("docs/depot/DEPLOY.md");
    assert!(text.contains("[images.gpu-amd64]"));
    assert!(text.contains("depot-gpu@sha256:"));
    assert!(text.contains("docs/depot/GPU.md"));
}

#[test]
fn the_gpu_guide_records_the_run_on_the_card_and_what_is_left() {
    let text = doc("docs/depot/GPU.md");
    assert!(text.contains("NVIDIA GeForce RTX 4060"));
    assert!(text.contains("backend=Vulkan"));
    assert!(text.contains("WGPU_BACKEND=vulkan"));
    assert!(text.contains("issue_2179_atlas_charge"));
    assert!(text.contains("render_issue_691_fidelity"));
    assert!(text.contains("1.100.0"));
    assert!(!text.contains("None of this has been run on MARS"));
}

#[test]
fn the_dockerfile_installs_the_libraries_the_nvidia_vulkan_driver_loads() {
    let text = doc("docker/depot-gpu/Dockerfile");
    let install = text
        .lines()
        .find(|l| l.contains("apt-get install"))
        .unwrap();
    for package in ["libvulkan1", "vulkan-tools", "libegl1"] {
        assert!(
            install.contains(package),
            "the driver refuses to start without {package}: {install}"
        );
    }
}
