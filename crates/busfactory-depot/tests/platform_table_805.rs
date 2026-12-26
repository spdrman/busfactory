#![allow(clippy::disallowed_methods)]
use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{Arch, PassengerRequest, Platform};
use clap::Parser;

const PROFILES: &str = r#"
[profiles.p-none]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600

[profiles.p-any]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
platform = "any"

[profiles.p-amd64]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
platform = "amd64"

[profiles.p-arm64]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
platform = "arm64"
"#;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    Free,
    Arch(Arch),
}

fn fleet_config() -> DepotConfig {
    let mut config = DepotConfig::parse(PROFILES).unwrap();
    for (alias, arch) in [
        ("rust", Arch::Amd64),
        ("rust-arm64", Arch::Arm64),
        ("lonely", Arch::Amd64),
    ] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    config
}

fn expected(flag: &str, profile: &str, image: &str) -> Option<(&'static str, Arch, usize)> {
    let want = match (flag, profile) {
        ("any", _) => Want::Free,
        ("amd64", _) | (_, "p-amd64") if flag != "arm64" => Want::Arch(Arch::Amd64),
        ("arm64", _) | (_, "p-arm64") => Want::Arch(Arch::Arm64),
        _ => Want::Free,
    };
    match (want, image) {
        (Want::Free, "rust") => Some(("rust", Arch::Amd64, 2)),
        (Want::Free, "rust-arm64") => Some(("rust-arm64", Arch::Arm64, 0)),
        (Want::Free, _) => Some(("lonely", Arch::Amd64, 0)),
        (Want::Arch(Arch::Amd64), "rust") => Some(("rust", Arch::Amd64, 0)),
        (Want::Arch(Arch::Arm64), "rust") => Some(("rust-arm64", Arch::Arm64, 0)),
        (Want::Arch(Arch::Arm64), "rust-arm64") => Some(("rust-arm64", Arch::Arm64, 0)),
        (Want::Arch(Arch::Amd64), "lonely") => Some(("lonely", Arch::Amd64, 0)),
        _ => None,
    }
}

fn submitted(flag: &str, profile: &str, image: &str, with_list: bool) -> Option<PassengerRequest> {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(source.path())
        .status()
        .unwrap()
        .success());
    let fake = FakeClient::new(fleet_config());
    let mut mine = fleet_config();
    if !with_list {
        mine.images.clear();
    }
    mine.client.workspace_roots = vec![source.path().to_path_buf()];
    let workspace = source.path().to_str().unwrap();
    let mut line = vec![
        "depot",
        "submit",
        "--workspace",
        workspace,
        "--profile",
        profile,
        "--image",
        image,
    ];
    if flag != "none" {
        line.extend(["--platform", flag]);
    }
    line.extend(["--", "cargo", "test"]);
    let action: Action = DepotCli::try_parse_from(line).unwrap().action.unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let code = runtime.block_on(run_with(
        action,
        &mine,
        &fake,
        false,
        Path::new(sessions.path()),
    ));
    let mut all = runtime
        .block_on(fake.list(&ListQuery::default()))
        .unwrap()
        .passengers;
    assert_eq!(code == 0, all.len() == 1, "exit {code}");
    all.pop().map(|p| p.request)
}

#[test]
fn every_flag_profile_image_and_client_list_resolves_the_same_way_805() {
    let mut wrong = Vec::new();
    for flag in ["none", "any", "amd64", "arm64"] {
        for profile in ["p-none", "p-any", "p-amd64", "p-arm64"] {
            for image in ["rust", "rust-arm64", "lonely"] {
                for with_list in [true, false] {
                    let got = submitted(flag, profile, image, with_list)
                        .map(|r| (r.image.clone(), r.platform.arch, r.alternatives.len()));
                    let want =
                        expected(flag, profile, image).map(|(i, a, n)| (i.to_string(), a, n));
                    if got != want {
                        wrong.push(format!(
                            "flag {flag} profile {profile} image {image} list {with_list}: got {got:?}, want {want:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
