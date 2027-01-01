use std::path::Path;

use busfactory_depot::cli::DepotCli;
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::Platform;
use clap::Parser;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn parsed(args: &[&str]) -> Result<DepotCli, clap::Error> {
    DepotCli::try_parse_from(std::iter::once("depot").chain(args.iter().copied()))
}

fn submitted_requires(flags: &[&str]) -> Vec<String> {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(source.path())
        .status()
        .unwrap()
        .success());
    let sessions = tempfile::tempdir().unwrap();
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{DIGEST}"),
            platform: Platform::default(),
            toolchains: Vec::new(),
        },
    );
    config.client.workspace_roots = vec![source.path().to_path_buf()];
    let fake = FakeClient::new(config.clone());
    let workspace = source.path().to_str().unwrap();
    let mut args = vec![
        "submit",
        "--image",
        "rust",
        "--cpu",
        "1",
        "--memory",
        "1GiB",
        "--workspace",
        workspace,
    ];
    args.extend_from_slice(flags);
    args.extend(["--", "cargo", "bench"]);
    let action = parsed(&args).unwrap().action.unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let code = runtime.block_on(run_with(
        action,
        &config,
        &fake,
        false,
        Path::new(sessions.path()),
    ));
    assert_eq!(code, 0);
    let listed = runtime.block_on(fake.list(&ListQuery::default())).unwrap();
    listed.passengers[0].request.requires.clone()
}

#[test]
fn cpu_model_and_bus_flags_become_required_labels_947() {
    let requires = submitted_requires(&["--cpu-model", "Intel(R) Core(TM)", "--bus", "mercury"]);
    assert_eq!(requires, ["bus:mercury", "cpu:intel-core"]);
}

#[test]
fn the_flags_add_to_the_labels_given_with_require_947() {
    let requires = submitted_requires(&["--require", "bench", "--bus", "mercury"]);
    assert_eq!(requires, ["bench", "bus:mercury"]);
}
