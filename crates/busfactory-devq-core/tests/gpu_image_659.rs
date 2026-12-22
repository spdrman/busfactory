use std::path::PathBuf;

fn read(path: &str) -> String {
    std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(path))
        .unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn the_gpu_image_is_built_on_the_rust_image_you_name_and_stays_the_job_user() {
    let file = read("docker/devq-gpu/Dockerfile");
    assert!(file.contains("ARG BASE\n"), "BASE has no default, the devq-rust image already on the hosts is named at build time");
    assert!(file.contains("FROM ${BASE}"));
    assert_eq!(file.matches("FROM ").count(), 1, "one stage, no second base is pulled");
    assert!(file.contains("USER root"));
    let last_user = file.rfind("USER ").unwrap();
    assert!(file[last_user..].starts_with("USER 10001:10001"));
}

#[test]
fn the_gpu_image_has_the_vulkan_loader_a_software_fallback_and_asks_for_graphics() {
    let file = read("docker/devq-gpu/Dockerfile");
    for package in ["libvulkan1", "mesa-vulkan-drivers", "vulkan-tools"] {
        assert!(file.contains(package), "{package}");
    }
    assert!(file.contains("ENV NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics"));
    assert!(file.contains("rm -rf /var/lib/apt/lists"));
}

#[test]
fn the_adapter_listing_script_prints_the_cards_and_the_vulkan_adapters() {
    let file = read("docker/devq-gpu/Dockerfile");
    assert!(file.contains("list-adapters.sh"));
    let script = read("docker/devq-gpu/list-adapters.sh");
    assert!(script.contains("nvidia-smi -L"));
    assert!(script.contains("vulkaninfo --summary"));
    assert!(script.contains("--card"), "a flag that fails when only a software adapter exists");
    assert!(script.contains("NVIDIA"));
}

#[test]
fn the_gpu_doc_shows_the_gpu_alias_and_the_probe_example_that_uses_it() {
    let doc = read("docs/devq/GPU.md");
    assert!(doc.contains("[images.gpu]"));
    assert!(doc.contains("[profiles.gpu]"));
    assert!(doc.contains("gpus = 1"));
    assert!(doc.contains("docker/devq-gpu/Dockerfile"));
    assert!(doc.contains("--gpu-image <gpu image>") || doc.contains("--gpu-image 192.168.0.10:5000/devq-gpu"));
}
